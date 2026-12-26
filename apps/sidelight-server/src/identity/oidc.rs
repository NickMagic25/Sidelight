//! The authorization code flow with PKCE. The library checks discovery, keys
//! and ID tokens. This decides what it may trust and how much it may read.
use super::{Person, Role};
use crate::{auth::loopback, random_id};
use anyhow::{Context, Result, bail, ensure};
use chrono::TimeDelta;
use openidconnect::{
    AccessTokenHash, AdditionalClaims, AuthType, AuthorizationCode, ClaimsVerificationError,
    ClientId, ClientSecret, CsrfToken, EmptyExtraTokenFields, HttpRequest, HttpResponse,
    IdTokenFields, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, RequestTokenError, Scope, SignatureVerificationError, StandardErrorResponse,
    StandardTokenResponse, TokenResponse, UserInfoClaims, UserInfoError,
    core::{
        CoreAuthDisplay, CoreAuthPrompt, CoreAuthenticationFlow, CoreClientAuthMethod,
        CoreErrorResponseType, CoreGenderClaim, CoreJsonWebKey, CoreJweContentEncryptionAlgorithm,
        CoreJwsSigningAlgorithm, CoreProviderMetadata, CoreRevocableToken,
        CoreRevocationErrorResponse, CoreTokenIntrospectionResponse, CoreTokenType,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, Semaphore};
use url::Url;

const MAX_REPLY: usize = 1 << 20;
// Endpoints and keys are read again after this long, so a withdrawn key goes.
const FRESH: Duration = Duration::from_secs(60 * 60);
// Anyone can start a sign-in. Don't pass every attempt on to a provider that is down.
const RETRY: Duration = Duration::from_secs(5);
// Tells this refusal from the library's own.
const NO_PARTY: &str = "no azp";
const REFETCH: Duration = Duration::from_secs(30);

pub struct Settings {
    pub(super) issuer: String,
    client_id: String,
    client_secret: Option<String>,
    /// The page's origin, without a trailing slash.
    origin: String,
    scopes: Option<Vec<String>>,
    groups_claim: String,
    admin_groups: Vec<String>,
    user_groups: Vec<String>,
    pub(super) life: TimeDelta,
    /// Where the provider's private CA is, and what it held at the start.
    ca: Option<(PathBuf, Vec<u8>)>,
}

/// `ca` adds to the built-in roots.
fn connect(ca: Option<&[u8]>) -> Result<reqwest12::Client> {
    let mut http = reqwest12::Client::builder()
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(5))
        .redirect(reqwest12::redirect::Policy::none());
    if let Some(pem) = ca {
        let roots = reqwest12::Certificate::from_pem_bundle(pem).unwrap_or_default();
        ensure!(
            !roots.is_empty(),
            "SIDELIGHT_OIDC_CA_FILE holds no usable PEM certificate"
        );
        for root in roots {
            http = http.add_root_certificate(root);
        }
    }
    http.build()
        .context("cannot use SIDELIGHT_OIDC_CA_FILE for HTTPS")
}

/// HTTPS, or HTTP to this machine alone.
fn private(url: &Url) -> bool {
    url.scheme() == "https" || url.scheme() == "http" && url.host_str().is_some_and(loopback)
}

