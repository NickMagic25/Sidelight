//! Tweaks: libraries, frameworks, bundles and extensions copied into the app before it is signed, the libraries
//! and frameworks also added to the list the app's program loads at start. A .deb package is unpacked and
//! everything of those kinds in its usual install folders goes in.

use crate::{Bundle, Error, copy_dir_recursively, copy_file, stage::Stage};
use decompress::ExtractOpts;
use sidelight_core::MachO;
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// ElleKit, the hooking library tweaks call, built for apps on unjailbroken devices.
const ELLEKIT: &[u8] = include_bytes!("./ellekit.deb");

/// Where a .deb's files go on a jailbroken device, rootful and rootless; only these are looked through.
const DEB_FOLDERS: [&str; 8] = [
    "Library/MobileSubstrate/DynamicLibraries",
    "usr/lib",
    "Library/Frameworks",
    "Library/Application Support",
    "var/jb/Library/MobileSubstrate/DynamicLibraries",
    "var/jb/usr/lib",
    "var/jb/Library/Frameworks",
    "var/jb/Library/Application Support",
];

pub struct Tweak {
    path: PathBuf,
    app: PathBuf,
    stage: Stage,
}

#[derive(Clone, Copy)]
enum Kind {
    Deb,
    Library,
    Framework,
    Bundle,
    Extension,
}

impl Kind {
    fn of(name: &str) -> Option<Self> {
        let (_, extension) = name.rsplit_once('.')?;
        Some(match extension {
            "deb" => Self::Deb,
            "dylib" => Self::Library,
            "framework" => Self::Framework,
            "bundle" => Self::Bundle,
            "appex" => Self::Extension,
            _ => return None,
        })
    }
}

impl Tweak {
    pub async fn install_ellekit(app_bundle: &Bundle) -> Result<(), Error> {
        let stage = Stage::new("ellekit")?;
        let deb = stage.path().join("ellekit.deb");
        tokio::fs::write(&deb, ELLEKIT).await?;
        Tweak::new(&deb, app_bundle).await?.install_deb().await
    }

    /// Refuses a path that doesn't exist or isn't one of the five kinds.
    pub async fn new<P: AsRef<Path>>(tweak_path: P, app_bundle: &Bundle) -> Result<Self, Error> {
        let path = tweak_path.as_ref();
        if !path.exists() {
            return Err(Error::TweakInvalidPath);
        }
        let name = file_name(path)?;
        if Kind::of(name).is_none() {
            return Err(Error::UnsupportedFileType(name.to_owned()));
        }
        let app = app_bundle.bundle_dir().clone();
        Ok(Self {
            path: path.to_owned(),
            app,
            stage: Stage::new("tweak")?,
        })
    }

    pub async fn apply(&self) -> Result<(), Error> {
        match Kind::of(file_name(&self.path)?) {
            Some(Kind::Deb) => self.install_deb().await,
            Some(kind) => self.install(kind, &self.path).await,
            None => Ok(()),
        }
    }

    /// Unpacks the .deb (an ar archive holding data.tar, compressed in one of several ways) in the work folder. One
    /// with nothing for an app is let through: people add those too.
    async fn install_deb(&self) -> Result<(), Error> {
        let outer = self.stage.path().join("ar_contents");
        let files = self.stage.path().join("deb_contents");
        tokio::fs::create_dir_all(&files).await?;
        tokio::fs::create_dir_all(&outer).await?;
        unpack(self.path.clone(), outer.clone())
            .await
            .map_err(|e| match e {
                Error::TweakExtractionFailed(_) => {
                    Error::TweakExtractionFailed("Failed to extract .ar archive".into())
                }
                other => other,
            })?;

        // However it's compressed: a way `unpack` doesn't know is an error.
        let data = listed_last_first(&outer)
            .await?
            .into_iter()
            .find(|path| file_name(path).is_ok_and(|name| name.starts_with("data.tar")))
            .ok_or_else(|| Error::TweakExtractionFailed("no data.tar inside".into()))?;
        unpack(data, files.clone()).await.map_err(|e| match e {
            Error::TweakExtractionFailed(e) => {
                Error::TweakExtractionFailed(format!("Failed to extract data.tar: {e}"))
            }
            other => other,
        })?;

        let mut found = DEB_FOLDERS.map(|f| files.join(f)).to_vec();
        found.retain(|folder| folder.exists());
        if found.is_empty() {
            log::warn!("{} has nothing an app can use", self.path.display());
        }
        for folder in &found {
            self.install_everything_in(folder).await?;
        }
        Ok(())
    }

