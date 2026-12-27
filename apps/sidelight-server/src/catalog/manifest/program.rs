//! The app's program must be a real file of its own, directly in the app's folder: the signing helper opens and
//! rewrites the file `CFBundleExecutable` names. The helper checks it again, with every part inside, once unpacked.
use super::Rejected;
use anyhow::{Result, ensure};
use std::io::{Read, Seek};
use zip::ZipArchive;

#[path = "../../../../../crates/sidelight_utils/src/program_name.rs"]
mod program_name;
use program_name::{MAX_PROGRAM, valid_program_name};

/// `root`: the app's folder in the archive, with its last slash. Nothing is unpacked.
pub(super) fn check<R: Read + Seek>(zip: &mut ZipArchive<R>, root: &str, name: &str) -> Result<()> {
    ensure!(valid_program_name(name), Rejected::Invalid);
    let path = format!("{root}{name}");
    // Use exactly the same spelling the Linux helper opens after extraction.
    let idx = zip.index_for_name(&path).ok_or(Rejected::Invalid)?;
    let file = zip.by_index_raw(idx)?;
    let regular = file
        .unix_mode()
        .is_none_or(|mode| matches!(mode & 0o170000, 0 | 0o100000));
    ensure!(
        file.is_file()
            && !file.is_symlink()
            && regular
            && !file.encrypted()
            && file.size() <= MAX_PROGRAM,
        Rejected::Invalid
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    const INFO: &str = "Payload/A.app/Info.plist";

    /// Describes an app naming this program, with these files beside its Info.plist and a link named `Link`.
    fn admitted(program: Option<&str>, files: &[&str]) -> bool {
        let mut info = serde_json::json!({
            "CFBundleIdentifier": "org.example.test",
            "CFBundleShortVersionString": "1",
        });
        if let Some(program) = program {
            info["CFBundleExecutable"] = program.into();
        }
        let mut xml = Vec::new();
        plist::to_writer_xml(&mut xml, &info).unwrap();
        let options = SimpleFileOptions::default();
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(INFO, options).unwrap();
        zip.write_all(&xml).unwrap();
        for file in files {
            zip.start_file(*file, options).unwrap();
        }
        zip.add_symlink("Payload/A.app/Link", "Info.plist", options)
            .unwrap();
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&zip.finish().unwrap().into_inner()).unwrap();
        super::super::inspect(file.path()).is_ok()
    }

    #[test]
    fn a_program_is_a_real_file_of_the_app() {
        let there = ["Payload/A.app/App", "Payload/A.app/Folder/App"];
        assert!(admitted(Some("App"), &there));
        assert!(admitted(None, &there), "none is named");
        for name in [
            "",
            ".",
            "..",
            "../A.app/App",
            "/App",
            "Folder/App",
            "Folder\\App",
            "Folder",
            "Link",
            "Gone",
        ] {
            assert!(!admitted(Some(name), &there), "{name:?}");
        }
        assert!(admitted(Some("Café"), &["Payload/A.app/Café"]));
        assert!(!admitted(Some("Café"), &["Payload/A.app/Cafe\u{301}"]));
        assert!(!admitted(Some("Café"), &[]));
        assert!(!admitted(Some("Café"), &["Payload/A.app/Café/App"]));
    }
}
