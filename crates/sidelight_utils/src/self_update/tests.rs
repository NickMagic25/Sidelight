use std::sync::atomic::AtomicBool;

use serde_json::json;

use super::*;
use crate::stage::room::Room;
use crate::test_web::{answer, serve_once};

const SUM: &str = "3d3183effe4a7142f00d4f4a1d0b1a7b2e3c34ab9c0d5e6f7a8b9c0d1e2f5df1";

/// GitHub's answer about a release, as its API gives it (the fields Sidelight reads).
fn release(tag: &str, files: serde_json::Value) -> Vec<u8> {
    json!({
        "tag_name": tag,
        "draft": false,
        "prerelease": false,
        "html_url": format!("https://github.com/second-light/Sidelight/releases/tag/{tag}"),
        "assets": files,
    })
    .to_string()
    .into_bytes()
}

fn file(name: &str, tag: &str) -> serde_json::Value {
    json!({
        "name": name,
        "size": 36_634_939,
        "digest": format!("sha256:{SUM}"),
        "browser_download_url": format!("https://github.com/second-light/Sidelight/releases/download/{tag}/{name}"),
    })
}

fn every_file(tag: &str) -> serde_json::Value {
    json!([
        file("Sidelight-macos-universal.dmg", tag),
        file("Sidelight-windows-x86_64-setup.exe", tag),
        file("Sidelight-windows-x86_64-portable.zip", tag),
        file("Sidelight-linux-x86_64.appimage", tag),
        file("Sidelight-linux-aarch64.appimage", tag),
    ])
}

/// Each kind of copy that updates itself.
const EVERY_KIND: [Kind; 4] = [
    Kind::Mac,
    Kind::WindowsInstalled,
    Kind::WindowsPortable,
    Kind::LinuxAppImage,
];

#[test]
fn versions_are_read_from_sidelights_tags_only() {
    assert_eq!(version("v1.2.3"), Some((1, 2, 3)));
    assert_eq!(version("1.10.0"), Some((1, 10, 0)));
    for not in ["v1.2", "v1.2.3.4", "v1.2.3-beta", "latest", "", "v1..2"] {
        assert_eq!(version(not), None, "{not}");
    }
}

#[test]
fn a_newer_release_offers_this_copys_file_with_its_checksum() {
    let answer = release("v1.1.0", every_file("v1.1.0"));
    for kind in EVERY_KIND {
        let offered = newer(&answer, "1.0.0", kind, &Source::github())
            .unwrap()
            .unwrap();
        assert_eq!(offered.version, "1.1.0");
        assert!(
            offered
                .file
                .url
                .ends_with(&format!("/v1.1.0/{}", kind.file_name()))
        );
        assert_eq!(offered.file.size, 36_634_939);
        assert_eq!(hex::encode(offered.file.sha256.unwrap()), SUM);
    }
}