    /// Installs every library, framework, bundle and extension under `folder` in name order, as Linux lists folders
    /// in no set order. What's installed whole isn't looked inside; links are skipped.
    async fn install_everything_in(&self, folder: &Path) -> Result<(), Error> {
        let mut to_visit = listed_last_first(folder).await?;
        while let Some(path) = to_visit.pop() {
            if tokio::fs::symlink_metadata(&path).await?.is_symlink() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let kind = Kind::of(name);
            if path.is_file() {
                if let Some(Kind::Library) = kind {
                    self.install(Kind::Library, &path).await?;
                }
            } else if path.is_dir() {
                match kind {
                    Some(kind @ (Kind::Framework | Kind::Bundle | Kind::Extension)) => {
                        self.install(kind, &path).await?
                    }
                    // Next come its own paths.
                    _ => to_visit.extend(listed_last_first(&path).await?),
                }
            }
        }
        Ok(())
    }

    /// Libraries and frameworks go in Frameworks and are loaded by the app; bundles go in the app's own
    /// folder and extensions in PlugIns, and are only copied.
    async fn install(&self, kind: Kind, source: &Path) -> Result<(), Error> {
        let name = source.file_name().ok_or(Error::TweakInvalidPath)?;
        let folder = match kind {
            Kind::Bundle => self.app.clone(),
            Kind::Extension => self.app.join("PlugIns"),
            _ => self.app.join("Frameworks"),
        };
        if !matches!(kind, Kind::Bundle) {
            tokio::fs::create_dir_all(&folder).await?;
        }
        let copy = folder.join(name);

        match kind {
            Kind::Library => {
                copy_file(source, &copy)?;
                self.load_at_start(&copy, 1).await
            }
            Kind::Framework => {
                copy_dir_recursively(source, &copy).await?;
                let Ok(framework) = Bundle::new(&copy) else {
                    return Ok(());
                };
                // The tweak is at fault here, not the app.
                let program = framework.program().map_err(|e| match e {
                    Error::PackageNotAsDescribed => Error::TweakInvalidPath,
                    other => other,
                })?;
                match program {
                    Some(program) => self.load_at_start(&program, 2).await,
                    None => Ok(()),
                }
            }
            _ => copy_dir_recursively(source, &copy).await,
        }
    }

    /// Points the library at the CydiaSubstrate copy inside the app (where ElleKit stands in for it), then adds
    /// it to the app program's load list as `@rpath/` and the last `parts` parts of its path (two for a
    /// framework: its folder and its program).
    async fn load_at_start(&self, library: &Path, parts: usize) -> Result<(), Error> {
        if let Ok(mut macho) = MachO::new(library) {
            // Left as it was, the app would close as it opens.
            macho.replace_dylib(
                "/Library/Frameworks/CydiaSubstrate.framework/CydiaSubstrate",
                "@rpath/CydiaSubstrate.framework/CydiaSubstrate",
            )?;
        }

        let program = Bundle::new(&self.app)?
            .program()?
            .ok_or(Error::BundleInfoPlistMissing)?;

        let mut tail = Vec::new();
        for part in library.components().rev().take(parts) {
            tail.insert(0, part.as_os_str().to_str().ok_or(Error::TweakInvalidPath)?);
        }
        MachO::new(&program)?.add_dylib(&format!("@rpath/{}", tail.join("/")))?;
        Ok(())
    }
}

/// `folder`'s paths in reverse name order, to be taken from the end.
async fn listed_last_first(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let mut inside = tokio::fs::read_dir(folder).await?;
    while let Some(found) = inside.next_entry().await? {
        paths.push(found.path());
    }
    paths.sort_unstable_by(|a, b| b.file_name().cmp(&a.file_name()));
    Ok(paths)
}

fn file_name(path: &Path) -> Result<&str, Error> {
    path.file_name()
        .and_then(|n| n.to_str())
        .ok_or(Error::TweakInvalidPath)
}

