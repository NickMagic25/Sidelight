//! Setting up Apple's device service on a Windows PC without iTunes (docs/windows-device-service.md): Apple Mobile
//! Device Support, found in Apple's own software catalogue and downloaded from Apple only when the user chooses Set up,
//! checked to be signed by Apple, then installed after Windows asks the user to allow it.

use std::path::Path;
use std::time::SystemTime;

use reqwest::Url;

/// Apple's catalogue of its Windows software (what Apple Software Update reads).
pub const CATALOGUE_URL: &str =
    "https://swscan.apple.com/content/catalogs/others/index-windows-1.sucatalog";

/// Only the 64-bit installer, only from Apple's download host, only of a believable size.
const FILE_NAME: &str = "AppleMobileDeviceSupport64.msi";
const HOST: &str = "swcdn.apple.com";
const SIZES: std::ops::RangeInclusive<u64> = 1_000_000..=200_000_000;

/// The installer to download: its address (always https) and its size in bytes, as Apple's catalogue lists them.
#[derive(Debug, Clone, PartialEq)]
pub struct Installer {
    pub url: String,
    pub size: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("Apple's catalogue couldn't be read")]
    CatalogueUnreadable,
    #[error("Apple's catalogue doesn't list the device service")]
    NotListed,
    #[error("the download failed: {0}")]
    Download(String),
    #[error("the download was {got} bytes, not {expected}")]
    WrongSize { expected: u64, got: u64 },
    #[error("the download couldn't be saved: {0}")]
    Saving(String),
    #[error("the installer isn't signed by Apple")]
    NotApple,
    #[error("Windows wasn't allowed to make the change")]
    NotAllowed,
    #[error("another installation is in progress")]
    InstallInProgress,
    #[error("the installer stopped with code {0}")]
    InstallFailed(u32),
}

/// How Set up is going, for the main page's line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Downloading {
        done: u64,
        total: u64,
    },
    /// Windows is asking the user to allow the change.
    Allow,
    Installing,
}

#[cfg(windows)]
pub(crate) mod on_windows;
#[cfg(windows)]
pub use on_windows::{installed, supported};

/// Whether Apple's package runs on a PC whose processor Windows calls `native` (`PROCESSOR_ARCHITECTURE`, the PC's
/// own, not an emulated one): its USB driver is x64 only.
pub fn package_runs_on(native: &str) -> bool {
    native.eq_ignore_ascii_case("AMD64")
}

/// Everything Set up does: finds the installer in Apple's catalogue, downloads it into a folder of its own, checks
/// Apple signed it, and installs it once Windows has asked the user. Blocks until done: run it on a thread of its own.
#[cfg(windows)]
pub fn set_up(mut step: impl FnMut(Step)) -> Result<(), SetupError> {
    // A work folder: removed when Set up ends, or by the sweep at the next start if Sidelight is quit meanwhile.
    let folder = crate::stage::Stage::new("device_service")
        .map_err(|error| SetupError::Saving(error.to_string()))?;
    let (msi, log) = (
        folder.path().join(FILE_NAME),
        folder.path().join("install.log"),
    );
    let result = fetch(&msi, &mut step).and_then(|()| {
        let held = on_windows::hold(&msi).map_err(|error| SetupError::Saving(error.to_string()))?;
        on_windows::signed_by_apple(&held, &msi)?;
        step(Step::Allow);
        on_windows::install(&msi, &log, || step(Step::Installing))
    });
    // Windows Installer's own log is kept only when installing went wrong, in one place written over each time.
    if result.is_err() && log.exists() {
        let kept = std::env::temp_dir().join("Sidelight device service install.log");
        match std::fs::copy(&log, &kept) {
            Ok(_) => log::warn!(
                "Windows Installer's log of setting up Apple's device service: {}",
                kept.display()
            ),
            Err(error) => log::warn!("Windows Installer's log couldn't be kept: {error}"),
        }
    }
    result
}

#[cfg(windows)]
fn fetch(to: &Path, step: &mut impl FnMut(Step)) -> Result<(), SetupError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| SetupError::Download(error.to_string()))?;
    runtime.block_on(async {
        let client = web_client().map_err(failed)?;
        let installer = find_installer(&client, CATALOGUE_URL).await?;
        step(Step::Downloading {
            done: 0,
            total: installer.size,
        });
        download(&client, &installer, to, by_megabyte(installer.size, step)).await
    })
}