#[test]
fn a_newer_release_brings_its_notes_summary() {
    let mut answer: serde_json::Value =
        serde_json::from_slice(&release("v1.1.0", every_file("v1.1.0"))).unwrap();
    answer["body"] =
        "Notes.\r\n<!-- update-summary\r\nen:\r\n- Install from your phone\r\n-->".into();
    let offered = newer(
        &answer.to_string().into_bytes(),
        "1.0.0",
        Kind::Mac,
        &Source::github(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(offered.summary.points("de"), ["Install from your phone"]);
    // A release without notes has no summary.
    let plain = newer(
        &release("v1.1.0", every_file("v1.1.0")),
        "1.0.0",
        Kind::Mac,
        &Source::github(),
    );
    assert_eq!(plain.unwrap().unwrap().summary, Summary::default());
}

#[test]
fn the_same_or_an_older_version_or_an_unfinished_release_is_not_offered() {
    let answer = release("v1.1.0", every_file("v1.1.0"));
    for have in ["1.1.0", "1.2.0", "2.0.0"] {
        assert_eq!(
            newer(&answer, have, Kind::Mac, &Source::github()).unwrap(),
            None
        );
    }
    // Versions compare by number, not by their letters.
    let tenth = release("v1.10.0", every_file("v1.10.0"));
    assert!(
        newer(&tenth, "1.9.0", Kind::Mac, &Source::github())
            .unwrap()
            .is_some()
    );
    for unfinished in ["draft", "prerelease"] {
        let mut answer: serde_json::Value =
            serde_json::from_slice(&release("v9.0.0", every_file("v9.0.0"))).unwrap();
        answer[unfinished] = json!(true);
        let answer = answer.to_string().into_bytes();
        assert_eq!(
            newer(&answer, "1.0.0", Kind::Mac, &Source::github()).unwrap(),
            None
        );
    }
}

#[test]
fn a_release_without_this_copys_file_is_not_offered() {
    let answer = release(
        "v1.1.0",
        json!([file("Sidelight-macos-universal.dmg", "v1.1.0")]),
    );
    let none = newer(&answer, "1.0.0", Kind::WindowsPortable, &Source::github());
    assert_eq!(none.unwrap(), None);
}

#[test]
fn a_file_from_elsewhere_or_without_a_checksum_or_of_an_odd_size_is_refused() {
    let changed = |change: &dyn Fn(&mut serde_json::Value)| {
        let mut one = file("Sidelight-macos-universal.dmg", "v1.1.0");
        change(&mut one);
        release("v1.1.0", json!([one]))
    };
    let cases: [&dyn Fn(&mut serde_json::Value); 7] = [
        &|f| f["browser_download_url"] = json!("https://example.com/Sidelight-macos-universal.dmg"),
        &|f| {
            f["browser_download_url"] =
                json!("http://github.com/second-light/Sidelight/releases/download/v1.1.0/x.dmg")
        },
        &|f| {
            f["browser_download_url"] =
                json!("https://github.com/second-light/Sidelight/releases/download/../../x/y.dmg")
        },
        &|f| f["digest"] = json!(null),
        &|f| f["digest"] = json!("md5:0123"),
        &|f| f["size"] = json!(12),
        &|f| f["size"] = json!(900_000_000),
    ];
    for change in cases {
        let answer = changed(change);
        assert!(newer(&answer, "1.0.0", Kind::Mac, &Source::github()).is_err());
    }
    for nonsense in [&b"<html>rate limited</html>"[..], b"{}", b"[]"] {
        assert!(newer(nonsense, "1.0.0", Kind::Mac, &Source::github()).is_err());
    }
}

#[test]
fn only_a_made_up_release_on_this_computer_may_use_plain_http() {
    assert!(Source::local("http://127.0.0.1:8123/").on_this_computer());
    assert_eq!(
        Source::local("http://127.0.0.1:8123/").latest,
        "http://127.0.0.1:8123/latest"
    );
    for elsewhere in [
        "http://example.com",
        "https://127.0.0.1:1",
        "http://127.0.0.10.example.com:1",
    ] {
        assert!(!Source::local(elsewhere).on_this_computer(), "{elsewhere}");
    }
    // A made-up release's files are read from its own address.
    let local = Source::local("http://127.0.0.1:8123");
    let mut answer: serde_json::Value =
        serde_json::from_slice(&release("v9.0.0", every_file("v9.0.0"))).unwrap();
    answer["assets"][0]["browser_download_url"] =
        json!("http://127.0.0.1:8123/download/Sidelight-macos-universal.dmg");
    let answer = answer.to_string().into_bytes();
    assert!(
        newer(&answer, "1.0.0", Kind::Mac, &local)
            .unwrap()
            .is_some()
    );
    assert!(newer(&answer, "1.0.0", Kind::Mac, &Source::github()).is_err());
    assert!(!Source::github().on_this_computer());
    assert!(
        Source::github()
            .latest
            .starts_with("https://api.github.com/")
    );
}

#[test]
fn a_mac_program_counts_only_inside_an_app() {
    let app = mac_app(Path::new(
        "/Applications/Sidelight.app/Contents/MacOS/sidelight",
    ));
    assert_eq!(
        app.as_deref(),
        Some(Path::new("/Applications/Sidelight.app"))
    );
    for not in [
        "/usr/local/bin/sidelight",
        "/x/Sidelight/Contents/MacOS/sidelight",
        "/x/Sidelight.app/MacOS/sidelight",
    ] {
        assert_eq!(mac_app(Path::new(not)), None, "{not}");
    }
}

#[test]
fn an_appimage_counts_only_when_this_program_runs_from_it() {
    let scratch = Scratch::new();
    let base = scratch.0.canonicalize().unwrap();
    let (mount, appimage) = (
        base.join(".mount_Sidelight"),
        base.join("Sidelight.AppImage"),
    );
    fs::create_dir_all(mount.join("usr/bin")).unwrap();
    fs::write(&appimage, "").unwrap();
    let inside = mount.join("usr/bin/sidelight");
    assert_eq!(
        appimage_of(&inside, &mount, &appimage),
        Some(appimage.clone())
    );
    // Started by another AppImage, which handed down its own APPDIR and APPIMAGE.
    let elsewhere = Path::new("/usr/local/bin/sidelight");
    assert_eq!(appimage_of(elsewhere, &mount, &appimage), None);
    assert_eq!(
        appimage_of(&inside, &mount, &base.join("gone.AppImage")),
        None
    );
}

// ---- Downloads, from a web server on this computer.

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let folder =
            std::env::temp_dir().join(format!("sidelight-update-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&folder).unwrap();
        Scratch(folder)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn body(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i * 7 % 253) as u8).collect()
}

fn listed(url: String, contents: &[u8]) -> Download {
    Download {
        url,
        size: contents.len() as u64,
        sha256: Some(checksum(&mut &contents[..]).unwrap()),
        version: String::new(),
    }
}

#[tokio::test]
async fn the_release_is_asked_for_over_the_web_and_read() {
    let base = serve_once(answer(
        "200 OK",
        None,
        &release("v1.1.0", every_file("v1.1.0")),
    ))
    .await;
    let source = Source::local(&base);
    let client = web_client(&source).unwrap();
    // The made-up release's files are at GitHub's addresses, so only the answer is read here.
    let found = latest(&client, &source, "1.0.0", Kind::Mac).await;
    assert!(
        matches!(found, Err(UpdateError::Unreadable(_))),
        "files outside the source: {found:?}"
    );
    let base = serve_once(answer("404 Not Found", Some(0), b"")).await;
    let source = Source::local(&base);
    assert!(matches!(
        latest(&client, &source, "1.0.0", Kind::Mac).await,
        Err(UpdateError::Download(_))
    ));
}

#[tokio::test]
async fn the_download_is_kept_only_if_its_size_and_checksum_are_the_releases() {
    let (scratch, size) = (Scratch::new(), 300_000);
    let contents = body(size);
    let to = scratch.0.join("Sidelight-macos-universal.dmg");
    let client = web_client(&Source::local("http://127.0.0.1:1")).unwrap();

    let url = serve_once(answer("200 OK", Some(size), &contents)).await;
    let mut told = Vec::new();
    download(&client, &listed(url, &contents), &to, |done| {
        told.push(done);
        true
    })
    .await
    .unwrap();
    assert_eq!(fs::read(&to).unwrap(), contents);
    assert_eq!(told.last(), Some(&(size as u64)));
    fs::remove_file(&to).unwrap();

    // One byte changed on the way: refused, and nothing left behind.
    let mut changed = contents.clone();
    changed[1234] ^= 1;
    let url = serve_once(answer("200 OK", Some(size), &changed)).await;
    let refused = download(&client, &listed(url, &contents), &to, |_| true).await;
    assert!(
        matches!(refused, Err(UpdateError::WrongChecksum)),
        "{refused:?}"
    );
    assert!(!to.exists());

    // Cut short, or longer than listed.
    let url = serve_once(answer("200 OK", None, &contents[..size / 2])).await;
    let short = download(&client, &listed(url, &contents), &to, |_| true).await;
    assert!(
        matches!(short, Err(UpdateError::WrongSize { .. })),
        "{short:?}"
    );
    let mut long = contents.clone();
    long.extend_from_slice(b"more");
    let url = serve_once(answer("200 OK", None, &long)).await;
    let long = download(&client, &listed(url, &contents), &to, |_| true).await;
    assert!(
        matches!(long, Err(UpdateError::WrongSize { .. })),
        "{long:?}"
    );
    assert!(!to.exists());
}

/// A source's owner writes the size by hand: the checksum, or the server's own length, says the file is whole.
#[tokio::test]
async fn a_source_s_size_may_be_a_little_out() {
    let (scratch, contents) = (Scratch::new(), body(200_000));
    let to = scratch.0.join("App.ipa");
    let client = web_client(&Source::local("http://127.0.0.1:1")).unwrap();
    let sum = checksum(&mut &contents[..]).ok();
    let got = async |file: Download, length, sent: &[u8]| {
        let url = serve_once(answer("200 OK", length, sent)).await;
        let got = download(&client, &Download { url, ..file }, &to, |_| true).await;
        let whole = fs::read(&to).is_ok_and(|saved| saved == contents);
        let _ = fs::remove_file(&to);
        assert_eq!(got.is_ok(), whole);
        got
    };
    for size in [199_999, 200_001] {
        let listed = |sha256, version: &str| Download {
            url: String::new(),
            size,
            sha256,
            version: version.into(),
        };
        for (sum, length) in [(sum, Some(200_000)), (sum, None), (None, Some(200_000))] {
            got(listed(sum, "1.1 2"), length, &contents).await.unwrap();
        }
        let wrong_size = |got| matches!(got, Err(UpdateError::WrongSize { .. }));
        assert!(
            wrong_size(got(listed(None, "1.1 2"), None, &contents).await),
            "nothing says it's whole"
        );
        let page = &contents[..900];
        assert!(
            wrong_size(got(listed(None, "1.1 2"), Some(900), page).await),
            "a page in its place"
        );
        let cut = got(listed(None, "1.1 2"), Some(200_000), page).await;
        assert!(matches!(cut, Err(UpdateError::Download(_))), "{cut:?}");
        // GitHub measures its files itself.
        assert!(wrong_size(
            got(listed(sum, ""), Some(200_000), &contents).await
        ));
    }
}

/// Not even asked for, so nothing is sent to an address where nobody answers. Without a size, half the room may go.
#[tokio::test]
async fn a_download_that_doesnt_fit_isnt_begun() {
    let (scratch, contents) = (Scratch::new(), body(3_000));
    let to = scratch.0.join("download");
    let client = web_client(&Source::local("http://127.0.0.1:1")).unwrap();
    let _disk = Room::only(2_999);
    let nobody = listed("http://127.0.0.1:1/x".into(), &contents);
    let refused = download(&client, &nobody, &to, |_| true).await;
    assert!(
        matches!(refused, Err(UpdateError::NoRoom(3_000))),
        "{refused:?}"
    );
    for length in [Some(3_000), None] {
        let url = serve_once(answer("200 OK", length, &contents)).await;
        let unsized_file = Download {
            size: 0,
            sha256: None,
            ..listed(url, &contents)
        };
        let refused = download(&client, &unsized_file, &to, |_| true).await;
        assert!(
            matches!(refused, Err(UpdateError::NoRoom(_))),
            "{refused:?}"
        );
    }
    assert!(!to.exists());
}

/// Without a size, only the room here is its limit. This answer ends early, so it's cut off, not refused.
#[tokio::test]
async fn a_download_with_no_size_may_be_any_that_fits() {
    let (scratch, contents) = (Scratch::new(), body(3_000));
    let client = web_client(&Source::local("http://127.0.0.1:1")).unwrap();
    let _disk = Room::only(100_000_000_000);
    let url = serve_once(answer("200 OK", Some(45_000_000_000), &contents)).await;
    let vast = Download {
        size: 0,
        sha256: None,
        ..listed(url, &contents)
    };
    let to = scratch.0.join("download");
    let cut = download(&client, &vast, &to, |_| true).await;
    assert!(matches!(cut, Err(UpdateError::Download(_))), "{cut:?}");
    assert!(!to.exists());
}

#[test]
fn a_portable_copy_that_doesnt_fit_isnt_begun() {
    let scratch = Scratch::new();
    let zip = scratch.0.join("portable.zip");
    let program = (&*format!("{FOLDER}/Sidelight.exe"), &b"new program"[..]);
    fs::write(&zip, zip_of(&[program])).unwrap();
    let (place, new) = portable(&scratch);
    let _disk = Room::only(10);
    let out = scratch.0.join("out");
    let unzipped = unzip_portable(&zip, &out);
    assert!(
        matches!(unzipped, Err(UpdateError::NoRoom(11))),
        "{unzipped:?}"
    );
    assert!(!out.join("Sidelight.exe").exists());
    let before = fs::read_dir(&place).unwrap().count();
    let put = put_portable_in_place(&new, &place);
    assert!(matches!(put, Err(UpdateError::NoRoom(_))), "{put:?}");
    assert_eq!(fs::read_dir(&place).unwrap().count(), before);
    assert_eq!(read(place.join("Sidelight.exe")), "old program");
}

#[cfg(target_os = "linux")]
#[test]
fn an_appimage_that_doesnt_fit_isnt_begun() {
    let scratch = Scratch::new();
    let (appimage, download) = (scratch.0.join("a.appimage"), scratch.0.join("download"));
    fs::write(&appimage, "old copy").unwrap();
    fs::write(&download, "new copy").unwrap();
    let _disk = Room::only(7);
    let put = on_linux::put_in_place(&download, &appimage);
    assert!(matches!(put, Err(UpdateError::NoRoom(8))), "{put:?}");
    assert_eq!(names_in(&scratch.0), ["a.appimage", "download"]);
}

/// The app inside the disk image is measured before any of it is copied beside the old one.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "mounts disk images"]
fn a_mac_app_that_doesnt_fit_isnt_begun() {
    let scratch = Scratch::new();
    let (inside, place) = (scratch.0.join("in"), scratch.0.join("place"));
    let (dmg, app) = (scratch.0.join("x.dmg"), place.join("Sidelight.app"));
    whole_app(&inside.join("Sidelight.app"), "new");
    whole_app(&app, "old");
    let made = std::process::Command::new("hdiutil")
        .args(["create", "-quiet", "-srcfolder"])
        .args([&inside, &dmg])
        .status();
    assert!(made.unwrap().success());
    let _disk = Room::only(10);
    let copied = on_mac::checked_copy(&dmg, &scratch.0, &app, "9.0.0");
    assert!(matches!(copied, Err(UpdateError::NoRoom(_))), "{copied:?}");
    assert_eq!(names(&place), ["Sidelight.app"]);
}

#[tokio::test]
async fn cancel_stops_the_download_and_leaves_no_file() {
    let (scratch, size) = (Scratch::new(), 3_000_000);
    let contents = body(size);
    let to = scratch.0.join("download");
    let url = serve_once(answer("200 OK", Some(size), &contents)).await;
    let client = web_client(&Source::local("http://127.0.0.1:1")).unwrap();
    let stopped = download(&client, &listed(url, &contents), &to, |done| done < 100_000).await;
    assert!(
        matches!(stopped, Err(UpdateError::Cancelled)),
        "{stopped:?}"
    );
    assert!(!to.exists());
}

#[test]
fn a_failed_download_changes_nothing() {
    let scratch = Scratch::new();
    let copy = ThisCopy {
        kind: Kind::Mac,
        place: scratch.0.join("Sidelight.app"),
    };
    fs::create_dir(&copy.place).unwrap();
    let release = Release {
        version: "9.0.0".into(),
        file: Download {
            url: "http://127.0.0.1:1/download/x".into(),
            size: 5_000_000,
            sha256: Some([0; 32]),
            version: String::new(),
        },
        summary: Summary::default(),
    };
    let mut steps = Vec::new();
    let failed = update(
        &Source::local("http://127.0.0.1:1"),
        &release,
        &copy,
        |step| steps.push(step),
        &AtomicBool::new(true),
        || panic!("nothing is changed after a failed download"),
        "",
    );
    assert!(
        matches!(failed, Err(UpdateError::Download(_))),
        "{failed:?}"
    );
    assert_eq!(
        steps,
        [Step::Downloading {
            done: 0,
            total: 5_000_000
        }]
    );
    assert!(copy.place.is_dir());
}

#[test]
fn sidelight_s_own_file_without_a_checksum_is_never_taken() {
    for kind in EVERY_KIND {
        let mut one = file(kind.file_name(), "v1.1.0");
        one["digest"] = json!(null);
        let answer = release("v1.1.0", json!([one]));
        assert!(newer(&answer, "1.0.0", kind, &Source::github()).is_err());
        let offered = newer(
            &release("v1.1.0", every_file("v1.1.0")),
            "1.0.0",
            kind,
            &Source::github(),
        );
        assert!(offered.unwrap().unwrap().file.sha256.is_some());

        let scratch = Scratch::new();
        let copy = ThisCopy {
            kind,
            place: scratch.0.join("Sidelight"),
        };
        let release = Release {
            version: "9.0.0".into(),
            file: Download {
                url: "http://127.0.0.1:1/download/x".into(),
                size: 5_000_000,
                sha256: None,
                version: String::new(),
            },
            summary: Summary::default(),
        };
        let mut steps = Vec::new();
        let refused = update(
            &Source::local("http://127.0.0.1:1"),
            &release,
            &copy,
            |step| steps.push(step),
            &AtomicBool::new(true),
            || panic!("nothing is changed"),
            "",
        );
        assert!(
            matches!(refused, Err(UpdateError::WrongChecksum)),
            "{refused:?}"
        );
        assert!(steps.is_empty(), "nothing is downloaded");
    }
}

// ---- The portable copy, swapped beside itself.

const FOLDER: &str = "Sidelight-windows-x86_64-portable";

fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, contents) in files {
        out.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut out, contents).unwrap();
    }
    out.finish().unwrap().into_inner()
}

