//! The everyday calls, with the server's own names. Unknown fields are ignored, and an unknown value never stops the
//! rest of a list from being read, so a newer server still works.
use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::request::download::{Cut, Got};
use super::request::{Call, Form, Outgoing};
use super::{Access, Linked, Result, safe_id};

/// A server's own limit on one upload is 15 minutes; its answer comes just after.
pub(super) const UPLOAD: Duration = Duration::from_secs(930);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    #[default]
    #[serde(other)]
    User,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Me {
    pub role: Role,
    pub user: Option<User>,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
pub struct User {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
}

impl std::fmt::Debug for User {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("User([private])")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Capabilities {
    pub version: String,
    pub upload_limit_bytes: u64,
    pub install: bool,
    pub refresh: bool,
    pub update: bool,
    /// Why there are no installs, in the server's words.
    pub reason: Option<String>,
    /// It can take over an app this computer installed.
    pub take_over: bool,
    /// Devices can be set up from here.
    pub web_setup: bool,
    /// It can sign a file without installing it.
    pub export: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct App {
    pub id: String,
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub size_bytes: u64,
    pub uploaded_at: DateTime<Utc>,
    /// Its add-ons, as `removedAddons` names them. `None` if the server doesn't know them.
    #[serde(default)]
    pub addons: Option<Vec<String>>,
    /// The version other clients get.
    #[serde(default)]
    pub is_default: bool,
    /// What it's made for. `None` if the server doesn't say, as an older one never does.
    #[serde(default, deserialize_with = "known_platform")]
    pub platform: Option<Platform>,
    /// The server has its icon.
    #[serde(default)]
    pub has_icon: bool,
}

/// A platform this app doesn't know is no reason to call a copy one for iPhones.
fn known_platform<'de, D: serde::Deserializer<'de>>(
    from: D,
) -> std::result::Result<Option<Platform>, D::Error> {
    Ok(match Value::deserialize(from)?.as_str() {
        Some("ios") => Some(Platform::Phone),
        Some("tvos") => Some(Platform::Tv),
        _ => None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum Platform {
    #[serde(rename = "tvos")]
    Tv,
    #[serde(other)]
    Phone,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub reason: Option<String>,
    pub platform: Platform,
    /// Whose it is hasn't been settled: only admins see it.
    #[serde(default)]
    pub unowned: bool,
    /// The Apple team that signs for it, once the server has one.
    #[serde(default)]
    pub signing_team: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Install,
    Refresh,
    Update,
    /// Making a signed file, or something this app doesn't know.
    #[serde(other)]
    Export,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
    Succeeded,
    NeedsAttention,
    /// It may have happened. A status this app doesn't know is told the same way.
    #[serde(other)]
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub action: Action,
    pub device_id: String,
    pub app_id: String,
    pub bundle_id: String,
    pub created_at: DateTime<Utc>,
    pub status: Status,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub options: Options,
    #[serde(default)]
    pub automatic: bool,
    #[serde(default)]
    pub auto_refresh: bool,
    /// The transfer it was asked for with (`TakeOver::transfer_id`).
    #[serde(default)]
    pub transfer_id: Option<String>,
    /// How long the server keeps the file an export made.
    #[serde(default)]
    pub export_until: Option<DateTime<Utc>>,
}

impl Job {
    pub fn active(&self) -> bool {
        matches!(self.status, Status::Queued | Status::Running)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installation {
    pub app_id: String,
    pub device_id: String,
    pub bundle_id: String,
    /// The identifier it has on the device.
    #[serde(default)]
    pub installed_bundle_id: String,
    #[serde(default)]
    pub options: Options,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub auto_refresh: bool,
    #[serde(default)]
    pub next_refresh_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub attention: Option<String>,
    /// The transfer that put it there.
    #[serde(default)]
    pub transfer_id: Option<String>,
}

/// How an app was signed, exactly as the server says it: a retry must send the same back.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Value")]
pub struct Options(Map<String, Value>);

impl From<Value> for Options {
    fn from(value: Value) -> Self {
        Self(match value {
            Value::Object(options) => options,
            _ => Map::new(),
        })
    }
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Options({})", self.0.len())
    }
}

const ADMINS: [&str; 5] = [
    "certificateId",
    "entitlementsId",
    "iconId",
    "tweaks",
    "shareKey",
];

impl Options {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// A text option, or nothing.
    pub fn text(&self, key: &str) -> &str {
        self.0.get(key).and_then(Value::as_str).unwrap_or_default()
    }

    pub fn on(&self, key: &str) -> bool {
        self.0.get(key) == Some(&Value::Bool(true))
    }

    pub fn list(&self, key: &str) -> Vec<&str> {
        let list = self.0.get(key).and_then(Value::as_array);
        list.into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect()
    }

    pub fn set(&mut self, key: &str, value: impl Into<Value>) {
        self.0.insert(key.to_owned(), value.into());
    }

    /// The options that use an admin's files or key.
    pub fn for_admins(&self) -> bool {
        ADMINS.iter().any(|key| self.0.contains_key(*key))
    }

    /// Leaves out what only an admin may choose.
    pub fn drop_admins(&mut self) {
        for key in ADMINS.iter().chain(&["signing"]) {
            self.0.remove(*key);
        }
    }

    /// Apple renews what an Apple Account signs. Nothing else can be refreshed.
    pub fn renewable(&self) -> bool {
        self.text("certificateId").is_empty() && !matches!(self.text("signing"), "adhoc" | "keep")
    }

    /// The app gets a copy of the signing key, which a person has to agree to each time.
    pub fn shares_key(&self) -> bool {
        self.on("shareKey")
    }
}

/// Taking over an app this computer installed: the server checks all three before it changes anything.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeOver {
    pub installed_bundle_id: String,
    pub team_id: String,
    pub udid: String,
    /// Made here, 64 hexadecimal characters. The server gives it back with what became of this order.
    pub transfer_id: String,
}

impl std::fmt::Debug for TakeOver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TakeOver([private])")
    }
}

/// One install, refresh or update to ask for. Only an install says how to sign and whether to refresh.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Order {
    pub device_id: String,
    pub action: Action,
    pub app_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_refresh: Option<bool>,
    #[serde(skip_serializing_if = "Options::is_empty")]
    pub options: Options,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub confirm_replace: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub confirm_share_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub take_over: Option<TakeOver>,
}

impl Order {
    pub fn new(action: Action, device: &str, app: &str) -> Self {
        Self {
            device_id: device.to_owned(),
            action,
            app_id: app.to_owned(),
            auto_refresh: None,
            options: Options::default(),
            confirm_replace: false,
            confirm_share_key: false,
            take_over: None,
        }
    }

    /// The credential it has to go out with.
    pub fn access(&self) -> Access {
        match self.action == Action::Export || self.confirm_share_key || self.options.for_admins() {
            true => Access::Management,
            false => Access::Everyday,
        }
    }
}

/// Who the link is for and what the server can do.
pub async fn about(linked: &Linked) -> Result<(Me, Capabilities)> {
    let session = linked.session(Access::Everyday)?;
    futures::try_join!(
        session.send(Call::get(&["me"])),
        session.send(Call::get(&["capabilities"])),
    )
}

/// The library, newest first within an app as the server sends it.
pub async fn apps(linked: &Linked) -> Result<Vec<App>> {
    #[derive(Deserialize)]
    struct Reply {
        apps: Vec<App>,
    }
    let session = linked.session(Access::Everyday)?;
    let Reply { mut apps } = session.send(Call::get(&["apps"])).await?;
    let mut seen = HashSet::new();
    apps.retain(|app| safe_id(&app.id) && seen.insert(app.id.clone()));
    Ok(apps)
}

pub async fn devices(linked: &Linked) -> Result<Vec<Device>> {
    #[derive(Deserialize)]
    struct Reply {
        devices: Vec<Device>,
    }
    let session = linked.session(Access::Everyday)?;
    let Reply { mut devices } = session.send(Call::get(&["devices"])).await?;
    let mut seen = HashSet::new();
    devices.retain(|device| safe_id(&device.id) && seen.insert(device.id.clone()));
    Ok(devices)
}

/// What's been asked for, newest last, and what's installed where.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Work {
    pub operations: Vec<Job>,
    pub installations: Vec<Installation>,
}

pub async fn work(linked: &Linked) -> Result<Work> {
    let session = linked.session(Access::Everyday)?;
    let mut work: Work = session.send(Call::get(&["operations"])).await?;
    work.installations
        .retain(|held| safe_id(&held.app_id) && safe_id(&held.device_id));
    Ok(work)
}

/// The largest icon a server sends.
const ICON_LIMIT: usize = 256 * 1024;

/// An app's icon, a PNG. The code `no_icon` says that it has none.
pub async fn icon(linked: &Linked, app: &str) -> Result<Vec<u8>> {
    linked
        .session(Access::Everyday)?
        .bytes(Call::get(&["apps", app, "icon"]), "image/png", ICON_LIMIT)
        .await
}

/// Downloads the file an export made into `file`, which has to be empty.
pub async fn exported(
    linked: &Linked,
    job: &str,
    file: &mut tokio::fs::File,
    got: &Got,
) -> std::result::Result<(), Cut> {
    let call = Call::get(&["operations", job, "ipa"]).timeout(UPLOAD);
    linked
        .session(Access::Management)?
        .download(call, file, got)
        .await
}

/// Asks for an install, refresh or update. It's sent once and never again by itself.
pub async fn order(linked: &Linked, order: &Order) -> Result<Job> {
    let session = linked.session(order.access())?;
    session
        .send(Call::change(Method::POST, &["operations"]).json(order))
        .await
}

/// Turns the server's own refreshing of an app on a device on or off.
pub async fn auto_refresh(linked: &Linked, app: &str, device: &str, on: bool) -> Result<()> {
    let call = Call::change(Method::PUT, &["installations", app])
        .query("deviceId", device)
        .json(&json!({"autoRefresh": on}));
    let _: Installation = linked.session(Access::Everyday)?.send(call).await?;
    Ok(())
}

/// The server stops looking after an app on a device. The app stays there.
pub async fn stop_managing(linked: &Linked, app: &str, device: &str) -> Result<()> {
    let call = Call::change(Method::DELETE, &["installations", app]).query("deviceId", device);
    linked.session(Access::Everyday)?.done(call).await
}

/// Adds an IPA to the library, as an admin.
pub async fn import(linked: &Linked, file: Outgoing) -> Result<App> {
    let call = Call::change(Method::POST, &["apps"])
        .file(file)
        .timeout(UPLOAD);
    linked.session(Access::Everyday)?.send(call).await
}

/// Adds a signing file, and gives its ID. It takes management.
pub async fn add_asset(linked: &Linked, kind: &str, file: &std::path::Path) -> Result<String> {
    #[derive(Deserialize)]
    struct Asset {
        id: String,
    }
    let form = Form::new()
        .field("kind", &kind.to_owned().into())
        .file("file", file)
        .await?;
    let call = Call::change(Method::POST, &["assets"])
        .form(form)
        .timeout(UPLOAD);
    let Asset { id } = linked.session(Access::Management)?.send(call).await?;
    match safe_id(&id) {
        true => Ok(id),
        false => Err(super::Error::Unknown),
    }
}

/// Removes a signing file that nothing uses.
pub async fn remove_asset(linked: &Linked, id: &str) -> Result<()> {
    let call = Call::change(Method::DELETE, &["assets", id]);
    linked.session(Access::Management)?.done(call).await
}

/// Ends this link on the server. One that's already gone counts as ended.
pub async fn unlink(linked: &Linked) -> Result<()> {
    let call = Call::change(Method::DELETE, &["links", &linked.record.id]);
    match linked.session(Access::Everyday)?.done(call).await {
        Err(super::Error::Ended(_)) => Ok(()),
        Err(error) if error.code() == Some("not_found") => Ok(()),
        done => done,
    }
}