impl Settings {
    /// None in token mode.
    pub fn from_env() -> Result<Option<Self>> {
        Self::read(|key| match env::var(key) {
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(_) => bail!("{key} is not readable text"),
        })
    }
    pub(super) fn read(get: impl Fn(&str) -> Result<Option<String>>) -> Result<Option<Self>> {
        // Compose passes on unset variables as empty ones.
        let get = |key: &str| {
            let value = get(key)?.map(|v| v.trim().to_owned());
            anyhow::Ok(value.filter(|v| !v.is_empty()))
        };
        let Some(issuer) = get("SIDELIGHT_OIDC_ISSUER")? else {
            for key in [
                "CLIENT_ID",
                "CLIENT_SECRET_FILE",
                "SCOPES",
                "GROUPS_CLAIM",
                "ADMIN_GROUPS",
                "USER_GROUPS",
                "SESSION_HOURS",
                "CA_FILE",
            ] {
                let key = format!("SIDELIGHT_OIDC_{key}");
                ensure!(
                    get(&key)?.is_none(),
                    "{key} is set but SIDELIGHT_OIDC_ISSUER is not"
                );
            }
            return Ok(None);
        };
        let bare = |url: &Url| {
            private(url)
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        };
        ensure!(
            Url::parse(&issuer).is_ok_and(|url| bare(&url)),
            "SIDELIGHT_OIDC_ISSUER must be the provider's HTTPS issuer URL, without a query"
        );
        let required = |key: &str| get(key)?.with_context(|| format!("{key} is required"));
        let client_id = required("SIDELIGHT_OIDC_CLIENT_ID")?;
        let public = Url::parse(&required("SIDELIGHT_PUBLIC_URL")?).ok();
        let origin = public
            .filter(|url| bare(url) && url.path() == "/")
            .context(
                "SIDELIGHT_PUBLIC_URL must be only the page's origin, such as \
                 https://store.example.com. Plain HTTP works for localhost alone",
            )?
            .origin()
            .ascii_serialization();
        let client_secret = get("SIDELIGHT_OIDC_CLIENT_SECRET_FILE")?
            .map(|path| {
                let secret = fs::read_to_string(path)
                    .context("cannot read SIDELIGHT_OIDC_CLIENT_SECRET_FILE")?;
                let secret = secret.trim().to_owned();
                ensure!(
                    !secret.is_empty(),
                    "SIDELIGHT_OIDC_CLIENT_SECRET_FILE is empty"
                );
                Ok(secret)
            })
            .transpose()?;
        let groups = |key: &str, default: &str| {
            let list = get(key)?.unwrap_or_else(|| default.into());
            let list: Vec<_> = list
                .split(',')
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
                .collect();
            ensure!(!list.is_empty(), "{key} names no group");
            Ok(list)
        };
        let hours = get("SIDELIGHT_OIDC_SESSION_HOURS")?
            .map_or(Ok(12), |v| v.parse())
            .ok()
            .filter(|hours| (1..=168).contains(hours))
            .context("SIDELIGHT_OIDC_SESSION_HOURS must be a whole number from 1 to 168")?;
        let ca = get("SIDELIGHT_OIDC_CA_FILE")?
            .map(|path| {
                let pem = fs::read(&path).context("cannot read SIDELIGHT_OIDC_CA_FILE")?;
                connect(Some(&pem))?;
                anyhow::Ok((path.into(), pem))
            })
            .transpose()?;
        Ok(Some(Self {
            issuer,
            client_id,
            client_secret,
            origin,
            scopes: get("SIDELIGHT_OIDC_SCOPES")?
                .map(|list| list.split_whitespace().map(str::to_owned).collect()),
            groups_claim: get("SIDELIGHT_OIDC_GROUPS_CLAIM")?.unwrap_or_else(|| "groups".into()),
            admin_groups: groups("SIDELIGHT_OIDC_ADMIN_GROUPS", "admin")?,
            user_groups: groups("SIDELIGHT_OIDC_USER_GROUPS", "user")?,
            life: TimeDelta::hours(hours),
            ca,
        }))
    }

    /// Changes whenever a setting that decides who gets in, or as what, does.
    pub(super) fn access(&self) -> String {
        let access = json!([
            self.issuer,
            self.client_id,
            self.groups_claim,
            self.admin_groups,
            self.user_groups
        ]);
        hex::encode(Sha256::digest(access.to_string()))
    }
    fn role(&self, groups: &[String]) -> Option<Role> {
        let any = |wanted: &[String]| {
            groups.iter().any(|group| {
                // Keycloak can send the full path of a group.
                let short = group.strip_prefix('/').unwrap_or(group);
                wanted.iter().any(|w| w == group || w == short)
            })
        };
        if any(&self.admin_groups) {
            Some(Role::Admin)
        } else {
            any(&self.user_groups).then_some(Role::User)
        }
    }
}