#[test]
fn the_portable_zips_files_come_out_and_nothing_outside_its_folder() {
    let scratch = Scratch::new();
    let zip = scratch.0.join("portable.zip");
    let good = zip_of(&[
        (&format!("{FOLDER}/Sidelight.exe"), b"new program"),
        (&format!("{FOLDER}/sidelight-tailnet.exe"), b"new helper"),
        (&format!("{FOLDER}/THIRD_PARTY_LICENSES.txt"), b"licences"),
    ]);
    fs::write(&zip, good).unwrap();
    let out = scratch.0.join("new");
    unzip_portable(&zip, &out).unwrap();
    assert_eq!(fs::read(out.join("Sidelight.exe")).unwrap(), b"new program");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 3);

    let bad: [&[(&str, &[u8])]; 4] = [
        &[("../Sidelight.exe", b"x")],
        &[
            (&*format!("{FOLDER}/../../evil.exe"), b"x"),
            (&*format!("{FOLDER}/Sidelight.exe"), b"x"),
        ],
        &[(&*format!("{FOLDER}/deeper/Sidelight.exe"), b"x")],
        &[(&*format!("{FOLDER}/sidelight-tailnet.exe"), b"no program")],
    ];
    for (i, files) in bad.iter().enumerate() {
        let zip = scratch.0.join(format!("bad{i}.zip"));
        fs::write(&zip, zip_of(files)).unwrap();
        assert!(
            unzip_portable(&zip, &scratch.0.join(format!("out{i}"))).is_err(),
            "case {i}"
        );
    }
}