/// Turns the download's progress into a step each time another whole megabyte is in, and at the end.
pub(crate) fn by_megabyte(total: u64, mut step: impl FnMut(Step)) -> impl FnMut(u64) {
    let mut megabytes = 0;
    move |done| {
        if done / 1_000_000 != megabytes || done == total {
            megabytes = done / 1_000_000;
            step(Step::Downloading { done, total });
        }
    }
}

/// The newest 64-bit Apple Mobile Device Support in Apple's catalogue.
pub fn newest_installer(catalogue: &[u8]) -> Result<Installer, SetupError> {
    let root = plist::Value::from_reader(std::io::Cursor::new(catalogue))
        .map_err(|_| SetupError::CatalogueUnreadable)?;
    let products = root
        .as_dictionary()
        .and_then(|root| root.get("Products"))
        .and_then(|products| products.as_dictionary())
        .ok_or(SetupError::CatalogueUnreadable)?;
    let mut newest: Option<(SystemTime, Installer)> = None;
    for product in products
        .values()
        .filter_map(|product| product.as_dictionary())
    {
        let Some(posted) = product
            .get("PostDate")
            .and_then(|date| date.as_date())
            .map(SystemTime::from)
        else {
            continue;
        };
        let packages = product
            .get("Packages")
            .and_then(|packages| packages.as_array())
            .into_iter()
            .flatten();
        for package in packages.filter_map(|package| package.as_dictionary()) {
            let size = package
                .get("Size")
                .and_then(|size| size.as_unsigned_integer());
            let url = package
                .get("URL")
                .and_then(|url| url.as_string())
                .and_then(from_apple);
            if let (Some(size), Some(url)) = (size, url)
                && SIZES.contains(&size)
                && newest.as_ref().is_none_or(|(date, _)| posted > *date)
            {
                newest = Some((posted, Installer { url, size }));
            }
        }
    }
    newest
        .map(|(_, installer)| installer)
        .ok_or(SetupError::NotListed)
}

/// The web client for setting up: https only, even after a redirect, and a download that stalls gives up.
pub fn web_client() -> reqwest::Result<reqwest::Client> {
    use std::time::Duration;
    reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
}

/// Reads Apple's catalogue at `catalogue` (the app gives `CATALOGUE_URL`) and picks the installer from it.
pub async fn find_installer(
    client: &reqwest::Client,
    catalogue: &str,
) -> Result<Installer, SetupError> {
    let mut response = client
        .get(catalogue)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(failed)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if bytes.len() + chunk.len() > LARGEST_CATALOGUE {
            return Err(SetupError::CatalogueUnreadable);
        }
        bytes.extend_from_slice(&chunk);
    }
    newest_installer(&bytes)
}

/// The catalogue is about 270 KB; far more is not Apple's catalogue.
const LARGEST_CATALOGUE: usize = 16_000_000;

fn failed(error: reqwest::Error) -> SetupError {
    SetupError::Download(error.without_url().to_string())
}

/// Downloads the installer to `to`, telling `progress` the bytes so far. A download that isn't exactly the size the
/// catalogue lists is refused, and a failed download leaves no file behind.
pub async fn download(
    client: &reqwest::Client,
    installer: &Installer,
    to: &Path,
    mut progress: impl FnMut(u64),
) -> Result<(), SetupError> {
    // The file is closed when `download_to` returns, so Windows lets it be removed.
    let result = download_to(client, installer, to, &mut progress).await;
    if result.is_err() {
        let _ = std::fs::remove_file(to);
    }
    result
}

async fn download_to(
    client: &reqwest::Client,
    installer: &Installer,
    to: &Path,
    progress: &mut impl FnMut(u64),
) -> Result<(), SetupError> {
    let expected = installer.size;
    if let Some(folder) = to.parent() {
        crate::ensure_room(&[(folder, expected)]).map_err(|e| SetupError::Saving(e.to_string()))?;
    }
    let mut response = client
        .get(&installer.url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(failed)?;
    if let Some(got) = response.content_length()
        && got != expected
    {
        return Err(SetupError::WrongSize { expected, got });
    }
    let saving = |error: std::io::Error| SetupError::Saving(error.to_string());
    let mut file = std::fs::File::create_new(to).map_err(saving)?;
    let mut done = 0;
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        done += chunk.len() as u64;
        if done > expected {
            return Err(SetupError::WrongSize {
                expected,
                got: done,
            });
        }
        std::io::Write::write_all(&mut file, &chunk).map_err(saving)?;
        progress(done);
    }
    if done != expected {
        return Err(SetupError::WrongSize {
            expected,
            got: done,
        });
    }
    Ok(())
}

