//! sidelight-cli's commands as they answer today without a device or an Apple account: every help page, the version, the
//! refusals, saved accounts listed, switched and removed, the sign-in routes, and mach-o on the test app.
//! Kept in fixtures/commands/expected.txt; `SIDELIGHT_RECORD_COMMANDS=1` writes it again.
//! Of the log: every line from sidelight-cli and the sidelight crates and every warning or error from the libraries, each
//! without its time and module (a rewrite may move code between modules), with temporary names made general and
//! Windows' `\` in paths as `/`.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use sha2::{Digest, Sha256};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn accounts(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../crates/sidelight_store/tests/fixtures/{name}"
    ))
}

/// One folder per case, standing in for the user's data folder and temporary files.
struct Case {
    dir: PathBuf,
    out: String,
}

impl Case {
    fn new(name: &str) -> Case {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("commands")
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Sidelight")).unwrap();
        Case {
            dir,
            out: format!("## {name}\n"),
        }
    }

    fn data(&self) -> PathBuf {
        self.dir.join("Sidelight")
    }

    fn put(&self, from: &Path, to: &str) -> &Case {
        let to = self.dir.join(to);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(from, to).unwrap();
        self
    }

    /// Runs sidelight-cli; `{dir}` in an argument is this case's folder.
    fn run(&mut self, args: &[&str]) -> &mut Case {
        self.run_sorted(args, false)
    }

    /// For lists the program prints in its maps' order, which changes from run to run: all but the first line sorted.
    fn run_sorted(&mut self, args: &[&str], sort: bool) -> &mut Case {
        let dir = self.dir.to_str().unwrap();
        let real: Vec<String> = args.iter().map(|a| a.replace("{dir}", dir)).collect();
        let output = Command::new(env!("CARGO_BIN_EXE_sidelight-cli"))
            .args(&real)
            .current_dir(&self.dir)
            .env("HOME", &self.dir)
            .env("USERPROFILE", &self.dir)
            .env("NO_COLOR", "1")
            .env_remove("RUST_BACKTRACE")
            .env_remove("RUST_LIB_BACKTRACE")
            .env("XDG_CONFIG_HOME", &self.dir)
            .env("APPDATA", &self.dir)
            .env("TMPDIR", &self.dir)
            .env("TMP", &self.dir)
            .env("TEMP", &self.dir)
            .env_remove("RUST_LOG")
            .output()
            .unwrap();
        let tidy = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes)
                .replace("\r\n", "\n")
                .replace("sidelight-cli.exe", "sidelight-cli");
            let text = text
                .replace(dir, "{dir}")
                .replace(&dir.replace('/', "\\"), "{dir}");
            let mut lines = kept_lines(&text);
            if sort && lines.len() > 1 {
                lines[1..].sort();
            }
            lines
        };
        self.out += &format!(
            "$ sidelight-cli {}\nexit {}\n",
            args.join(" "),
            output.status.code().unwrap_or(-1)
        );
        tidy(&output.stdout)
            .iter()
            .for_each(|l| self.out += &format!("out| {l}\n"));
        tidy(&output.stderr)
            .iter()
            .for_each(|l| self.out += &format!("err| {l}\n"));
        self
    }

    fn note(&mut self, line: String) -> &mut Case {
        self.out += &format!("-- {line}\n");
        self
    }

    fn sha256(&self, file: &str) -> String {
        format!(
            "{file} sha256 {}",
            hex::encode(Sha256::digest(fs::read(self.dir.join(file)).unwrap()))
        )
    }
}

/// Windows gives a program's first thread 1 MB; elsewhere it's given no more than that here, which an install overflowed.
#[test]
fn an_install_has_room_on_windows_small_stack() {
    let case = Case::new("small-stack");
    let program = env!("CARGO_BIN_EXE_sidelight-cli");
    let mut command = if cfg!(windows) {
        Command::new(program)
    } else {
        let mut small = Command::new("sh");
        small.args(["-c", "ulimit -s 1024 && exec \"$0\" \"$@\"", program]);
        small
    };
    let app = fixtures().join("signing/UpdateTest.ipa");
    let output = command
        .args(["device", "--udid", "no-such-phone", "--install"])
        .arg(app)
        .env("HOME", &case.dir)
        .env("XDG_CONFIG_HOME", &case.dir)
        .env("APPDATA", &case.dir)
        .env("USBMUXD_SOCKET_ADDRESS", "127.0.0.1:1") // no device service there
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{said}");
}

