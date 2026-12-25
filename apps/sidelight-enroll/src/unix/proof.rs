//! What this server put on the device, kept privately so an answer that was lost can be found again. Written before the
//! device is asked for anything and confirmed after it is seen there. An app without a matching proof is someone
//! else's: the server never takes it over.
use super::deliver::{Installed, Version};
use super::{Result, state};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

const FOLDER: &str = "apps";
const LIMIT: u64 = 256 * 1024;

pub fn hex(digest: impl AsRef<[u8]>) -> String {
    let bytes = digest.as_ref().iter();
    bytes.map(|byte| format!("{byte:02x}")).collect()
}

/// Which install of the app a proof is about. The device numbers them, and each has a folder of its own.
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Copy {
    /// This one.
    Is(Option<String>),
    /// Any but the one there before.
    After(Option<String>),
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Proof {
    /// The SHA-256 of the library's file.
    pub ipa: String,
    /// Absent for the default install, including all older proofs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options_digest: Option<String>,
    pub team: String,
    pub device: String,
    /// The App ID, with its prefix.
    pub signed_as: String,
    pub version: Version,
    /// The file's own version, when another was chosen for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_version: Option<Version>,
    /// The certificate it was signed with. None once the device has refused new profiles for it: it is signed again.
    pub certificate: Option<String>,
    /// The SHA-256 of each profile the device must hold.
    pub profiles: Vec<String>,
    pub expires: String,
    pub copy: Copy,
}

impl Proof {
    fn describes(&self, app: &Installed, device: &str, team: &str) -> bool {
        self.device == device
            && self.team == team
            && app.team.as_deref() == Some(team)
            && self.signed_as == app.signed_as
            && self.version == app.version
    }

    /// Whether the device has exactly this: `app`, with `held` the profiles there.
    fn matches(&self, app: &Installed, held: &[String], device: &str, team: &str) -> bool {
        let same_copy = match &self.copy {
            Copy::Is(copy) => copy.is_some() && *copy == app.copy,
            Copy::After(None) => true,
            Copy::After(before) => app.copy.is_some() && *before != app.copy,
        };
        same_copy
            && self.describes(app, device, team)
            && !self.profiles.is_empty()
            && self.profiles.iter().all(|profile| held.contains(profile))
    }

    pub fn expired(&self) -> bool {
        let ends = plist::Date::from_xml_format(&self.expires);
        ends.map_or(true, |ends| {
            std::time::SystemTime::from(ends) <= std::time::SystemTime::now()
        })
    }
}

#[derive(Default, Serialize, Deserialize, PartialEq, Debug)]
pub struct Proofs {
    pub confirmed: Option<Proof>,
    /// Asked for, its answer not seen.
    pub pending: Option<Proof>,
}

impl Proofs {
    /// Empty when there are none that can be read.
    pub fn load(dir: &Path, id: &str) -> Self {
        let bytes = state::read_private(&dir.join(FOLDER), &format!("{id}.json"), LIMIT);
        let proofs = bytes.ok().and_then(|b| serde_json::from_slice(&b).ok());
        proofs.unwrap_or_default()
    }

    /// Replaces the file whole, on the disk when this returns.
    pub fn save(&self, dir: &Path, id: &str) -> Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        const FAILED: &str = "could not keep the proof of an installed app";
        let folder = dir.join(FOLDER);
        if !folder.exists() {
            let mut builder = std::fs::DirBuilder::new();
            builder.mode(0o700).create(&folder).map_err(|_| FAILED)?;
            state::sync(dir)?;
        }
        let bytes = serde_json::to_vec(self).map_err(|_| FAILED)?;
        state::replace(&folder, &format!("{id}.json"), &bytes)
    }

    /// The proof of what is on the device now, as a confirmed one.
    pub fn current(
        &self,
        app: &Installed,
        held: &[Vec<u8>],
        device: &str,
        team: &str,
    ) -> Option<Proof> {
        let held: Vec<_> = held.iter().map(|p| hex(Sha256::digest(p))).collect();
        let mut both = self.pending.iter().chain(&self.confirmed);
        let found = both.find(|proof| proof.matches(app, &held, device, team))?;
        Some(Proof {
            copy: Copy::Is(app.copy.clone()),
            ..found.clone()
        })
    }

    /// The proof that lets a refresh or an update replace `app`: the server put this version there. Weaker than
    /// `current`, so an ended profile or a device that renumbered its apps doesn't shut the server out. The same
    /// version put there again by a desktop with the same team can't be told apart by it.
    pub fn owned(&self, app: &Installed, device: &str, team: &str) -> Option<Proof> {
        let confirmed = self.confirmed.iter();
        // A first install that was never seen could be anyone's: only `current` tells.
        let pending = self.pending.iter().filter(|proof| match &proof.copy {
            Copy::After(None) => false,
            Copy::After(before) => *before != app.copy,
            Copy::Is(_) => true,
        });
        let mut both = confirmed.chain(pending);
        both.find(|proof| proof.describes(app, device, team))
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::super::scratch;
    use super::*;

    const TEAM: &str = "ABCDE12345";
    const DEVICE: &str = "00000000-1111111111111111";

    fn proof(build: &str, profile: &[u8], copy: Copy) -> Proof {
        Proof {
            ipa: "a".repeat(64),
            options_digest: None,
            team: TEAM.into(),
            device: DEVICE.into(),
            signed_as: "ABCDE12345.org.example.app".into(),
            version: Version::new("1.0".into(), build.into()),
            source_version: None,
            certificate: Some("01".into()),
            profiles: vec![hex(Sha256::digest(profile))],
            expires: "2999-01-01T00:00:00Z".into(),
            copy,
        }
    }

    fn app(build: &str, copy: Option<&str>) -> Installed {
        Installed {
            team: Some(TEAM.into()),
            signed_as: "ABCDE12345.org.example.app".into(),
            version: Version::new("1.0".into(), build.into()),
            copy: copy.map(str::to_owned),
        }
    }

    fn current(proofs: &Proofs, app: &Installed, held: &[&[u8]]) -> Option<Proof> {
        let held: Vec<_> = held.iter().map(|p| p.to_vec()).collect();
        proofs.current(app, &held, DEVICE, TEAM)
    }

    #[test]
    fn a_lost_first_install_is_found_only_as_it_was_sent() {
        let sent = proof("7", b"profile", Copy::After(None));
        let proofs = Proofs {
            confirmed: None,
            pending: Some(sent.clone()),
        };
        let found = current(&proofs, &app("7", Some("1 /a")), &[b"other", b"profile"]);
        assert_eq!(found.unwrap().copy, Copy::Is(Some("1 /a".into())));
        assert_eq!(current(&proofs, &app("7", Some("1 /a")), &[b"other"]), None);
        assert_eq!(
            current(&proofs, &app("8", Some("1 /a")), &[b"profile"]),
            None
        );
        let mut foreign = app("7", Some("1 /a"));
        foreign.team = Some("OTHER12345".into());
        assert_eq!(current(&proofs, &foreign, &[b"profile"]), None);
        let mut renamed = app("7", Some("1 /a"));
        renamed.signed_as = "ABCDE12345.org.example.other".into();
        assert_eq!(current(&proofs, &renamed, &[b"profile"]), None);
        let held = [b"profile".to_vec()];
        let there = app("7", Some("1 /a"));
        assert!(
            proofs
                .current(&there, &held, "another device", TEAM)
                .is_none()
        );
        assert!(
            proofs
                .current(&there, &held, DEVICE, "OTHER12345")
                .is_none()
        );
        assert_eq!(current(&Proofs::default(), &there, &[b"profile"]), None);
    }

    /// The desktop app, with the same team, may put the very same version over the server's.
    #[test]
    fn a_copy_installed_over_the_servers_is_not_the_servers() {
        let proofs = Proofs {
            confirmed: Some(proof("7", b"profile", Copy::Is(Some("1 /a".into())))),
            pending: None,
        };
        assert!(current(&proofs, &app("7", Some("1 /a")), &[b"profile"]).is_some());
        assert!(current(&proofs, &app("7", Some("2 /b")), &[b"profile"]).is_none());
        assert!(current(&proofs, &app("7", None), &[b"profile"]).is_none());
    }

    #[test]
    fn after_a_lost_update_either_version_is_known() {
        let before = Some("1 /a".to_owned());
        let proofs = Proofs {
            confirmed: Some(proof("7", b"old", Copy::Is(before.clone()))),
            pending: Some(proof("8", b"new", Copy::After(before))),
        };
        let build = |app: Installed, held: &[&[u8]]| {
            current(&proofs, &app, held).map(|proof| proof.version.build)
        };
        let both: &[&[u8]] = &[b"old", b"new"];
        assert_eq!(build(app("7", Some("1 /a")), both).as_deref(), Some("7"));
        assert_eq!(build(app("8", Some("2 /b")), both).as_deref(), Some("8"));
        assert_eq!(build(app("8", Some("1 /a")), both), None);
        assert_eq!(build(app("7", Some("2 /b")), both), None);
    }

    #[test]
    fn a_refresh_or_update_needs_a_version_the_server_put_there() {
        let first = Some("1 /a".to_owned());
        let mut proofs = Proofs {
            confirmed: Some(proof("7", b"old", Copy::Is(first.clone()))),
            pending: None,
        };
        let owned = |proofs: &Proofs, build, copy| {
            proofs
                .owned(&app(build, Some(copy)), DEVICE, TEAM)
                .is_some()
        };
        assert!(owned(&proofs, "7", "1 /a"));
        assert!(owned(&proofs, "7", "9 /z"), "renumbered");
        assert!(!owned(&proofs, "8", "2 /b"), "updated by a desktop");
        assert!(!owned(&Proofs::default(), "7", "1 /a"));
        proofs.confirmed.as_mut().unwrap().expires = "2020-01-01T00:00:00Z".into();
        assert!(owned(&proofs, "7", "1 /a"), "ended");
        proofs.pending = Some(proof("8", b"new", Copy::After(first)));
        assert!(owned(&proofs, "8", "2 /b"), "a lost update");
        let unseen = Proofs {
            confirmed: None,
            pending: Some(proof("7", b"new", Copy::After(None))),
        };
        assert!(!owned(&unseen, "7", "1 /a"));
    }

    #[test]
    fn proofs_are_kept_privately_and_replaced_whole() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch().unwrap();
        assert_eq!(Proofs::load(dir.path(), "app"), Proofs::default());
        let mut proofs = Proofs {
            confirmed: None,
            pending: Some(proof("7", b"profile", Copy::After(None))),
        };
        proofs.save(dir.path(), "app").unwrap();
        assert_eq!(Proofs::load(dir.path(), "app"), proofs);
        proofs.confirmed = proofs.pending.take();
        proofs.save(dir.path(), "app").unwrap();
        assert_eq!(Proofs::load(dir.path(), "app"), proofs);
        let file = dir.path().join(FOLDER).join("app.json");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::write(&file, "torn").unwrap();
        assert_eq!(Proofs::load(dir.path(), "app"), Proofs::default());
    }

    #[test]
    fn an_ended_or_unreadable_expiry_proves_nothing() {
        let mut proof = proof("7", b"profile", Copy::After(None));
        assert!(!proof.expired());
        for ended in ["2020-01-01T00:00:00Z", "soon"] {
            proof.expires = ended.into();
            assert!(proof.expired());
        }
    }
}