/// Why a sign-in ended: a code for the page and a fixed text for the log.
#[derive(Clone, Copy, Debug)]
pub struct Failure {
    pub code: &'static str,
    pub reason: &'static str,
}
impl Failure {
    pub fn failed(reason: &'static str) -> Self {
        let code = "failed";
        Self { code, reason }
    }
    pub fn expired(reason: &'static str) -> Self {
        let code = "expired";
        Self { code, reason }
    }
    pub fn unavailable(reason: &'static str) -> Self {
        let code = "unavailable";
        Self { code, reason }
    }
    pub fn denied() -> Self {
        Self {
            code: "denied",
            reason: "the person or the identity provider declined it",
        }
    }
}

// Every claim that isn't a standard one, for the groups.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Claims {
    #[serde(flatten)]
    all: Map<String, Value>,
}
impl AdditionalClaims for Claims {}

type Answer = StandardTokenResponse<
    IdTokenFields<
        Claims,
        EmptyExtraTokenFields,
        CoreGenderClaim,
        CoreJweContentEncryptionAlgorithm,
        CoreJwsSigningAlgorithm,
    >,
    CoreTokenType,
>;
type Client = openidconnect::Client<
    Claims,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    Answer,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    openidconnect::EndpointSet,
    openidconnect::EndpointNotSet,
    openidconnect::EndpointNotSet,
    openidconnect::EndpointNotSet,
    openidconnect::EndpointMaybeSet,
    openidconnect::EndpointMaybeSet,
>;
type UserInfo = UserInfoClaims<Claims, CoreGenderClaim>;

/// None if there is no such claim. One that isn't text or a list of it names no groups.
fn groups(claims: &Map<String, Value>, name: &str) -> Option<Vec<String>> {
    let nested = || {
        let (first, rest) = name.split_once('.')?;
        rest.split('.')
            .try_fold(claims.get(first)?, |value, part| value.get(part))
    };
    let value = claims
        .get(name)
        .or_else(nested)
        .filter(|value| !value.is_null())?;
    Some(match value {
        Value::String(one) => vec![one.clone()],
        Value::Array(many) => many
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    })
}

/// One bounded line that can't rearrange the text around it.
fn display(text: &str, limit: usize) -> String {
    let text: String = text
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}' | '\u{feff}')
        })
        .take(limit)
        .collect();
    text.trim().to_owned()
}

#[derive(Debug)]
struct Unreachable;
impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no usable reply")
    }
}
impl std::error::Error for Unreachable {}

async fn fetch(
    http: reqwest12::Client,
    request: HttpRequest,
) -> std::result::Result<HttpResponse, Unreachable> {
    let request = reqwest12::Request::try_from(request).map_err(|_| Unreachable)?;
    // Discovery names the other endpoints. None may be less private than this.
    if !private(request.url()) {
        return Err(Unreachable);
    }
    let mut reply = http.execute(request).await.map_err(|_| Unreachable)?;
    if reply.status().is_server_error() {
        return Err(Unreachable);
    }
    let mut body = Vec::new();
    while let Some(chunk) = reply.chunk().await.map_err(|_| Unreachable)? {
        if body.len() + chunk.len() > MAX_REPLY {
            return Err(Unreachable);
        }
        body.extend_from_slice(&chunk);
    }
    let mut out = HttpResponse::new(body);
    *out.status_mut() = reply.status();
    *out.headers_mut() = reply.headers().clone();
    Ok(out)
}

struct Provider {
    metadata: CoreProviderMetadata,
    read_at: Instant,
}
#[derive(Default)]
struct Cache {
    provider: Option<Arc<Provider>>,
    failed_at: Option<Instant>,
}

/// Everything the browser needs to come back with, and where to send it.
pub struct Start {
    pub url: String,
    pub state: String,
    pub nonce: String,
    pub verifier: String,
}

pub struct Oidc {
    pub(super) settings: Settings,
    /// The CA file's content that the client was made with.
    http: Mutex<(Vec<u8>, reqwest12::Client)>,
    cache: Mutex<Cache>,
    // Anyone can call the callback with a made-up code.
    exchanges: Semaphore,
    pub(super) refetch: Duration,
}

impl Oidc {
    pub fn new(mut settings: Settings) -> Result<Self> {
        let pem = settings.ca.as_mut().map(|(_, pem)| std::mem::take(pem));
        let http = connect(pem.as_deref())?;
        Ok(Self {
            settings,
            http: Mutex::new((pem.unwrap_or_default(), http)),
            cache: Default::default(),
            exchanges: Semaphore::new(8),
            refetch: REFETCH,
        })
    }
    pub fn secure(&self) -> bool {
        self.settings.origin.starts_with("https://")
    }

