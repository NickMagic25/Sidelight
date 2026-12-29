//! Health checks of Apple's services, for spotting Apple's changes early (docs/apple-changes.md). Each prints one
//! tab-separated line per result.

use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use clap::{Args, Subcommand};

use sidelight_core::auth::account::new_identity;
use sidelight_core::auth::{Account, anisette_data::AnisetteData};
use sidelight_core::developer::Platform;
use sidelight_core::routes::{Identity, Route, Routes, apply, forget, host};
use sidelight_core::{AnisetteConfiguration, Error, MobileProvision, results};
use sidelight_utils::Device;

use super::signed_in;

#[derive(Args, Debug)]
#[command(arg_required_else_help(true))]
pub struct CheckArgs {
    #[command(subcommand)]
    pub command: CheckCommands,
}

#[derive(Debug, Subcommand)]
pub enum CheckCommands {
    /// Apple's first sign-in step with a fake address: does Apple let this computer in, route by route?
    SignIn(SignInArgs),
    /// The routes Sidelight would sign in through, as it reads them from a data folder
    Routes(RoutesArgs),
    /// A brand-new computer, as a first sign-in sets one up: how many tries until Apple accepts one, and how long
    NewIdentity(NewIdentityArgs),
    /// The week's test profile on a device, through the saved sign-in: Apple still issues one, and the device still
    /// takes it. Replaces the last week's.
    Profile(ProfileArgs),
}

#[derive(Debug, Args)]
pub struct ProfileArgs {
    /// The team the profile belongs to
    #[arg(long, value_name = "TEAM")]
    pub team: String,
    /// The device, by UDID, reached by cable or Wi-Fi
    #[arg(long, value_name = "UDID")]
    pub udid: String,
}

#[derive(Debug, Args)]
pub struct RoutesArgs {
    /// Sidelight's data folder (read only)
    #[arg(long, value_name = "FOLDER")]
    pub data: PathBuf,
}

#[derive(Debug, Args)]
pub struct NewIdentityArgs {
    /// A data folder of the check's own, never Sidelight's: the computer accepted is set up there
    #[arg(long, value_name = "FOLDER")]
    pub data: PathBuf,
}

#[derive(Debug, Args)]
pub struct SignInArgs {
    /// A data folder of the check's own, never Sidelight's: its anisette state and result log go there
    #[arg(long, value_name = "FOLDER")]
    pub data: PathBuf,
    /// A fake address that belongs to nobody; without it, each route gets a new one (Apple locks an address tried
    /// a dozen times, even one that belongs to nobody)
    #[arg(long, value_name = "EMAIL")]
    pub email: Option<String>,
    /// Only this server, with --mac; otherwise every server with every Mac in the folder's list
    #[arg(long, value_name = "URL", requires = "mac")]
    pub server: Option<String>,
    /// The Mac to present, as "<client info>||<user agent>"
    #[arg(long, value_name = "IDENTITY", requires = "server")]
    pub mac: Option<String>,
}

pub async fn execute(args: CheckArgs) -> Result<()> {
    match args.command {
        CheckCommands::SignIn(args) => sign_in(args).await,
        CheckCommands::NewIdentity(args) => new_computer(args).await,
        CheckCommands::Profile(args) => {
            match profile(&args).await {
                Ok((expires, removed)) => println!("installed\t{expires}\t{removed} old removed"),
                Err((step, why)) => println!("failed\t{step}\t{}", why.replace(['\t', '\n'], " ")),
            }
            Ok(())
        }
        CheckCommands::Routes(args) => {
            let routes = Routes::load(&args.data);
            let mac = |i: &Identity| format!("{}||{}", i.client_info, i.user_agent);
            let active = routes.active();
            println!("active\t{}\t{}", active.server, mac(&active.identity));
            routes.servers.iter().for_each(|s| println!("server\t{s}"));
            routes
                .identities
                .iter()
                .for_each(|i| println!("mac\t{}", mac(i)));
            Ok(())
        }
    }
}