/// A device service that isn't there, and one that takes the call and never says a word, each with and without `--udid`:
/// what to do is said, in good time. (Without one, Windows and Linux look for the computer's own phones on Wi-Fi.)
#[test]
fn a_device_service_that_says_nothing_is_given_up_on() {
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let silent = silent.local_addr().map(|at| (silent, at)).unwrap();
    let case = Case::new("silent-service");
    let run = |service: String, udid: &[&str]| {
        let started = std::time::Instant::now();
        let mut cli = Command::new(env!("CARGO_BIN_EXE_sidelight-cli"))
            .args(["device", "--install", "nothing.ipa"])
            .args(udid)
            .env("HOME", &case.dir)
            .env("USERPROFILE", &case.dir)
            .env("XDG_CONFIG_HOME", &case.dir)
            .env("APPDATA", &case.dir)
            .env("USBMUXD_SOCKET_ADDRESS", service)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        while cli.try_wait().unwrap().is_none() {
            if started.elapsed().as_secs() >= 40 {
                cli.kill().unwrap();
                panic!("still waiting: {udid:?}");
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let said = cli.wait_with_output().unwrap().stderr;
        let said = String::from_utf8_lossy(&said).into_owned();
        assert!(said.contains("isn't answering"), "{udid:?}: {said}");
    };
    std::thread::scope(|all| {
        for service in ["127.0.0.1:1".to_owned(), silent.1.to_string()] {
            for udid in [&["--udid", "00008150-00000000000000A1"][..], &[]] {
                if cfg!(target_os = "macos") || !udid.is_empty() {
                    let (run, service) = (&run, service.clone());
                    all.spawn(move || run(service, udid));
                }
            }
        }
    });
}

/// The log lines kept (see the top), and any other output; a dropped log line's continuation lines go with it.
fn kept_lines(text: &str) -> Vec<String> {
    let uuid = regex::Regex::new(
        r"[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}",
    )
    .unwrap();
    let mut keep = true;
    let mut lines = Vec::new();
    for line in text.lines() {
        let entry = line
            .strip_prefix('[')
            .filter(|_| line.starts_with("[20"))
            .and_then(|rest| {
                let (_, rest) = rest.split_once(' ')?;
                let (level, rest) = rest.split_once(' ')?;
                let (target, message) = rest
                    .trim_start()
                    .split_once("] ")
                    .unwrap_or((rest.trim_start().trim_end_matches(']'), ""));
                Some((level, target, message))
            });
        if let Some((level, target, message)) = entry {
            keep = target.starts_with("sidelight") || matches!(level, "WARN" | "ERROR");
            if keep {
                lines.push(format!(
                    "[{level}] {}",
                    uuid.replace_all(&message.replace('\\', "/"), "<id>")
                ));
            }
        } else if keep || line.starts_with("Error: ") {
            // The program's own error comes after the log, whatever was dropped before it.
            keep = true;
            lines.push(uuid.replace_all(line, "<id>").into_owned());
        }
    }
    lines
}

fn unzip(ipa: &Path, name: &str, to: &Path) {
    let mut zip = zip::ZipArchive::new(fs::File::open(ipa).unwrap()).unwrap();
    let mut file = zip.by_name(name).unwrap();
    std::io::copy(&mut file, &mut fs::File::create(to).unwrap()).unwrap();
}

const BINARY: &str = "Payload/UpdateTest.app/UpdateTest";

#[test]
fn a_damaged_settings_file_is_said_in_plain_words() {
    let mut damaged = Case::new("damaged-settings");
    fs::write(damaged.data().join("accounts.json"), "torn").unwrap();
    damaged
        .run(&["account", "list"])
        .run(&["account", "certificates"]);
    let said = damaged
        .out
        .matches("is damaged. 'sidelight-cli account login' keeps it aside");
    assert_eq!(said.count(), 2, "{}", damaged.out);
    let kept = fs::read_to_string(damaged.data().join("accounts.json"));
    assert_eq!(kept.unwrap(), "torn");
}

/// An Apple TV app is refused before it's signed or sent anywhere, here with this Mac as the device.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn an_app_for_another_kind_of_device_is_refused() {
    let mut case = Case::new("other-kind");
    let app = case.dir.join("Tiny.app");
    fs::create_dir_all(&app).unwrap();
    let info = r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
        <key>CFBundleIdentifier</key><string>com.example.tiny</string>
        <key>CFBundleExecutable</key><string>Tiny</string>
        <key>DTPlatformName</key><string>appletvos</string></dict></plist>"#;
    fs::write(app.join("Info.plist"), info).unwrap();
    fs::write(app.join("Tiny"), "").unwrap();
    let sign = ["sign", "--package", "{dir}/Tiny.app"];
    case.run(&["device", "--mac", "--install", "{dir}/Tiny.app"])
        .run(&[&sign[..], &["--register-and-install", "--mac"]].concat());
    let refused = "This app is made for Apple TV, so it can't go on My Mac.";
    assert_eq!(case.out.matches(refused).count(), 2, "{}", case.out);
    assert_eq!(fs::read_to_string(app.join("Info.plist")).unwrap(), info);
}

#[cfg(unix)]
#[test]
fn server_pairing_leaves_desktop_settings_and_existing_files_alone() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("server-pairing");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("TV.sltv");
    fs::write(&path, b"keep this file").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_sidelight-cli"))
            .env_clear()
            .env("RUST_LOG", "trace")
            .current_dir(&dir)
            .args(["apple-tv", "pair"])
            .args(args)
            .output()
            .unwrap()
    };
    let help = run(&["--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("--for-server <FILE>"));
    let refused = run(&["--for-server", "TV.sltv"]);
    assert!(!refused.status.success() && refused.stdout.is_empty());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Choose a new name"));
    assert_eq!(fs::read(&path).unwrap(), b"keep this file");
    assert!(!run(&["--for-server"]).status.success());
    let unattended = run(&["--for-server", "unused.sltv"]);
    assert!(!unattended.status.success());
    assert!(String::from_utf8_lossy(&unattended.stderr).contains("private terminal"));
    assert!(!dir.join("unused.sltv").exists());
    assert!(!dir.join(".config").exists());
}

#[test]
fn commands_answer_as_recorded() {
    let signing = fixtures().join("signing");
    let mut all = String::new();

    let mut help = Case::new("help");
    help.run(&[])
        .run(&["--help"])
        .run(&["--version"])
        .run(&["frobnicate"]);
    for command in ["sign", "mach-o", "account", "device", "check"] {
        help.run(&[command]).run(&[command, "--help"]);
    }
    for sub in [
        "login",
        "logout",
        "list",
        "switch",
        "certificates",
        "devices",
        "register-device",
        "app-ids",
    ] {
        help.run(&["account", sub, "--help"]);
    }
    for sub in ["sign-in", "routes", "profile"] {
        help.run(&["check", sub, "--help"]);
    }
    help.run(&["account", "login"])
        .run(&["account", "switch"])
        .run(&["account", "register-device"])
        .run(&["licences", "--help"]);
    all += &help.out;

    // Too long to record, so checked against the file itself.
    let printed = Command::new(env!("CARGO_BIN_EXE_sidelight-cli"))
        .arg("licences")
        .output()
        .unwrap();
    let notices = include_str!("../../../THIRD_PARTY_LICENSES.txt");
    assert!(printed.status.success() && printed.stdout == notices.as_bytes());

    let mut refused = Case::new("refused");
    let ipa = signing.join("UpdateTest.ipa");
    refused.put(&ipa, "UpdateTest.ipa");
    refused.run(&["sign", "-p", "UpdateTest.ipa"]).run(&[
        "sign",
        "-p",
        "UpdateTest.ipa",
        "--apple-id",
    ]);
    // Your own .p12: its password is asked only in a terminal, and it can't be mixed with PEM files.
    refused.run(&[
        "sign",
        "-p",
        "UpdateTest.ipa",
        "--p12",
        "x.p12",
        "-o",
        "out.ipa",
    ]);
    refused.run(&[
        "sign",
        "-p",
        "UpdateTest.ipa",
        "--p12",
        "x.p12",
        "--pem",
        "identity.pem",
        "-o",
        "out.ipa",
    ]);
    for sub in ["certificates", "devices", "app-ids"] {
        refused.run(&["account", sub]);
    }
    refused.run(&[
        "account",
        "register-device",
        "-u",
        "00008000-0000000000000001",
        "-n",
        "Test iPhone",
    ]);
    refused
        .run(&["account", "logout"])
        .run(&["account", "list"])
        .run(&["account", "switch", "name@example.com"]);
    all += &refused.out;

    let nobody = "name@example.com".replace("name@", "nobody@");
    let second = "name@example.com".replace("name@", "name.two@");
    let mut one = Case::new("one-account");
    one.put(&accounts("accounts-one.json"), "Sidelight/accounts.json");
    one.run(&["account", "list"])
        .run(&["account", "switch", &nobody]);
    one.run(&["account", "switch", "name@example.com"])
        .run(&["account", "list"]);
    one.run(&["account", "logout"])
        .run(&["account", "list"])
        .run(&["account", "logout"]);
    for line in fs::read_to_string(one.data().join("accounts.json"))
        .unwrap()
        .lines()
    {
        one.note(format!("accounts.json afterwards: {line}"));
    }
    all += &one.out;

    let mut many = Case::new("several-accounts");
    many.put(&accounts("accounts-many.json"), "Sidelight/accounts.json");
    many.run_sorted(&["account", "list"], true);
    many.run(&["account", "switch", &second])
        .run_sorted(&["account", "list"], true);
    let saved = fs::read_to_string(many.data().join("accounts.json")).unwrap();
    let selected = saved
        .lines()
        .find(|l| l.contains("\"selected_account\""))
        .unwrap_or("none")
        .trim()
        .to_string();
    many.note(format!("accounts.json afterwards: {selected}"));
    all += &many.out;

    let mut routes = Case::new("routes");
    routes.run(&["check", "routes", "--data", "{dir}/none"]);
    let list = r#"{
  "active": {"server": "https://anisette.example.com",
             "identity": {"client_info": "<MacBookAir10,1> <Mac OS X;15.0;24A335> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
                          "user_agent": "akd/1.0 CFNetwork/1568 Darwin/24.0.0"}},
  "servers": ["https://anisette.example.com", "https://second.example.com"],
  "identities": [{"client_info": "<MacBookAir10,1> <Mac OS X;15.0;24A335> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
                  "user_agent": "akd/1.0 CFNetwork/1568 Darwin/24.0.0"},
                 {"client_info": "<Mac14,2> <Mac OS X;14.6;23G80> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
                  "user_agent": "akd/1.0 CFNetwork/1500 Darwin/23.6.0"}]
}"#;
    fs::create_dir_all(routes.dir.join("saved")).unwrap();
    fs::write(routes.dir.join("saved/sign-in-routes.json"), list).unwrap();
    routes.run(&["check", "routes", "--data", "{dir}/saved"]);
    fs::write(routes.dir.join("saved/sign-in-routes.json"), "not json").unwrap();
    routes.run(&["check", "routes", "--data", "{dir}/saved"]);
    all += &routes.out;

    let mut macho = Case::new("mach-o");
    unzip(&ipa, BINARY, &macho.dir.join("UpdateTest"));
    macho.run(&["mach-o", "UpdateTest", "--list-dylibs"]).run(&[
        "mach-o",
        "UpdateTest",
        "--entitlements",
    ]);
    macho.run(&["mach-o", "UpdateTest"]);
    macho
        .run(&["mach-o", "UpdateTest", "--add-dylib", "@rpath/Test.dylib"])
        .run(&["mach-o", "UpdateTest", "--list-dylibs"]);
    let line = macho.sha256("UpdateTest");
    macho.note(line);
    // A new name longer than the load command holds is refused, today as "Failed to parse".
    macho.run(&[
        "mach-o",
        "UpdateTest",
        "--replace-dylib",
        "@rpath/Test.dylib",
        "@executable_path/Other.dylib",
    ]);
    macho.run(&[
        "mach-o",
        "UpdateTest",
        "--replace-dylib",
        "@rpath/Test.dylib",
        "@rpath/Two.dylib",
    ]);
    macho.run(&["mach-o", "UpdateTest", "--list-dylibs"]);
    macho.run(&["mach-o", "UpdateTest", "--sdk-version", "26.0.0"]);
    let line = macho.sha256("UpdateTest");
    macho.note(line);
    macho
        .put(&signing.join("identity.pem"), "identity.pem")
        .put(
            &signing.join("profile.mobileprovision"),
            "p.mobileprovision",
        );
    macho.put(&ipa, "UpdateTest.ipa");
    macho.run(&[
        "sign",
        "-p",
        "UpdateTest.ipa",
        "--pem",
        "identity.pem",
        "--provision",
        "p.mobileprovision",
        "-o",
        "out.ipa",
    ]);
    unzip(
        &macho.dir.join("out.ipa"),
        BINARY,
        &macho.dir.join("Signed"),
    );
    macho.run(&["mach-o", "Signed", "--entitlements"]);
    all += &macho.out;

    check(&all);
}