/// The installer's address, made https, if it is the right file on Apple's download host.
fn from_apple(address: &str) -> Option<String> {
    let mut url = Url::parse(address).ok()?;
    let right_place = matches!(url.scheme(), "http" | "https")
        && url.host_str() == Some(HOST)
        && url.port().is_none()
        && url.username().is_empty()
        && url.path_segments()?.next_back() == Some(FILE_NAME);
    (right_place && url.set_scheme("https").is_ok()).then(|| url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEWEST: &str = "https://swcdn.apple.com/content/downloads/20/49/047-76422/qcw2a7028lr8yp4rdkrfyzkvlhi9q1gg2g/AppleMobileDeviceSupport64.msi";

    /// A catalogue of products, each (name, date posted, address, size).
    fn catalogue(products: &[(&str, &str, &str, u64)]) -> Vec<u8> {
        let mut list = plist::Dictionary::new();
        for (name, posted, url, size) in products {
            let mut package = plist::Dictionary::new();
            package.insert("URL".into(), plist::Value::String(url.to_string()));
            package.insert("Size".into(), plist::Value::Integer((*size).into()));
            let mut product = plist::Dictionary::new();
            product.insert(
                "PostDate".into(),
                plist::Value::Date(plist::Date::from_xml_format(posted).unwrap()),
            );
            product.insert(
                "Packages".into(),
                plist::Value::Array(vec![plist::Value::Dictionary(package)]),
            );
            list.insert(name.to_string(), plist::Value::Dictionary(product));
        }
        let mut root = plist::Dictionary::new();
        root.insert("Products".into(), plist::Value::Dictionary(list));
        let mut out = Vec::new();
        plist::to_writer_xml(&mut out, &plist::Value::Dictionary(root)).unwrap();
        out
    }

    const OLDER: (&str, &str, &str, u64) = (
        "old",
        "2021-04-26T18:03:09Z",
        "http://swcdn.apple.com/content/downloads/52/06/071-03198/x/AppleMobileDeviceSupport64.msi",
        39_915_520,
    );
    const OLDER_HTTPS: &str = "https://swcdn.apple.com/content/downloads/52/06/071-03198/x/AppleMobileDeviceSupport64.msi";

    #[test]
    fn the_newest_64_bit_installer_is_chosen_from_apples_catalogue_over_https() {
        // The real catalogue (trimmed) also lists a 32-bit installer posted a second later, and older 64-bit ones.
        let got = newest_installer(include_bytes!("testdata/windows-catalogue.plist")).unwrap();
        assert_eq!(
            got,
            Installer {
                url: NEWEST.into(),
                size: 40_308_736
            }
        );
    }

    #[test]
    fn an_installer_anywhere_but_apples_download_host_is_ignored() {
        let newer = "2026-03-04T18:01:11Z";
        let got = newest_installer(&catalogue(&[
            (
                "a",
                newer,
                "http://swcdn.apple.com.example.net/AppleMobileDeviceSupport64.msi",
                40_000_000,
            ),
            (
                "b",
                newer,
                "http://example.net/swcdn.apple.com/AppleMobileDeviceSupport64.msi",
                40_000_000,
            ),
            (
                "c",
                newer,
                "http://swcdn.apple.com@example.net/AppleMobileDeviceSupport64.msi",
                40_000_000,
            ),
            (
                "d",
                newer,
                "http://swcdn.apple.com:8080/AppleMobileDeviceSupport64.msi",
                40_000_000,
            ),
            (
                "e",
                newer,
                "ftp://swcdn.apple.com/AppleMobileDeviceSupport64.msi",
                40_000_000,
            ),
            (
                "f",
                newer,
                "http://swcdn.apple.com/AppleMobileDeviceSupport64.msi.exe",
                40_000_000,
            ),
            OLDER,
        ]))
        .unwrap();
        assert_eq!(
            got,
            Installer {
                url: OLDER_HTTPS.into(),
                size: OLDER.3
            }
        );
    }

    #[test]
    fn an_installer_of_an_unlikely_size_is_ignored() {
        let newer = "2026-03-04T18:01:11Z";
        let url = "http://swcdn.apple.com/new/AppleMobileDeviceSupport64.msi";
        let got = newest_installer(&catalogue(&[
            ("tiny", newer, url, 500),
            ("huge", newer, url, 300_000_000),
            OLDER,
        ]))
        .unwrap();
        assert_eq!(got.url, OLDER_HTTPS);
    }

    #[test]
    fn a_catalogue_without_the_installer_says_so() {
        let bonjour = (
            "b",
            "2026-03-04T18:01:11Z",
            "http://swcdn.apple.com/x/Bonjour64.msi",
            2_732_032,
        );
        assert!(matches!(
            newest_installer(&catalogue(&[bonjour])),
            Err(SetupError::NotListed)
        ));
    }

    #[test]
    fn something_that_isnt_a_catalogue_says_so() {
        for bytes in [
            &b"<html>Service unavailable</html>"[..],
            b"",
            &catalogue(&[])[..20],
        ] {
            assert!(
                matches!(
                    newest_installer(bytes),
                    Err(SetupError::CatalogueUnreadable)
                ),
                "{bytes:?}"
            );
        }
        let mut no_products = Vec::new();
        plist::to_writer_xml(
            &mut no_products,
            &plist::Value::Dictionary(plist::Dictionary::new()),
        )
        .unwrap();
        assert!(matches!(
            newest_installer(&no_products),
            Err(SetupError::CatalogueUnreadable)
        ));
    }

    #[test]
    fn apples_package_is_offered_only_to_64_bit_intel_and_amd_pcs() {
        // Its USB driver is x64: Windows on ARM can't load it, and Apple's catalogue has no ARM package.
        assert!(package_runs_on("AMD64"));
        assert!(!package_runs_on("ARM64"));
        assert!(!package_runs_on("x86"));
    }

    #[test]
    fn progress_is_told_a_megabyte_at_a_time_and_at_the_end() {
        let total = 40_308_736;
        let mut told = Vec::new();
        let mut progress = by_megabyte(total, |step| told.push(step));
        for done in (16_384..total).step_by(16_384).chain([total]) {
            progress(done);
        }
        drop(progress);
        let done: Vec<u64> = told
            .iter()
            .map(|step| match step {
                Step::Downloading {
                    done,
                    total: 40_308_736,
                } => *done,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(done.len(), 41, "{done:?}");
        assert_eq!(done.last(), Some(&total));
        assert!(
            done.windows(2)
                .all(|pair| pair[1] / 1_000_000 > pair[0] / 1_000_000 || pair[1] == total)
        );
    }

    // ---- Downloads, from a mock web server that answers one request with the given bytes and hangs up.

    use crate::test_web::answer;

    async fn serve_once(response: Vec<u8>) -> String {
        let at = crate::test_web::serve_once(response).await;
        format!("{at}/AppleMobileDeviceSupport64.msi")
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    /// A file to download to, in a folder of its own that the test bins.
    struct Scratch(std::path::PathBuf);
    impl Scratch {
        fn new() -> Self {
            let folder =
                std::env::temp_dir().join(format!("sidelight-setup-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&folder).unwrap();
            Scratch(folder)
        }
        fn file(&self) -> std::path::PathBuf {
            self.0.join(FILE_NAME)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn body(size: usize) -> Vec<u8> {
        (0..size).map(|i| (i % 251) as u8).collect()
    }

    #[tokio::test]
    async fn the_installer_is_downloaded_and_its_progress_told() {
        let scratch = Scratch::new();
        let size = 300_000;
        let url = serve_once(answer("200 OK", Some(size), &body(size))).await;
        let mut told = Vec::new();
        download(
            &client(),
            &Installer {
                url,
                size: size as u64,
            },
            &scratch.file(),
            |done| told.push(done),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(scratch.file()).unwrap(), body(size));
        assert_eq!(told.last(), Some(&(size as u64)));
        assert!(told.windows(2).all(|pair| pair[0] < pair[1]), "{told:?}");
    }

    #[tokio::test]
    async fn a_download_of_the_wrong_size_is_refused_and_leaves_no_file() {
        let listed = 100_000;
        let answers = [
            (
                "a shorter length",
                answer("200 OK", Some(50_000), &body(50_000)),
            ),
            (
                "a longer length",
                answer("200 OK", Some(150_000), &body(150_000)),
            ),
            (
                "shorter, with no length",
                answer("200 OK", None, &body(50_000)),
            ),
            (
                "longer, with no length",
                answer("200 OK", None, &body(150_000)),
            ),
        ];
        for (what, response) in answers {
            let scratch = Scratch::new();
            let url = serve_once(response).await;
            let got = download(
                &client(),
                &Installer { url, size: listed },
                &scratch.file(),
                |_| {},
            )
            .await;
            assert!(
                matches!(
                    got,
                    Err(SetupError::WrongSize {
                        expected: 100_000,
                        ..
                    })
                ),
                "{what}: {got:?}"
            );
            assert!(!scratch.file().exists(), "{what}: a file was left");
        }
    }

    #[tokio::test]
    async fn a_download_cut_short_or_refused_says_so_and_leaves_no_file() {
        let answers = [
            ("cut short", answer("200 OK", Some(100_000), &body(40_000))),
            ("not found", answer("404 Not Found", Some(9), b"Not found")),
        ];
        for (what, response) in answers {
            let scratch = Scratch::new();
            let url = serve_once(response).await;
            let got = download(
                &client(),
                &Installer { url, size: 100_000 },
                &scratch.file(),
                |_| {},
            )
            .await;
            assert!(
                matches!(got, Err(SetupError::Download(_))),
                "{what}: {got:?}"
            );
            assert!(!scratch.file().exists(), "{what}: a file was left");
        }
    }

    #[tokio::test]
    async fn a_download_that_cant_be_saved_says_so_not_that_the_internet_failed() {
        let scratch = Scratch::new();
        let nowhere = scratch.0.join("no such folder").join(FILE_NAME);
        let url = serve_once(answer("200 OK", Some(1_000), &body(1_000))).await;
        let got = download(&client(), &Installer { url, size: 1_000 }, &nowhere, |_| {}).await;
        assert!(matches!(got, Err(SetupError::Saving(_))), "{got:?}");
    }

    #[tokio::test]
    async fn an_installer_that_doesnt_fit_isnt_asked_for() {
        let scratch = Scratch::new();
        let _disk = crate::stage::room::Room::only(999);
        let url = "http://127.0.0.1:1/x".into(); // nobody answers there
        let installer = Installer { url, size: 1_000 };
        let got = download(&client(), &installer, &scratch.file(), |_| {}).await;
        assert!(matches!(got, Err(SetupError::Saving(_))), "{got:?}");
    }

    #[tokio::test]
    async fn the_installer_is_found_through_apples_catalogue() {
        let catalogue = include_bytes!("testdata/windows-catalogue.plist");
        let url = serve_once(answer("200 OK", Some(catalogue.len()), catalogue)).await;
        let got = find_installer(&client(), &url).await.unwrap();
        assert_eq!(
            got,
            Installer {
                url: NEWEST.into(),
                size: 40_308_736
            }
        );
    }

    #[tokio::test]
    async fn the_apps_web_client_refuses_plain_http() {
        let catalogue = include_bytes!("testdata/windows-catalogue.plist");
        let url = serve_once(answer("200 OK", Some(catalogue.len()), catalogue)).await;
        let got = find_installer(&web_client().unwrap(), &url).await;
        assert!(matches!(got, Err(SetupError::Download(_))), "{got:?}");
    }

    #[tokio::test]
    async fn a_catalogue_that_cant_be_fetched_or_is_far_too_big_says_so() {
        let url = serve_once(answer("503 Service Unavailable", Some(0), b"")).await;
        assert!(matches!(
            find_installer(&client(), &url).await,
            Err(SetupError::Download(_))
        ));
        let url = serve_once(answer("200 OK", None, &vec![b' '; 20_000_000])).await;
        assert!(matches!(
            find_installer(&client(), &url).await,
            Err(SetupError::CatalogueUnreadable)
        ));
    }
}
