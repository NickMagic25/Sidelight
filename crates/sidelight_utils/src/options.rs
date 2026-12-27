//! What was chosen for one signing: the app's new name and look, how it is signed and where it goes.

use std::{fmt, path::PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SignerOptions {
    pub custom_name: Option<String>,
    pub custom_identifier: Option<String>,
    pub custom_version: Option<String>,
    pub custom_icon: Option<PathBuf>,
    /// Used in place of the profile's entitlements, and only with `single_profile`.
    pub custom_entitlements: Option<PathBuf>,
    pub features: SignerFeatures,
    pub embedding: SignerEmbedding,
    pub mode: SignerMode,
    pub install_mode: SignerInstallMode,
    pub tweaks: Option<Vec<PathBuf>>,
    /// Add-ons left out of the app, by their folder in `PlugIns` (such as `Widget.appex`).
    pub removed_addons: Vec<String>,
    pub app: SignerApp,
    /// Refreshed automatically before the signature runs out.
    pub refresh: bool,
}

impl SignerOptions {
    /// The starting choices for a known app: LiveContainer carries one profile for everything inside it.
    pub fn new_for_app(app: SignerApp) -> Self {
        let single_profile = matches!(
            app,
            SignerApp::LiveContainer | SignerApp::LiveContainerAndSideStore
        );
        Self {
            app,
            embedding: SignerEmbedding { single_profile },
            ..Self::default()
        }
    }
}

/// Changes to the app's Info.plist and program, each off unless chosen.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SignerFeatures {
    pub support_minimum_os_version: bool,
    pub support_file_sharing: bool,
    pub support_game_mode: bool,
    pub support_ellekit: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SignerEmbedding {
    /// One profile, the main app's, signs every part.
    pub single_profile: bool,
}

/// Whether the signed app goes onto a device or into a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignerInstallMode {
    #[default]
    Install,
    Export,
}

impl fmt::Display for SignerInstallMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Install => "Install",
            Self::Export => "Export",
        })
    }
}

/// How the app is signed: with the Apple ID's certificate, ad hoc, or left exactly as it came.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignerMode {
    #[default]
    Pem,
    Adhoc,
    None,
}

impl fmt::Display for SignerMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pem => "Apple ID",
            Self::Adhoc => "Adhoc",
            Self::None => "No Modify",
        })
    }
}

/// An installed or chosen app: which kind it is, and its own bundle ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignerAppReal {
    pub app: SignerApp,
    pub bundle_id: Option<String>,
}

impl SignerAppReal {
    pub fn from_bundle_identifier(identifier: Option<&str>) -> Self {
        Self::from_bundle_identifier_and_name(identifier, None)
    }

    pub fn from_bundle_identifier_and_name(identifier: Option<&str>, name: Option<&str>) -> Self {
        Self {
            app: SignerApp::from_bundle_identifier_or_name(identifier, name),
            bundle_id: identifier.map(str::to_owned),
        }
    }
}

/// The apps that get special handling: a pairing file, a certificate inside, or one profile for all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignerApp {
    #[default]
    Default,
    Antrag,
    Feather,
    Protokolle,
    AltStore,
    SideStore,
    LiveContainer,
    LiveContainerAndSideStore,
    StikDebug,
    SparseBox,
    EnsWilde,
    ByeTunes,
    StikStore,
    Reynard,
    Ksign,
    AutoCapture,
}

/// Bundle IDs the apps are published under; an ID containing one of these is that app. First match wins.
const BY_IDENTIFIER: [(&str, SignerApp); 15] = [
    ("com.kdt.livecontainer", SignerApp::LiveContainer),
    ("thewonderofyou.syslog", SignerApp::Protokolle),
    ("thewonderofyou.antrag2", SignerApp::Antrag),
    ("thewonderofyou.Feather", SignerApp::Feather),
    ("com.SideStore.SideStore", SignerApp::SideStore),
    ("com.rileytestut.AltStore", SignerApp::AltStore),
    ("com.stik.sj", SignerApp::StikDebug),
    ("com.kdt.SparseBox", SignerApp::SparseBox),
    ("com.yangjiii.EnsWilde", SignerApp::EnsWilde),
    ("com.EduAlexxis.MusicManager", SignerApp::ByeTunes),
    ("me.stik.store", SignerApp::StikStore),
    ("app.stik.store", SignerApp::StikStore),
    ("com.minh-ton.Reynard", SignerApp::Reynard),
    ("nya.asami.ksign", SignerApp::Ksign),
    ("com.halfeatentoast.devcapture", SignerApp::AutoCapture),
];

/// Words in an app's name, for copies re-signed under another ID. Matched against the name in lower case with
/// only letters and digits kept, so the last can never match; it is kept as it always was.
const BY_NAME: [(&str, SignerApp); 14] = [
    ("livecontainer", SignerApp::LiveContainer),
    ("sidestore", SignerApp::SideStore),
    ("altstore", SignerApp::AltStore),
    ("feather", SignerApp::Feather),
    ("antrag", SignerApp::Antrag),
    ("protokolle", SignerApp::Protokolle),
    ("stikdebug", SignerApp::StikDebug),
    ("sparsebox", SignerApp::SparseBox),
    ("enswilde", SignerApp::EnsWilde),
    ("byetunes", SignerApp::ByeTunes),
    ("stikstore", SignerApp::StikStore),
    ("reynard", SignerApp::Reynard),
    ("ksign", SignerApp::Ksign),
    ("dev auto capture", SignerApp::AutoCapture),
];