/// `--mac` exists only on Apple-silicon Macs; elsewhere its help lines are left out of what's expected.
fn expected_here(expected: &str) -> String {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        expected.to_string()
    } else {
        without_mac(expected)
    }
}

fn without_mac(expected: &str) -> String {
    let lines = expected.lines().collect::<Vec<_>>();
    let mut kept = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].contains("-m, --mac") {
            // In the long layout the description follows on its own line, indented further.
            let wrapped = lines
                .get(i + 1)
                .and_then(|l| l.get(5..))
                .is_some_and(|l| l.starts_with("          ") && !l.trim().starts_with('-'));
            i += if wrapped { 2 } else { 1 };
            continue;
        }
        kept.push(lines[i]);
        i += 1;
    }
    kept.join("\n") + "\n"
}

#[test]
fn the_other_platforms_expect_no_mac_option() {
    let expected = fs::read_to_string(fixtures().join("commands/expected.txt"))
        .unwrap()
        .replace("\r\n", "\n");
    let other = without_mac(&expected);
    assert_eq!(expected.lines().count() - other.lines().count(), 6);
    assert!(
        !other.contains("--mac  ")
            && !other.contains("-m, --mac")
            && !other.contains("connected Mac")
    );
}

fn check(actual: &str) {
    // The version as a mark, so a new version needs no new recording.
    let version = format!("sidelight-cli {}", env!("CARGO_PKG_VERSION"));
    let actual = actual.replace(&version, "sidelight-cli <version>");
    let path = fixtures().join("commands/expected.txt");
    let recorded = fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    let here = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    if here
        && std::env::var("SIDELIGHT_RECORD_COMMANDS").as_deref() == Ok("1")
        && recorded != actual
    {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, actual).unwrap();
        panic!(
            "recorded {}: read its difference, then run again without SIDELIGHT_RECORD_COMMANDS",
            path.display()
        );
    }
    let expected = expected_here(&fs::read_to_string(&path).unwrap().replace("\r\n", "\n"));
    let (want, got) = (
        expected.lines().collect::<Vec<_>>(),
        actual.lines().collect::<Vec<_>>(),
    );
    for (n, (w, g)) in want.iter().zip(&got).enumerate() {
        assert_eq!(w, g, "line {} of {} differs", n + 1, path.display());
    }
    assert_eq!(
        want.len(),
        got.len(),
        "{} has {} lines, the run gave {}",
        path.display(),
        want.len(),
        got.len()
    );
}