/// One line per route: server, Mac, verdict (accepted, refused, server failed, apple <code>, other), detail.
async fn sign_in(args: SignInArgs) -> Result<()> {
    let config = AnisetteConfiguration::default().set_configuration_path(args.data.clone());
    let routes = match (args.server, args.mac) {
        (Some(server), Some(mac)) => {
            let (client_info, user_agent) = mac.split_once("||").unwrap_or((&mac, ""));
            let identity = Identity {
                client_info: client_info.into(),
                user_agent: user_agent.into(),
            };
            vec![Route { server, identity }]
        }
        _ => {
            let list = Routes::load(&args.data);
            let pairs = list
                .servers
                .iter()
                .flat_map(|s| list.identities.iter().map(move |i| (s, i)));
            pairs
                .map(|(server, identity)| Route {
                    server: server.clone(),
                    identity: identity.clone(),
                })
                .collect()
        }
    };
    for route in routes {
        let email = args
            .email
            .clone()
            .unwrap_or_else(|| format!("sidelight-check-{}@gmail.com", random()));
        let saved = apply(&config, &route)
            .configuration_path()
            .join("state.plist")
            .exists();
        let (mut verdict, mut detail) = first_step(&config, &route, &email).await;
        if verdict == "apple -29004" {
            forget(&config, &route);
            let mut refused = 1;
            let found = new_identity::find(
                &config,
                std::slice::from_ref(&route),
                new_identity::MOST,
                || Ok(()),
                || refused += 1,
            )
            .await;
            let which = if saved { ", the saved one refused" } else { "" };
            (verdict, detail) = match found {
                Ok(_) => (
                    "accepted".into(),
                    format!("after {refused} refused with -29004{which}"),
                ),
                Err(Error::StillRefused(_, words)) => {
                    let words = reason(words);
                    (verdict, format!("{words} ({refused} tries{which})"))
                }
                Err(Error::SignInRefused(why)) => ("refused".into(), why),
                Err(e @ Error::Anisette(_)) => ("server failed".into(), e.to_string()),
                Err(e) => ("other".into(), e.to_string()),
            };
        }
        let detail = detail.replace(['\t', '\n'], " ");
        println!("{}\t{}\t{verdict}\t{detail}", route.server, route.mac());
    }
    Ok(())
}

/// One line: accepted or none, tries, seconds, then the server that took one, or why none was.
async fn new_computer(args: NewIdentityArgs) -> Result<()> {
    let config = AnisetteConfiguration::default().set_configuration_path(args.data.clone());
    let routes = Routes::load(&args.data).candidates();
    let began = Instant::now();
    let mut refused = 0;
    let found = new_identity::find(
        &config,
        &routes,
        new_identity::MOST,
        || Ok(()),
        || refused += 1,
    )
    .await;
    let seconds = began.elapsed().as_secs();
    match found {
        Ok(data) => println!(
            "accepted\t{}\t{seconds}\t{}",
            refused + 1,
            host(&data.route.server)
        ),
        Err(e) => println!(
            "none\t{refused}\t{seconds}\t{}",
            e.to_string().replace(['\t', '\n'], " ")
        ),
    }
    Ok(())
}

async fn first_step(
    config: &AnisetteConfiguration,
    route: &Route,
    email: &str,
) -> (String, String) {
    let anisette = match AnisetteData::with_route(config.clone(), route.clone()).await {
        Ok(anisette) => anisette,
        Err(e) => return ("server failed".into(), e.to_string()),
    };
    let mut account = match Account::new_with_anisette(anisette) {
        Ok(account) => account,
        Err(e) => return ("other".into(), e.to_string()),
    };
    // Any password does: the address belongs to nobody. Apple's answer about the account (unknown, or locked) means
    // this computer got through
    match account.login_email_pass(email, &random()).await {
        Err(Error::AuthSrpWithMessage(-20970 | -20209, message)) => ("accepted".into(), message),
        Err(Error::AuthSrpWithMessage(code, words)) => (format!("apple {code}"), reason(words)),
        Err(Error::SignInRefused(why)) => ("refused".into(), why),
        Err(e) => ("other".into(), e.to_string()),
        Ok(_) => ("other".into(), "Apple signed in a fake address".into()),
    }
}