    /// For one sign-in. A CA file that changed counts from the next one on.
    async fn http(&self) -> std::result::Result<reqwest12::Client, Failure> {
        let mut http = self.http.lock().await;
        if let Some((path, _)) = &self.settings.ca {
            let pem = tokio::fs::read(path)
                .await
                .map_err(|_| Failure::unavailable("cannot read SIDELIGHT_OIDC_CA_FILE"))?;
            if pem != http.0 {
                let client = connect(Some(&pem)).map_err(|_| {
                    Failure::unavailable("SIDELIGHT_OIDC_CA_FILE holds no usable PEM certificate")
                })?;
                *http = (pem, client);
            }
        }
        Ok(http.1.clone())
    }

    /// Discovery and keys. `outdated` is a copy whose keys couldn't check a
    /// signature: the provider may have changed them since.
    async fn provider(
        &self,
        http: &reqwest12::Client,
        outdated: Option<&Arc<Provider>>,
    ) -> std::result::Result<Arc<Provider>, Failure> {
        let mut cache = self.cache.lock().await;
        if let Some(known) = &cache.provider {
            let age = known.read_at.elapsed();
            let refused = outdated.is_some_and(|old| Arc::ptr_eq(old, known));
            if age < FRESH && (!refused || age < self.refetch) {
                return Ok(known.clone());
            }
        }
        let down = Failure::unavailable("could not read the identity provider's discovery or keys");
        if cache.failed_at.is_some_and(|at| at.elapsed() < RETRY) {
            return Err(down);
        }
        let issuer = IssuerUrl::new(self.settings.issuer.clone()).map_err(|_| down)?;
        let http = http.clone();
        let http = move |request| fetch(http.clone(), request);
        let Ok(metadata) = CoreProviderMetadata::discover_async(issuer, &http).await else {
            cache.failed_at = Some(Instant::now());
            return Err(down);
        };
        let provider = Arc::new(Provider {
            metadata,
            read_at: Instant::now(),
        });
        *cache = Cache {
            provider: Some(provider.clone()),
            failed_at: None,
        };
        Ok(provider)
    }

    fn client(&self, provider: &Provider) -> std::result::Result<Client, Failure> {
        let settings = &self.settings;
        let redirect = RedirectUrl::new(format!("{}/api/v1/auth/callback", settings.origin))
            .map_err(|_| Failure::failed("SIDELIGHT_PUBLIC_URL is not usable"))?;
        let client = Client::from_provider_metadata(
            provider.metadata.clone(),
            ClientId::new(settings.client_id.clone()),
            settings.client_secret.clone().map(ClientSecret::new),
        )
        .set_redirect_uri(redirect);
        // Basic is what a provider supports unless it says otherwise.
        let in_body = provider
            .metadata
            .token_endpoint_auth_methods_supported()
            .is_some_and(|all| {
                !all.contains(&CoreClientAuthMethod::ClientSecretBasic)
                    && all.contains(&CoreClientAuthMethod::ClientSecretPost)
            });
        Ok(if in_body {
            client.set_auth_type(AuthType::RequestBody)
        } else {
            client
        })
    }