fn portable(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let (place, new) = (scratch.0.join("Sidelight"), scratch.0.join("new"));
    fs::create_dir_all(&place).unwrap();
    fs::create_dir_all(&new).unwrap();
    fs::write(place.join("Sidelight.exe"), "old program").unwrap();
    fs::write(place.join("sidelight-tailnet.exe"), "old helper").unwrap();
    fs::write(place.join("THIRD_PARTY_LICENSES.txt"), "old licences").unwrap();
    fs::write(new.join("Sidelight.exe"), "new program").unwrap();
    fs::write(new.join("sidelight-tailnet.exe"), "new helper").unwrap();
    fs::write(new.join("THIRD_PARTY_LICENSES.txt"), "new licences").unwrap();
    (place, new)
}

fn read(path: PathBuf) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn the_portable_copy_is_swapped_and_its_old_files_removed_later() {
    let scratch = Scratch::new();
    let (place, new) = portable(&scratch);
    fs::write(place.join("accounts kept here.txt"), "untouched").unwrap();
    // Someone's own files with the same endings, in a folder such as Downloads.
    fs::write(place.join("notes.old"), "theirs").unwrap();
    fs::create_dir_all(place.join("photos.new")).unwrap();
    put_portable_in_place(&new, &place).unwrap();
    assert_eq!(read(place.join("Sidelight.exe")), "new program");
    assert_eq!(read(place.join("sidelight-tailnet.exe")), "new helper");
    assert_eq!(read(place.join("Sidelight.exe.old")), "old program");
    let copy = ThisCopy {
        kind: Kind::WindowsPortable,
        place: place.clone(),
    };
    tidy(&copy);
    let mut left: Vec<_> = fs::read_dir(&place)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    left.sort();
    assert_eq!(
        left,
        [
            "Sidelight.exe",
            "THIRD_PARTY_LICENSES.txt",
            "accounts kept here.txt",
            "notes.old",
            "photos.new",
            "sidelight-tailnet.exe"
        ]
    );
    assert_eq!(read(place.join("accounts kept here.txt")), "untouched");
}