fn reason(words: String) -> String {
    match words.trim() {
        "" => "Apple gave no reason".into(),
        _ => words,
    }
}

/// Hex from the clock, different on every call.
fn random() -> String {
    format!(
        "{:x}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}

/// The test profile's App ID, made once per team and kept.
const CHECK_APP: &str = "Sidelight Check";

/// The profile's expiry date and how many older test profiles came off; or the step that failed and why, in codes.
async fn profile(args: &ProfileArgs) -> Result<(String, usize), (&'static str, String)> {
    let apple = |e: Error| results::outcome(&e);
    let session = signed_in().await.map_err(|e| match e.downcast::<Error>() {
        Ok(e) => ("account", apple(e)),
        Err(_) => ("account", "no saved sign-in".into()),
    })?;
    let identifier = format!("check.sidelight.{}", args.team.to_lowercase());
    let app_id = session
        .qh_ensure_app_id(&args.team, CHECK_APP, &identifier)
        .await;
    let app_id = app_id.map_err(|e| ("app id", apple(e)))?;
    let profile = session
        .qh_get_profile(&args.team, &app_id.app_id_id, Platform::Ios)
        .await;
    let profile = profile
        .map_err(|e| ("profile", apple(e)))?
        .provisioning_profile;
    let profile = MobileProvision::load_with_bytes(profile.encoded_profile.into());
    let profile = profile.map_err(|e| ("profile", apple(e)))?;
    let (uuid, expires) = facts(&profile.data).ok_or(("profile", "unreadable".to_string()))?;

    let found = sidelight_utils::service_devices(&sidelight_utils::usbmuxd()).await;
    let found = found.map_err(|e| ("device", e.to_string()))?;
    let found = found
        .into_iter()
        .find(|d| d.udid == args.udid && !sidelight_utils::left_out(d));
    let device = match found {
        Some(found) => Device::new(found).await,
        // Windows: a phone on Wi-Fi, which Sidelight finds itself.
        #[cfg(windows)]
        None => sidelight_utils::wifi::on_wifi_named(&args.udid)
            .await
            .ok_or(("device", "not found".to_string()))?,
        #[cfg(not(windows))]
        None => return Err(("device", "not found".to_string())),
    };
    device
        .install_profile(&profile)
        .await
        .map_err(|e| ("install", e.to_string()))?;

    // Last week's test profiles come off; anything else on the device is left alone
    let tidy = async {
        let mut misagent = device.link("sidelight_check")?.misagent().await?;
        let mut removed = 0;
        for other in misagent.copy_all().await? {
            let ours =
                app_identifier(&other).is_some_and(|a| a.ends_with(&format!(".{identifier}")));
            if let (true, Some((id, _))) = (ours, facts(&other)) {
                if id != uuid {
                    misagent.remove(&id).await?;
                    removed += 1;
                }
            }
        }
        Ok::<_, sidelight_utils::Error>(removed)
    };
    let removed = tidy.await.map_err(|e| ("tidy", e.to_string()))?;
    Ok((expires, removed))
}

/// A profile's signed plist.
fn plist_of(data: &[u8]) -> Option<plist::Dictionary> {
    let start = data.windows(6).position(|w| w == b"<plist")?;
    let end = data.windows(8).rposition(|w| w == b"</plist>")? + 8;
    plist::Value::from_reader_xml(&data[start..end])
        .ok()?
        .into_dictionary()
}

/// A profile's UUID and expiry date (`2026-12-12`).
fn facts(data: &[u8]) -> Option<(String, String)> {
    let plist = plist_of(data)?;
    let uuid = plist.get("UUID")?.as_string()?.to_string();
    let expires = plist.get("ExpirationDate")?.as_date()?.to_xml_format();
    Some((uuid, expires.chars().take(10).collect()))
}

fn app_identifier(data: &[u8]) -> Option<String> {
    let plist = plist_of(data)?;
    let entitlements = plist.get("Entitlements")?.as_dictionary()?;
    Some(
        entitlements
            .get("application-identifier")?
            .as_string()?
            .to_string(),
    )
}