    /// `switch` asks the provider for an account even if it remembers one.
    pub async fn start(&self, switch: bool) -> std::result::Result<Start, Failure> {
        let provider = self.provider(&self.http().await?, None).await?;
        let offered = provider.metadata.scopes_supported();
        let scopes = self.settings.scopes.clone().unwrap_or_else(|| {
            let mut scopes = vec!["profile".to_owned(), "email".to_owned()];
            if offered.is_some_and(|all| all.iter().any(|s| s.as_str() == "groups")) {
                scopes.push("groups".into());
            }
            scopes
        });
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (state, nonce) = (random_id(), random_id());
        let (for_state, for_nonce) = (state.clone(), nonce.clone());
        let client = self.client(&provider)?;
        let mut request = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                move || CsrfToken::new(for_state),
                move || Nonce::new(for_nonce),
            )
            // The library always asks for openid itself.
            .add_scopes(
                scopes
                    .into_iter()
                    .filter(|scope| scope != "openid")
                    .map(Scope::new),
            )
            .set_pkce_challenge(challenge);
        if switch {
            request = request.add_prompt(CoreAuthPrompt::Login);
        }
        let (url, _, _) = request.url();
        if !private(&url) {
            return Err(Failure::failed(
                "the identity provider's sign-in page does not use HTTPS",
            ));
        }
        Ok(Start {
            url: url.into(),
            state,
            nonce,
            verifier: verifier.into_secret(),
        })
    }

    pub async fn finish(
        &self,
        code: &str,
        nonce: &str,
        verifier: &str,
    ) -> std::result::Result<(Person, Role), Failure> {
        let _slot = self
            .exchanges
            .try_acquire()
            .map_err(|_| Failure::unavailable("too many sign-ins at once"))?;
        let connection = self.http().await?;
        let provider = self.provider(&connection, None).await?;
        let client = self.client(&provider)?;
        let http = |request| fetch(connection.clone(), request);
        let answer = client
            .exchange_code(AuthorizationCode::new(code.to_owned()))
            .map_err(|_| Failure::failed("the identity provider has no token endpoint"))?
            .set_pkce_verifier(PkceCodeVerifier::new(verifier.to_owned()))
            .request_async(&http)
            .await
            .map_err(|e| match e {
                RequestTokenError::Request(_) => {
                    Failure::unavailable("could not reach the identity provider's token endpoint")
                }
                RequestTokenError::ServerResponse(e)
                    // Keycloak calls a wrong secret the second.
                    if matches!(
                        e.error(),
                        CoreErrorResponseType::InvalidClient
                            | CoreErrorResponseType::UnauthorizedClient
                    ) =>
                {
                    Failure::failed("the identity provider refused the client ID or secret")
                }
                RequestTokenError::ServerResponse(_) => {
                    Failure::failed("the identity provider refused the code")
                }
                _ => Failure::failed("the token endpoint's reply is not usable"),
            })?;
        let nonce = Nonce::new(nonce.to_owned());
        let claims = match self.verify(&client, &answer, &nonce) {
            Err(ClaimsVerificationError::SignatureVerification(
                SignatureVerificationError::NoMatchingKey
                | SignatureVerificationError::CryptoError(_),
            )) => {
                let current = self.provider(&connection, Some(&provider)).await?;
                let current = self.client(&current)?;
                self.verify(&current, &answer, &nonce)
            }
            checked => checked,
        }
        .map_err(|e| {
            use ClaimsVerificationError::*;
            Failure::failed(match e {
                Expired(_) => "the ID token has expired. Check the clocks",
                InvalidAudience(why) if why == NO_PARTY => {
                    "the ID token is also for others, and has no azp claim that names this client"
                }
                InvalidAudience(_) => "the ID token is for another client",
                InvalidIssuer(_) => "the ID token names a different issuer",
                InvalidNonce(_) => "the ID token belongs to another sign-in",
                SignatureVerification(_) => "the ID token's signature could not be verified",
                _ => "the ID token is not usable",
            })
        })?;

        let subject = claims.subject().clone();
        let mut found = groups(&claims.additional_claims().all, &self.settings.groups_claim);
        let mut name = claims
            .name()
            .and_then(|n| n.get(None))
            .map(|n| n.to_string());
        let mut login = claims.preferred_username().map(|n| n.to_string());
        let mut email = claims.email().map(|e| e.to_string());
        // Providers may keep all but the subject out of the ID token.
        if (found.is_none() || name.is_none()) && client.user_info_url().is_some() {
            let info = client
                .user_info(answer.access_token().clone(), Some(subject.clone()))
                .map_err(|_| Failure::failed("the userinfo endpoint is not usable"))?
                .request_async(&http)
                .await;
            let info: Option<UserInfo> = match info {
                Ok(info) => Some(info),
                // Only the name is missing.
                Err(_) if found.is_some() => None,
                Err(UserInfoError::Request(_)) => {
                    return Err(Failure::unavailable(
                        "could not reach the identity provider's userinfo endpoint",
                    ));
                }
                Err(_) => return Err(Failure::failed("the userinfo reply is not usable")),
            };
            if let Some(info) = info {
                let all = &info.additional_claims().all;
                found = found.or_else(|| groups(all, &self.settings.groups_claim));
                name = name.or_else(|| Some(info.name()?.get(None)?.to_string()));
                login = login.or_else(|| Some(info.preferred_username()?.to_string()));
                email = email.or_else(|| Some(info.email()?.to_string()));
            }
        }
        let role = self
            .settings
            .role(&found.unwrap_or_default())
            .ok_or(Failure {
                code: "not_allowed",
                reason: "the person is in none of the groups that may use this server",
            })?;
        let email = display(&email.unwrap_or_default(), 254);
        let name = [name, login]
            .into_iter()
            .flatten()
            .map(|n| display(&n, 128))
            .chain([email.clone()])
            .find(|n| !n.is_empty())
            .unwrap_or_else(|| "Unnamed person".into());
        let id = Sha256::new()
            .chain_update(&self.settings.issuer)
            .chain_update([0])
            .chain_update(subject.as_str())
            .finalize();
        let id = hex::encode(id);
        Ok((Person { id, name, email }, role))
    }

    fn verify(
        &self,
        client: &Client,
        answer: &Answer,
        nonce: &Nonce,
    ) -> std::result::Result<
        openidconnect::IdTokenClaims<Claims, CoreGenderClaim>,
        ClaimsVerificationError,
    > {
        use CoreJwsSigningAlgorithm::*;
        let other = |text: &str| ClaimsVerificationError::Other(text.into());
        let token = answer.id_token().ok_or_else(|| other("no ID token"))?;
        // Only signatures made with a key that the provider alone holds. Its
        // metadata could also list `none`, or HMAC with the client secret.
        let verifier = client
            .id_token_verifier()
            .set_allowed_algs([
                RsaSsaPkcs1V15Sha256,
                RsaSsaPkcs1V15Sha384,
                RsaSsaPkcs1V15Sha512,
                RsaSsaPssSha256,
                RsaSsaPssSha384,
                RsaSsaPssSha512,
                EcdsaP256Sha256,
                EcdsaP384Sha384,
                EdDsa,
            ])
            // Whose they are doesn't matter if the token was issued to this
            // client, which azp has to say below.
            .set_other_audience_verifier_fn(|_| true);
        let claims = token.claims(&verifier, nonce)?;
        // The library leaves this one to us.
        let id = self.settings.client_id.as_str();
        match claims.authorized_party() {
            Some(party) if party.as_str() != id => {
                return Err(ClaimsVerificationError::InvalidAudience(String::new()));
            }
            Option::None if claims.audiences().iter().any(|aud| aud.as_str() != id) => {
                return Err(ClaimsVerificationError::InvalidAudience(NO_PARTY.into()));
            }
            _ => (),
        }
        if let Some(expected) = claims.access_token_hash() {
            let signature = ClaimsVerificationError::SignatureVerification;
            let actual = AccessTokenHash::from_token(
                answer.access_token(),
                token.signing_alg().map_err(signature)?,
                token.signing_key(&verifier).map_err(signature)?,
            )
            .map_err(|_| other("cannot check the access token"))?;
            if actual != *expected {
                return Err(other("another access token"));
            }
        }
        Ok(claims.clone())
    }

    /// Checks a finished token against fixed keys. Returns its subject.
    #[cfg(test)]
    pub(super) fn check(
        &self,
        keys: &Value,
        token: &str,
        nonce: &str,
    ) -> std::result::Result<String, String> {
        let issuer = &self.settings.issuer;
        let metadata: CoreProviderMetadata = serde_json::from_value(json!({
            "issuer": issuer, "authorization_endpoint": issuer, "jwks_uri": issuer,
            "response_types_supported": ["code"], "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
        }))
        .unwrap();
        let provider = Provider {
            metadata: metadata.set_jwks(serde_json::from_value(keys.clone()).unwrap()),
            read_at: Instant::now(),
        };
        let answer = json!({"access_token":"x","token_type":"Bearer","id_token":token});
        let answer = serde_json::from_value(answer).unwrap();
        let client = self.client(&provider).unwrap();
        self.verify(&client, &answer, &Nonce::new(nonce.into()))
            .map(|claims| claims.subject().to_string())
            .map_err(|e| e.to_string())
    }
}