#[test]
fn a_swap_that_fails_partway_puts_every_old_file_back() {
    let scratch = Scratch::new();
    let (place, new) = portable(&scratch);
    // The second file can't be moved aside: a folder already has its old name.
    fs::create_dir_all(
        place
            .join("THIRD_PARTY_LICENSES.txt.old")
            .join("in the way"),
    )
    .unwrap();
    assert!(put_portable_in_place(&new, &place).is_err());
    assert_eq!(read(place.join("Sidelight.exe")), "old program");
    assert_eq!(read(place.join("sidelight-tailnet.exe")), "old helper");
    assert_eq!(read(place.join("THIRD_PARTY_LICENSES.txt")), "old licences");
    let new_left = fs::read_dir(&place)
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().ends_with(".new"));
    assert!(!new_left && !place.join("Sidelight.exe.old").exists());
}

#[test]
fn a_mac_swap_cut_short_is_tidied_beside_the_app() {
    let scratch = Scratch::new();
    for app in [
        "Sidelight.app",
        ".Sidelight-update.app",
        ".Sidelight-old-123.app",
        "Other.app",
    ] {
        fs::create_dir_all(scratch.0.join(app).join("Contents")).unwrap();
    }
    tidy(&ThisCopy {
        kind: Kind::Mac,
        place: scratch.0.join("Sidelight.app"),
    });
    let mut left: Vec<_> = fs::read_dir(&scratch.0)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    left.sort();
    assert_eq!(left, ["Other.app", "Sidelight.app"]);
}

/// Every file in `folder` by name, sorted.
#[cfg(target_os = "linux")]
fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The start of a release's AppImage: an ELF header for `machine` carrying the type 2 mark.
#[cfg(target_os = "linux")]
fn appimage_start(machine: u16) -> Vec<u8> {
    let mut bytes = b"\x7fELF\x02\x01\x01".to_vec();
    bytes.resize(64, 0);
    bytes[8..11].copy_from_slice(b"AI\x02");
    bytes[16] = 3; // a position-independent program
    bytes[18..20].copy_from_slice(&machine.to_le_bytes());
    bytes.extend(b" and the rest of it");
    bytes
}