impl SignerApp {
    pub fn from_bundle_identifier(identifier: Option<impl AsRef<str>>) -> Self {
        let Some(identifier) = identifier else {
            return Self::Default;
        };
        let identifier = identifier.as_ref();
        BY_IDENTIFIER
            .iter()
            .find(|(known, _)| identifier.contains(known))
            .map_or(Self::Default, |&(_, app)| app)
    }

    /// By bundle ID first, then by name.
    pub fn from_bundle_identifier_or_name(
        identifier: Option<impl AsRef<str>>,
        name: Option<impl AsRef<str>>,
    ) -> Self {
        let by_identifier = Self::from_bundle_identifier(identifier);
        let Some(name) = name.filter(|_| by_identifier == Self::Default) else {
            return by_identifier;
        };
        let plain: String = name
            .as_ref()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        BY_NAME
            .iter()
            .find(|(word, _)| plain.contains(word))
            .map_or(Self::Default, |&(_, app)| app)
    }

    /// Takes a pairing file when installed from the signing screen.
    pub fn supports_pairing_file(&self) -> bool {
        !matches!(self, Self::Default | Self::LiveContainer | Self::AltStore)
    }

    /// Takes a pairing file from the utilities screen, which also reaches LiveContainer's SideStore.
    pub fn supports_pairing_file_alt(&self) -> bool {
        !matches!(self, Self::Default | Self::AltStore)
    }

    /// Where SideStore keeps its settings: in its own app folder, or LiveContainer's Documents. `id`: the installed app's.
    pub fn sidestore_settings_path(&self, id: &str) -> Option<String> {
        match self {
            Self::SideStore => Some(format!("/Library/Preferences/{id}.plist")),
            Self::LiveContainerAndSideStore => Some(
                "/Documents/SideStore/Library/Preferences/com.SideStore.SideStore.plist".to_owned(),
            ),
            _ => None,
        }
    }

    /// On a device with this system version, only the newer kind of pairing file (RemotePairing) works in this app:
    /// SideStore can't use a computer's record over its VPN from iOS 26.4, and the others take no record at all.
    pub fn needs_newer_pairing(&self, system: &str) -> bool {
        use crate::github_releases::{compare, numbers};
        let from: &[u64] = match self {
            Self::SideStore | Self::LiveContainer | Self::LiveContainerAndSideStore => &[26, 4],
            Self::StikDebug | Self::ByeTunes | Self::AutoCapture => &[17, 4],
            _ => return false,
        };
        compare(&numbers(system), from).is_ge()
    }

    /// Where in the app's own Documents folder its pairing file goes.
    pub fn pairing_file_path(&self) -> Option<&'static str> {
        Some(match self {
            Self::SideStore => "/Documents/ALTPairingFile.mobiledevicepairing",
            Self::LiveContainer | Self::LiveContainerAndSideStore => {
                "/Documents/SideStore/Documents/ALTPairingFile.mobiledevicepairing"
            }
            Self::ByeTunes => "/Documents/pairing file/pairingFile.plist",
            Self::AutoCapture => "/Documents/rpPairingFile.plist",
            Self::Default | Self::AltStore => return None,
            _ => "/Documents/pairingFile.plist",
        })
    }
}

impl fmt::Display for SignerApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LiveContainerAndSideStore => f.write_str("LiveContainer"),
            Self::AutoCapture => f.write_str("Dev Auto Capture"),
            other => fmt::Debug::fmt(other, f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apps already on a device were saved with ticks that are gone now: their choices still load.
    #[test]
    fn choices_saved_with_ticks_that_are_gone_still_load() {
        let saved = serde_json::json!({ "features": {
            "support_file_sharing": true, "support_liquid_glass": true,
            "support_pro_motion": true, "support_ipad_fullscreen": true, "remove_url_schemes": true,
        }});
        let options: SignerOptions = serde_json::from_value(saved).unwrap();
        assert!(options.features.support_file_sharing);
    }

    #[test]
    fn sidestore_keeps_its_settings_in_its_own_folder_or_livecontainers() {
        let path = |app: SignerApp| app.sidestore_settings_path("com.SideStore.SideStore.TEAM");
        assert_eq!(
            path(SignerApp::SideStore).unwrap(),
            "/Library/Preferences/com.SideStore.SideStore.TEAM.plist"
        );
        assert_eq!(
            path(SignerApp::LiveContainerAndSideStore).unwrap(),
            "/Documents/SideStore/Library/Preferences/com.SideStore.SideStore.plist"
        );
        assert_eq!(path(SignerApp::LiveContainer), None);
    }

    #[test]
    fn options_round_trip() {
        let mut options = SignerOptions::new_for_app(SignerApp::LiveContainer);
        options.custom_name = Some("Games".into());
        options.custom_icon = Some(PathBuf::from("/x/icon.png"));
        options.tweaks = Some(vec![PathBuf::from("/x/a.deb"), PathBuf::from("/x/b.dylib")]);
        options.features.support_file_sharing = true;
        options.mode = SignerMode::default();
        let back: SignerOptions =
            serde_json::from_str(&serde_json::to_string(&options).unwrap()).unwrap();
        assert_eq!(back.custom_name.as_deref(), Some("Games"));
        assert_eq!(back.custom_icon, options.custom_icon);
        assert_eq!(back.tweaks, options.tweaks);
        assert!(back.features.support_file_sharing);
        assert_eq!(back.app, SignerApp::LiveContainer);
        assert_eq!(back.install_mode, options.install_mode);
        let empty: SignerOptions = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.app, SignerApp::Default);
        assert!(empty.custom_name.is_none() && !empty.refresh);
    }
}