/// Unpacks an archive of any kind the decompress crate knows, by its name, off the async threads. A file named
/// to land outside `into` (an absolute path, or one climbing out with "..") is skipped: tweaks come from anywhere.
/// Each file's size is known only as it's reached, so none is begun that wouldn't fit in what those before it left.
async fn unpack(archive: PathBuf, into: PathBuf) -> Result<(), Error> {
    let left = crate::free_space_at(&into).unwrap_or(u64::MAX);
    let needed = Arc::new(AtomicU64::new(0));
    let asked = needed.clone();
    let unpacked = tokio::task::spawn_blocking(move || {
        let inside = into.clone();
        let everything = ExtractOpts {
            strip: 0,
            detect_content: false,
            filter: Box::new(move |p: &Path| {
                p.starts_with(&inside)
                    && !p.components().any(|c| c == std::path::Component::ParentDir)
            }),
            map: Box::new(|p: &Path| Cow::Borrowed(p)),
            room: Box::new(move |size| {
                let before = asked.fetch_add(size, Ordering::Relaxed);
                before.saturating_add(size) <= left
            }),
        };
        let unpacked = decompress::decompress(&archive, &into, &everything)?;
        crate::make_ours(&into)?; // whatever marks the package gives them
        Ok(unpacked)
    })
    .await;
    use decompress::DecompressError::IO;
    let failed = |e: String| Err(Error::TweakExtractionFailed(e));
    match unpacked {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(IO(e))) if e.kind() == std::io::ErrorKind::StorageFull => {
            Err(Error::NoRoom(needed.load(Ordering::Relaxed)))
        }
        Ok(Err(e)) => failed(e.to_string()),
        Err(e) => failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::room::Room;

    /// An app to put tweaks in, in a work folder of its own.
    fn app() -> (Stage, Bundle) {
        let stage = Stage::new("test").unwrap();
        let app = stage.path().join("A.app");
        std::fs::create_dir(&app).unwrap();
        std::fs::write(app.join("Info.plist"), "<plist><dict/></plist>").unwrap();
        (stage, Bundle::new(&app).unwrap())
    }

    #[tokio::test]
    async fn a_library_that_doesnt_fit_isnt_begun() {
        let (stage, app) = app();
        let library = stage.path().join("T.dylib");
        std::fs::write(&library, b"a library").unwrap();
        let tweak = Tweak::new(&library, &app).await.unwrap();
        let _disk = Room::only(8);
        let put = tweak.apply().await;
        assert!(matches!(put, Err(Error::NoRoom(9))), "{put:?}");
        assert!(!app.bundle_dir().join("Frameworks/T.dylib").exists());
    }

    /// Of a .deb's files, none is begun that the room left by those before it doesn't hold.
    #[tokio::test]
    async fn a_package_that_doesnt_fit_stops_before_the_file_that_wouldnt() {
        let (stage, _) = app();
        let deb = stage.path().join("t.deb");
        std::fs::write(&deb, ELLEKIT).unwrap();
        let into = stage.path().join("outer");
        let _disk = Room::only(1_000);
        let unpacked = unpack(deb.clone(), into.clone()).await;
        assert!(matches!(unpacked, Err(Error::NoRoom(_))), "{unpacked:?}");
        assert!(crate::folder_bytes(&into) <= 1_000);
        let _disk = Room::only(crate::folder_bytes(stage.path()));
        unpack(deb, into.clone()).await.unwrap();
        let data = std::fs::read_dir(&into).unwrap().flatten();
        let data = data
            .map(|e| e.path())
            .find(|p| p.to_string_lossy().contains("data.tar"));
        let _disk = Room::only(1_000);
        let files = stage.path().join("files");
        let unpacked = unpack(data.unwrap(), files.clone()).await;
        assert!(matches!(unpacked, Err(Error::NoRoom(_))), "{unpacked:?}");
        assert!(crate::folder_bytes(&files) <= 1_000);
    }

    #[tokio::test]
    async fn a_framework_whose_program_isnt_its_own_is_refused() {
        let (stage, app) = app();
        let framework = stage.path().join("T.framework");
        std::fs::create_dir(&framework).unwrap();
        std::fs::write(stage.path().join("Beside"), b"").unwrap();
        let named = |name| {
            let info = format!(
                "<plist><dict><key>CFBundleExecutable</key><string>{name}</string></dict></plist>"
            );
            std::fs::write(framework.join("Info.plist"), info).unwrap();
        };
        named("../Beside");
        let put = Tweak::new(&framework, &app).await.unwrap().apply().await;
        assert!(matches!(put, Err(Error::TweakInvalidPath)), "{put:?}");
        // One without its program, or with resources only, is copied, and nothing loads it.
        named("Gone");
        let tweak = Tweak::new(&framework, &app).await.unwrap();
        tweak.apply().await.unwrap();
        std::fs::write(framework.join("Info.plist"), "<plist><dict/></plist>").unwrap();
        let tweak = Tweak::new(&framework, &app).await.unwrap();
        tweak.apply().await.unwrap();
    }

    #[tokio::test]
    async fn a_folder_is_listed_last_name_first() {
        let folder = std::env::temp_dir().join(format!("sidelight-tweak-{}", uuid::Uuid::new_v4()));
        for name in ["b.dylib", "a.framework", "c", "B.bundle"] {
            std::fs::create_dir_all(folder.join(name)).unwrap();
        }
        let listed = listed_last_first(&folder).await.unwrap();
        let names: Vec<_> = listed.iter().map(|path| file_name(path).unwrap()).collect();
        std::fs::remove_dir_all(&folder).unwrap();
        // Taken from the end: B.bundle first (bytes: capitals sort first).
        assert_eq!(names, ["c", "b.dylib", "a.framework", "B.bundle"]);
    }
}