#[cfg(target_os = "linux")]
#[test]
fn the_check_takes_only_a_type_2_appimage_for_this_processor() {
    let scratch = Scratch::new();
    let machine = match std::env::consts::ARCH {
        "x86_64" => 62,
        "aarch64" => 183,
        other => unreachable!("Sidelight isn't built for {other}"),
    };
    let checked = |name: &str, bytes: &[u8]| {
        let candidate = scratch.0.join(name);
        fs::write(&candidate, bytes).unwrap();
        on_linux::check(&candidate)
    };
    assert!(checked("good", &appimage_start(machine)).is_ok());
    type Spoil = fn(&mut Vec<u8>);
    let spoilt: [(&str, Spoil); 7] = [
        ("cut-short", |bytes| bytes.truncate(40)),
        ("not-elf", |bytes| bytes[1] = b'X'),
        ("32-bit", |bytes| bytes[4] = 1),
        ("big-endian", |bytes| bytes[5] = 2),
        ("no-mark", |bytes| bytes[9] = b'X'),
        ("not-runnable", |bytes| bytes[16] = 1),
        ("other-processor", |bytes| bytes[18] ^= 1),
    ];
    for (name, spoil) in spoilt {
        let mut bytes = appimage_start(machine);
        spoil(&mut bytes);
        assert!(checked(name, &bytes).is_err(), "{name} passed");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_failed_swap_keeps_what_was_there_and_leaves_no_copy() {
    let scratch = Scratch::new();
    let (appimage, download) = (
        scratch.0.join("Sidelight.appimage"),
        scratch.0.join("download"),
    );
    fs::write(&download, "new copy").unwrap();
    // A folder with a file in it can't be renamed over.
    fs::create_dir(&appimage).unwrap();
    fs::write(appimage.join("inside"), "was there").unwrap();
    assert!(on_linux::put_in_place(&download, &appimage).is_err());
    assert_eq!(
        fs::read_to_string(appimage.join("inside")).unwrap(),
        "was there"
    );
    assert_eq!(names_in(&scratch.0), ["Sidelight.appimage", "download"]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_swap_leaves_the_new_appimage_runnable_and_the_rest_alone() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    let (appimage, download) = (
        scratch.0.join("Sidelight.appimage"),
        scratch.0.join("download"),
    );
    fs::write(&appimage, "old copy").unwrap();
    fs::write(&download, "new copy").unwrap();
    fs::write(scratch.0.join("other"), "someone's").unwrap();
    on_linux::put_in_place(&download, &appimage).unwrap();
    assert_eq!(fs::read_to_string(&appimage).unwrap(), "new copy");
    let mode = appimage.metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(
        names_in(&scratch.0),
        ["Sidelight.appimage", "download", "other"]
    );
    assert_eq!(
        fs::read_to_string(scratch.0.join("other")).unwrap(),
        "someone's"
    );
}

/// A small shell program at `at` that runs `command`.
#[cfg(unix)]
fn shell_program(at: &Path, command: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(at, format!("#!/bin/sh\n{command}\n")).unwrap();
    fs::set_permissions(at, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A stand-in for the old copy: a process that runs until it's stopped.
#[cfg(unix)]
fn stand_in() -> std::process::Child {
    let ten_minutes = "600";
    std::process::Command::new("sleep")
        .arg(ten_minutes)
        .spawn()
        .expect("sleep starts")
}

/// Ends the stand-in and collects it, so it's gone from the process list.
#[cfg(unix)]
fn stop(mut stand_in: std::process::Child) {
    stand_in.kill().expect("the stand-in stops");
    stand_in.wait().expect("the stand-in is collected");
}

/// macOS ends whatever is left in a login entry's process group when Sidelight quits, so the waiter has its own.
#[cfg(unix)]
#[test]
fn the_waiter_is_in_a_process_group_of_its_own() {
    let old = stand_in();
    let mut waiter = once_gone(old.id()).arg("true").spawn().unwrap();
    let ps = std::process::Command::new("ps")
        .args(["-o", "pgid=", "-p", &waiter.id().to_string()])
        .output();
    stop(old);
    waiter.wait().unwrap();
    let group = String::from_utf8(ps.unwrap().stdout).unwrap();
    assert_eq!(group.trim(), waiter.id().to_string());
}

#[cfg(unix)]
#[test]
fn the_waiter_starts_the_program_only_once_the_old_process_has_ended() {
    let scratch = Scratch::new();
    let (program, started) = (scratch.0.join("program"), scratch.0.join("started"));
    shell_program(&program, &format!("echo yes > '{}'", started.display()));
    let old = stand_in();
    let mut waiter = once_gone(old.id()).arg(&program).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!started.exists(), "started while the old process ran");
    stop(old);
    waiter.wait().unwrap();
    assert_eq!(fs::read_to_string(&started).unwrap(), "yes\n");
}

/// The AppImage's runtime gives its program a pipe that keeps the old mount, and so the old file, alive while anything
/// holds it: the new copy must start with none of this process's open files.
#[cfg(target_os = "linux")]
#[test]
fn the_waiter_hands_down_none_of_this_process_s_open_files() {
    let scratch = Scratch::new();
    let (program, listing) = (scratch.0.join("program"), scratch.0.join("listing"));
    shell_program(
        &program,
        &format!("ls -l /proc/$$/fd > '{}'", listing.display()),
    );
    // Left open across exec, as the runtime's pipe is.
    let mut ends = [0; 2];
    assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
    let pipe = fs::read_link(format!("/proc/self/fd/{}", ends[0])).unwrap();
    let old = stand_in();
    let mut waiter = once_gone(old.id()).arg(&program).spawn().unwrap();
    for end in ends {
        unsafe { libc::close(end) };
    }
    stop(old);
    waiter.wait().unwrap();
    let listing = fs::read_to_string(&listing).unwrap();
    assert!(listing.contains(" -> "), "nothing listed: {listing}");
    assert!(!listing.contains(&*pipe.to_string_lossy()), "{listing}");
}

/// systemd before 250 ends a login's unit, and the shell in it, as Sidelight quits: the new copy never opened.
#[cfg(target_os = "linux")]
#[test]
fn the_new_copy_opens_in_a_unit_of_its_own() {
    if !crate::tests::systemd_answers() {
        return;
    }
    let scratch = Scratch::new();
    let (program, unit) = (scratch.0.join("program"), scratch.0.join("unit"));
    let write = format!(
        "cat /proc/self/cgroup > {0}.part; mv {0}.part {0}",
        unit.display()
    );
    shell_program(&program, &write);
    let old = stand_in();
    on_linux::open_once_gone(old.id(), &program).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!unit.exists(), "started while the old process ran");
    stop(old);
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if unit.exists() {
            break;
        }
    }
    let unit = fs::read_to_string(&unit).expect("it opened");
    let own = r"/app.slice/app-io.github.second\x2dlight.Sidelight-";
    assert!(unit.contains(own), "{unit}");
}

#[cfg(target_os = "linux")]
#[test]
fn only_the_appimage_s_own_leftovers_are_tidied() {
    for (file, folder) in [("old", "new"), ("new", "old")] {
        let scratch = Scratch::new();
        let appimage = scratch.0.join("Sidelight.appimage");
        let leftover = format!("Sidelight.appimage.{file}");
        for name in [
            "Sidelight.appimage",
            leftover.as_str(),
            "Sidelight.appimage.older",
            "other",
            "other.old",
        ] {
            fs::write(scratch.0.join(name), "a file").unwrap();
        }
        // A folder of a leftover's name isn't one.
        let kept = format!("Sidelight.appimage.{folder}");
        fs::create_dir(scratch.0.join(&kept)).unwrap();
        let copy = ThisCopy {
            kind: Kind::LinuxAppImage,
            place: appimage,
        };
        tidy(&copy);
        let mut left = vec![
            "Sidelight.appimage",
            kept.as_str(),
            "Sidelight.appimage.older",
            "other",
            "other.old",
        ];
        left.sort_unstable();
        assert_eq!(names_in(&scratch.0), left, "{file}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn the_mac_swap_puts_the_new_app_where_the_old_one_was() {
    let scratch = Scratch::new();
    let (app, new) = (
        scratch.0.join("Sidelight.app"),
        scratch.0.join(".Sidelight-update.app"),
    );
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("which"), "old").unwrap();
    fs::create_dir_all(&new).unwrap();
    fs::write(new.join("which"), "new").unwrap();
    on_mac::put_in_place(&new, &app, "").unwrap();
    assert_eq!(read(app.join("which")), "new");
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
}

/// A Mac app that counts as whole (its program runnable), its program saying which copy it is.
#[cfg(target_os = "macos")]
fn whole_app(app: &Path, which: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    let plist = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                 <key>CFBundleExecutable</key><string>Sidelight</string></dict></plist>";
    fs::write(app.join("Contents/Info.plist"), plist).unwrap();
    let program = app.join("Contents/MacOS/Sidelight");
    fs::write(&program, which).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(target_os = "macos")]
fn which(app: &Path) -> String {
    read(app.join("Contents/MacOS/Sidelight"))
}

#[cfg(target_os = "macos")]
fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The app and its update copy beside it, as the Mac's swap finds them.
#[cfg(target_os = "macos")]
fn mac_pair(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let (app, new) = (
        scratch.0.join("Sidelight.app"),
        scratch.0.join(".Sidelight-update.app"),
    );
    whole_app(&app, "old");
    whole_app(&new, "new");
    (app, new)
}

/// Renames that fail on the calls numbered (from 1) in `failing`.
#[cfg(target_os = "macos")]
fn renames_failing(failing: &'static [u32]) -> impl Fn(&Path, &Path) -> std::io::Result<()> {
    let calls = std::cell::Cell::new(0);
    move |from, to| {
        calls.set(calls.get() + 1);
        match failing.contains(&calls.get()) {
            true => Err(std::io::Error::other("made to fail")),
            false => fs::rename(from, to),
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_mac_swap_whose_first_step_fails_leaves_nothing_beside_the_app() {
    let scratch = Scratch::new();
    let (app, new) = mac_pair(&scratch);
    // An earlier copy with this process's name, not empty, so the app can't be renamed to it.
    let stale = format!(".Sidelight-old-{}.app", std::process::id());
    whole_app(&scratch.0.join(stale), "stale");
    assert!(on_mac::put_in_place(&new, &app, "").is_err());
    assert_eq!(names(&scratch.0), ["Sidelight.app"]);
    assert_eq!(which(&app), "old");
}

#[cfg(target_os = "macos")]
#[test]
fn a_mac_swap_whose_second_step_fails_puts_the_app_back_and_leaves_nothing() {
    let scratch = Scratch::new();
    let (app, new) = mac_pair(&scratch);
    assert!(on_mac::put_in_place_by(&new, &app, "", renames_failing(&[2])).is_err());
    assert_eq!(names(&scratch.0), ["Sidelight.app"]);
    assert_eq!(which(&app), "old");
}

#[cfg(target_os = "macos")]
#[test]
fn a_mac_swap_that_cant_put_the_app_back_keeps_its_hidden_copy() {
    let scratch = Scratch::new();
    let (app, new) = mac_pair(&scratch);
    assert!(on_mac::put_in_place_by(&new, &app, "", renames_failing(&[2, 3])).is_err());
    let old = scratch
        .0
        .join(format!(".Sidelight-old-{}.app", std::process::id()));
    assert_eq!(which(&old), "old", "the working copy");
    assert!(new.exists() && !app.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn quitting_removes_an_update_copy_left_waiting_for_an_install() {
    let _one = QUIT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let scratch = Scratch::new();
    let (app, _) = mac_pair(&scratch);
    let copy = ThisCopy {
        kind: Kind::Mac,
        place: app.clone(),
    };
    drop(quitting(Some(&copy)));
    assert_eq!(names(&scratch.0), ["Sidelight.app"]);
    assert_eq!(which(&app), "old");
}

#[cfg(target_os = "macos")]
#[test]
fn no_mac_swap_starts_once_quitting() {
    let scratch = Scratch::new();
    let app = scratch.0.join("Sidelight.app");
    whole_app(&app, "old");
    let copy = ThisCopy {
        kind: Kind::Mac,
        place: app.clone(),
    };
    let held = quitting(Some(&copy));
    let new = scratch.0.join(".Sidelight-update.app");
    whole_app(&new, "new");
    let swap = {
        let app = app.clone();
        std::thread::spawn(move || on_mac::put_in_place(&new, &app, ""))
    };
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!swap.is_finished());
    assert_eq!(which(&app), "old");
    drop(held);
    swap.join().unwrap().unwrap();
    assert_eq!(which(&app), "new");
}

/// The administrator's swap run as this user, made by `made_by`; each `(tool, path)` in `fail` makes that tool
/// (`rm` or `mv`) fail on the path once it exists, and `chown` (root's alone) does nothing.
#[cfg(target_os = "macos")]
fn admin_swap(app: &Path, new: &Path, made_by: &str, fail: &[(&str, &Path)]) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let tools = Scratch::new();
    for tool in ["rm", "mv", "chown"] {
        let mut shim = String::from("#!/bin/sh\nfor a; do case \"$a\" in");
        for (_, path) in fail.iter().filter(|(t, _)| *t == tool) {
            shim += &format!(" '{}') [ -e \"$a\" ] && exit 1;;", path.display());
        }
        shim += " esac; done\n";
        if tool != "chown" {
            shim += "exec \"/bin/${0##*/}\" \"$@\"\n";
        }
        fs::write(tools.0.join(tool), shim).unwrap();
        fs::set_permissions(tools.0.join(tool), fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::process::Command::new("/bin/sh")
        .args(["-c", on_mac::AS_ADMIN, "sh"])
        .args([app, &app.with_file_name(".Sidelight-old-1.app"), new])
        .arg(made_by)
        .env("PATH", format!("{}:/usr/bin:/bin", tools.0.display()))
        .status()
        .unwrap()
        .success()
}

#[cfg(target_os = "macos")]
const OURS: &str = "=identifier \"x.test\"";

/// The old app in a folder, and a new one, signed, in a work folder of its own, as the administrator's swap finds them.
#[cfg(target_os = "macos")]
fn admin_pair(folder: &Scratch, work: &Scratch) -> (PathBuf, PathBuf) {
    let (app, new) = (folder.0.join("Sidelight.app"), work.0.join("Sidelight.app"));
    whole_app(&app, "old");
    whole_app(&new, "new");
    let signed = std::process::Command::new("/usr/bin/codesign")
        .args(["-s", "-", "-i", "x.test"])
        .arg(&new)
        .status()
        .unwrap();
    assert!(signed.success());
    (app, new)
}

#[cfg(target_os = "macos")]
#[test]
fn the_admin_swap_puts_the_new_app_in_place() {
    let (folder, work) = (Scratch::new(), Scratch::new());
    let (app, new) = admin_pair(&folder, &work);
    assert!(admin_swap(&app, &new, OURS, &[]));
    assert_eq!(names(&folder.0), ["Sidelight.app"]);
    assert_eq!(which(&app), "new");
}

#[cfg(target_os = "macos")]
#[test]
fn the_admin_swap_is_done_once_the_new_app_is_in_place() {
    let (folder, work) = (Scratch::new(), Scratch::new());
    let (app, new) = admin_pair(&folder, &work);
    let old = folder.0.join(".Sidelight-old-1.app");
    assert!(
        admin_swap(&app, &new, OURS, &[("rm", &old)]),
        "the old copy stays"
    );
    assert_eq!(which(&app), "new");
}

#[cfg(target_os = "macos")]
#[test]
fn the_admin_swap_never_puts_in_a_copy_that_isnt_whole() {
    let (folder, work) = (Scratch::new(), Scratch::new());
    let (app, new) = admin_pair(&folder, &work);
    // Changed since it was signed, as a copy cut short would be.
    fs::write(new.join("Contents/extra"), "x").unwrap();
    assert!(!admin_swap(&app, &new, OURS, &[]));
    assert_eq!(names(&folder.0), ["Sidelight.app"]);
    assert_eq!(which(&app), "old");
}

#[cfg(target_os = "macos")]
#[test]
fn the_admin_swap_never_puts_the_app_inside_a_stale_old_copy() {
    let (folder, work) = (Scratch::new(), Scratch::new());
    let (app, new) = admin_pair(&folder, &work);
    let stale = folder.0.join(".Sidelight-old-1.app");
    whole_app(&stale, "stale");
    assert!(
        !admin_swap(&app, &new, OURS, &[("rm", &stale)]),
        "the stale copy won't go"
    );
    assert_eq!(which(&app), "old");
    assert_eq!(names(&stale), ["Contents"]);
}

#[cfg(target_os = "macos")]
#[test]
fn the_admin_swap_refuses_an_app_made_by_anyone_else() {
    let (folder, work) = (Scratch::new(), Scratch::new());
    let (app, new) = admin_pair(&folder, &work);
    assert!(!admin_swap(&app, &new, "=identifier \"other\"", &[]));
    assert_eq!(names(&folder.0), ["Sidelight.app"]);
    assert_eq!(which(&app), "old");
}

#[cfg(target_os = "macos")]
#[test]
fn an_admin_swap_whose_renames_fail_puts_the_app_back_and_leaves_nothing() {
    let (folder, work) = (Scratch::new(), Scratch::new());
    let (app, new) = admin_pair(&folder, &work);
    let copy = folder.0.join(".Sidelight-update.app");
    for fail in [&app, &copy] {
        assert!(!admin_swap(&app, &new, OURS, &[("mv", fail)]));
        assert_eq!(names(&folder.0), ["Sidelight.app"]);
        assert_eq!(which(&app), "old");
    }
    // Nor can the app go back: both copies stay, the old one whole.
    let old = folder.0.join(".Sidelight-old-1.app");
    assert!(!admin_swap(
        &app,
        &new,
        OURS,
        &[("mv", &copy), ("mv", &old)]
    ));
    assert_eq!(which(&old), "old");
    assert!(copy.exists() && !app.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn the_password_box_gets_each_argument_as_it_is() {
    let [first, ask, last] = on_mac::ASK_AS_ADMIN;
    let (ask, asked) = ask.split_once(" with administrator privileges").unwrap();
    assert_eq!(asked, " with prompt (item 6 of argv)");
    let odd = [
        "/A b/it's \"x\".app",
        "$HOME `id`",
        "c",
        "=identifier \"d\"",
    ];
    let said = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", first, "-e", ask, "-e", last, "printf '%s|' \"$@\""])
        .args(odd)
        .arg("box words")
        .output()
        .unwrap();
    let said = String::from_utf8(said.stdout).unwrap();
    assert_eq!(said.trim_end(), odd.join("|") + "|");
}

/// The tests that read what Quit tidies, one at a time: one of them sets the flag Quit reads.
#[cfg(target_os = "macos")]
static QUIT_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(target_os = "macos")]
#[test]
fn quitting_during_the_admin_swap_tidies_nothing() {
    let _one = QUIT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let scratch = Scratch::new();
    let (app, _) = mac_pair(&scratch);
    let copy = ThisCopy {
        kind: Kind::Mac,
        place: app,
    };
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            on_mac::ADMIN_SWAP.store(false, Ordering::SeqCst);
        }
    }
    let _clear = Clear;
    on_mac::ADMIN_SWAP.store(true, Ordering::SeqCst);
    drop(quitting(Some(&copy)));
    assert_eq!(
        names(&scratch.0),
        [".Sidelight-update.app", "Sidelight.app"]
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_copy_run_from_a_hidden_name_is_never_tidied_away() {
    let scratch = Scratch::new();
    let running = scratch.0.join(".Sidelight-old-1.app");
    whole_app(&running, "old");
    whole_app(&scratch.0.join(".Sidelight-update.app"), "new");
    tidy(&ThisCopy {
        kind: Kind::Mac,
        place: running,
    });
    assert_eq!(names(&scratch.0), [".Sidelight-old-1.app"]);
}

#[cfg(target_os = "macos")]
#[test]
fn a_mac_app_run_from_where_macos_keeps_it_apart_is_asked_to_move_first() {
    let scratch = Scratch::new();
    let translocated = Path::new("/private/var/folders/x/AppTranslocation/ABC/d/Sidelight.app");
    let refused = on_mac::checked_copy(&scratch.0.join("x.dmg"), &scratch.0, translocated, "9.0.0");
    assert!(
        matches!(refused, Err(UpdateError::MoveFirst)),
        "{refused:?}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_new_app_whose_program_cant_be_run_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    let app = scratch.0.join("Sidelight.app");
    fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    assert!(!on_mac::runnable(&app), "no Info.plist");
    let plist = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                 <key>CFBundleExecutable</key><string>Sidelight</string></dict></plist>";
    fs::write(app.join("Contents/Info.plist"), plist).unwrap();
    assert!(!on_mac::runnable(&app), "no program");
    let program = app.join("Contents/MacOS/Sidelight");
    fs::write(&program, "x").unwrap();
    // As in Sidelight 1.0.0's download.
    fs::set_permissions(&program, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!on_mac::runnable(&app));
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(on_mac::runnable(&app));
}

/// A source's file with no checksum, and one with no size either, are taken as they come; each has its own key.
#[tokio::test]
async fn a_file_without_a_checksum_or_size_is_taken_and_named_by_its_address() {
    let (scratch, size) = (Scratch::new(), 200_000);
    let contents = body(size);
    let to = scratch.0.join("App.ipa");
    let client = web_client(&Source::local("http://127.0.0.1:1")).unwrap();
    for listed_size in [size as u64, 0] {
        let url = serve_once(answer("200 OK", None, &contents)).await;
        let file = Download {
            url,
            size: listed_size,
            sha256: None,
            version: String::new(),
        };
        download(&client, &file, &to, |_| true).await.unwrap();
        assert_eq!(fs::read(&to).unwrap(), contents);
        fs::remove_file(&to).unwrap();
    }
    let at = |url: &str, size| Download {
        url: url.into(),
        size,
        sha256: None,
        version: String::new(),
    };
    let key = at("https://x.io/a.ipa", 5).key();
    assert_ne!(key, at("https://x.io/b.ipa", 5).key());
    assert_ne!(key, at("https://x.io/a.ipa", 6).key());
    let next = Download {
        version: "1.1 2".into(),
        ..at("https://x.io/a.ipa", 5)
    };
    assert_ne!(key, next.key(), "one address serving a new version");
    let sum = [7; 32];
    assert_eq!(
        Download {
            sha256: Some(sum),
            ..at("https://x.io/a.ipa", 5)
        }
        .key(),
        sum
    );
}
