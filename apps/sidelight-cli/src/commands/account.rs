//! `sidelight-cli account`: signing in and out, the saved accounts, and what the developer account holds.

use std::io::{self, BufRead, IsTerminal};
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use clap::{Args, Subcommand};
use dialoguer::Select;
use sidelight_core::Saved;
use sidelight_core::auth::{
    Account, Said, TwoFactorAction, TwoFactorMethod, TwoFactorRequest, after_sign_in,
};
use sidelight_core::developer::qh::{certs::Cert, devices::Device};
use sidelight_core::developer::{DeveloperSession, Platform};
use sidelight_store::{AccountStore, account_from_session};

use super::{accounts_file, anisette, hidden, pick_team, saved_accounts, signed_in};

#[derive(Args)]
#[command(arg_required_else_help = true)]
pub struct AccountArgs {
    #[command(subcommand)]
    command: AccountCommand,
}

#[derive(Subcommand)]
enum AccountCommand {
    /// Login to Apple Developer account
    Login(LoginArgs),
    /// Logout from Apple Developer account
    Logout,
    /// List all saved accounts
    List,
    /// Switch to a different account
    Switch(SwitchArgs),
    /// List certificates for a team
    Certificates(CertificatesArgs),
    /// List devices registered to the account
    Devices(DevicesArgs),
    /// Register a new device
    RegisterDevice(RegisterDeviceArgs),
    /// List all app IDs for a team
    AppIds(AppIdsArgs),
}

#[derive(Args)]
struct LoginArgs {
    /// Apple ID email (will prompt if not provided)
    #[arg(short = 'u', long = "username", value_name = "EMAIL")]
    username: Option<String>,
    /// Password (will prompt if not provided)
    #[arg(short = 'p', long = "password", value_name = "PASSWORD")]
    password: Option<String>,
}

#[derive(Args)]
struct SwitchArgs {
    /// Email of the account to switch to
    #[arg(value_name = "EMAIL", required = true)]
    email: String,
}

#[derive(Args)]
struct CertificatesArgs {
    /// Team ID to list certificates for
    #[arg(short = 't', long = "team", value_name = "TEAM_ID")]
    team_id: Option<String>,
    /// Filter by certificate type (development, distribution)
    #[arg(long = "type", value_name = "TYPE")]
    cert_type: Option<String>,
}

#[derive(Args)]
struct DevicesArgs {
    /// Team ID to list devices for
    #[arg(short = 't', long = "team", value_name = "TEAM_ID")]
    team_id: Option<String>,
    /// Filter by device platform (ios, tvos, watchos)
    #[arg(long = "platform", value_name = "PLATFORM")]
    platform: Option<String>,
}

#[derive(Args)]
struct RegisterDeviceArgs {
    /// Team ID to list devices for
    #[arg(short = 't', long = "team", value_name = "TEAM_ID")]
    team_id: Option<String>,
    /// Device UDID
    #[arg(short = 'u', long = "udid", value_name = "UDID", required = true)]
    udid: String,
    /// Device name
    #[arg(short = 'n', long = "name", value_name = "NAME", required = true)]
    name: String,
    /// Register it as an Apple TV
    #[arg(long = "apple-tv")]
    apple_tv: bool,
}

#[derive(Args)]
struct AppIdsArgs {
    /// Team ID to list app IDs for
    #[arg(short = 't', long = "team", value_name = "TEAM_ID")]
    team_id: Option<String>,
}

pub async fn execute(args: AccountArgs) -> Result<()> {
    match args.command {
        AccountCommand::Login(args) => login(args).await,
        AccountCommand::Logout => logout().await,
        AccountCommand::List => list().await,
        AccountCommand::Switch(args) => switch(&args.email).await,
        AccountCommand::Certificates(args) => {
            let (session, team) = with_team(args.team_id).await?;
            let mut certificates = session.qh_list_certs(&team).await?.certificates;
            certificates.retain(|c| has_word(kind(c), args.cert_type.as_deref()));
            log::info!("{certificates:#?}");
            Ok(())
        }
        AccountCommand::Devices(args) => {
            let (session, team) = with_team(args.team_id).await?;
            let mut devices = session.qh_list_devices(&team).await?.devices;
            devices.retain(|d| {
                args.platform
                    .as_deref()
                    .is_none_or(|p| platform(d).eq_ignore_ascii_case(p))
            });
            devices
                .iter()
                .for_each(|d| sidelight_utils::log_mask::hide(&d.name));
            log::info!("{devices:#?}");
            Ok(())
        }
        AccountCommand::RegisterDevice(args) => {
            let (session, team) = with_team(args.team_id).await?;
            let device = session
                .qh_add_device(&team, &args.name, &args.udid, platform_of(args.apple_tv))
                .await?
                .device;
            log::info!("{device:#?}");
            Ok(())
        }
        AccountCommand::AppIds(args) => {
            let (session, team) = with_team(args.team_id).await?;
            log::info!("{:#?}", session.v1_list_app_ids(&team, None).await?.data);
            Ok(())
        }
    }
}

/// The saved sign-in, and the team given or else picked.
async fn with_team(team: Option<String>) -> Result<(DeveloperSession, String)> {
    let session = signed_in().await?;
    let team = match team {
        Some(team) => team,
        None => pick_team(&session).await?,
    };
    Ok((session, team))
}

/// Whether `word` (none: any) is one of `text`'s words, case ignored.
fn has_word(text: &str, word: Option<&str>) -> bool {
    let Some(word) = word else { return true };
    text.split(|c: char| !c.is_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case(word))
}

/// A certificate's type by its name, else by the certificate's own ("Apple Development: <name>").
fn kind(certificate: &Cert) -> &str {
    certificate
        .cert_type
        .as_ref()
        .map_or(&certificate.name, |t| &t.name)
}

/// Apple lists Apple TVs and watches under the `ios` platform; their class tells them apart.
fn platform(device: &Device) -> &str {
    match device.device_class.to_ascii_lowercase().as_str() {
        "tvos" => "tvos",
        "watch" => "watchos",
        _ => &device.device_platform,
    }
}

fn platform_of(apple_tv: bool) -> Platform {
    match apple_tv {
        true => Platform::Tvos,
        false => Platform::Ios,
    }
}

/// A line typed by the user, without its ending; `None` once the input has ended.
fn read_line(mut input: impl BufRead) -> io::Result<Option<String>> {
    let mut line = String::new();
    let read = input.read_line(&mut line)?;
    Ok((read > 0).then(|| line.trim_end_matches(['\r', '\n']).to_string()))
}

/// The password: typed unseen in a terminal, never shown even when the prompt can't be; else a line of the input.
fn read_password() -> Result<String> {
    if io::stdin().is_terminal() {
        return hidden("Enter password", false).context("Couldn't ask for the password");
    }
    given(read_line(io::stdin().lock())?, "password")
}

/// A line that was asked for; none stops here, before Apple counts an empty password as a wrong one.
fn given(line: Option<String>, what: &str) -> Result<String> {
    line.filter(|line| !line.is_empty())
        .ok_or_else(|| anyhow!("No {what} was given"))
}

/// Settings the sign-in couldn't be saved to are found before anything is asked: a damaged file is kept aside.
fn make_room(file: &Path) -> Result<()> {
    let found = AccountStore::load_or_set_aside(file);
    let failed = || format!("Couldn't read the settings file ({})", file.display());
    if let Saved::Damaged(kept) = found.with_context(failed)? {
        let kept = kept.with_context(|| {
            let file = file.display();
            format!("The settings file ({file}) is damaged and couldn't be kept aside")
        })?;
        log::warn!(
            "The settings file was damaged. It's kept as {}, and this sign-in starts a new one.",
            kept.display()
        );
    }
    Ok(())
}

async fn login(args: LoginArgs) -> Result<()> {
    make_room(&accounts_file())?;
    let anisette = anisette();
    let email = match args.username {
        Some(email) => email,
        None => {
            log::info!("Enter Apple ID email: ");
            given(read_line(io::stdin().lock())?, "email")?
        }
    };
    let password = match args.password {
        Some(password) => password,
        None => read_password()?,
    };

    println!("Logging in...");
    let account = Account::login(
        || Ok((email.clone(), password.clone())),
        ask_code,
        anisette,
        None,
        AccountStore::accounts_saved(&accounts_file()),
        |tries| match tries {
            1 => println!(
                "Apple is turning most new computers away just now, so Sidelight is trying new set-ups. This can take a minute or so."
            ),
            n if n % 10 == 0 => println!("Tries so far: {n}"),
            _ => {}
        },
    )
    .await
    .map_err(|e| anyhow!("{}", Said::of(&e)))?;
    let (account, route) = account_from_session(email, account)
        .await
        .map_err(|e| anyhow!("{}", after_sign_in(&e)))?;
    AccountStore::save_sign_in(&accounts_file(), account, &route)?;
    log::info!("Successfully logged in and account saved.");
    Ok(())
}

/// Asks for a two-factor code; "sms" instead has it sent by text, to a number picked when there are several.
fn ask_code(request: TwoFactorRequest) -> Result<TwoFactorAction, String> {
    let phones = &request.trusted_phone_numbers;
    if let Some(error) = &request.error {
        log::warn!("{error}");
    }
    let prompt = match request.method {
        TwoFactorMethod::Sms => "Enter the code sent via SMS: ",
        TwoFactorMethod::Device if !phones.is_empty() => {
            "Enter the code sent to your device, or type 'sms' to receive it by text message: "
        }
        TwoFactorMethod::Device => "Enter 2FA code: ",
    };
    log::info!("{prompt}");

    let code = read_line(io::stdin().lock()).map_err(|e| e.to_string())?;
    let code = code.ok_or_else(|| "no code entered".to_string())?;
    let code = code.trim().to_string();
    if phones.is_empty() || !code.eq_ignore_ascii_case("sms") {
        return Ok(TwoFactorAction::SubmitCode(code));
    }
    let picked = match phones.len() {
        1 => 0,
        _ => {
            let labels: Vec<_> = phones
                .iter()
                .map(|p| format!("Phone ending in {}", p.last_two_digits))
                .collect();
            let select = Select::new()
                .with_prompt("Send SMS to which number?")
                .items(&labels)
                .default(0);
            select.interact().map_err(|e| e.to_string())?
        }
    };
    Ok(TwoFactorAction::SendSms(phones[picked].id))
}

async fn logout() -> Result<()> {
    let accounts = saved_accounts().await?;
    let current = accounts
        .selected_account()
        .ok_or_else(|| anyhow!("No account currently logged in"));
    let email = current?.email();
    AccountStore::change(&accounts_file(), |accounts| {
        accounts.accounts_remove_sync(email)
    })?;
    log::info!("Successfully logged out and removed account.");
    Ok(())
}

async fn list() -> Result<()> {
    let accounts = saved_accounts().await?;
    if accounts.accounts().is_empty() {
        log::info!("No accounts found. Use 'account login' to add an account.");
        return Ok(());
    }
    let selected = accounts.selected_account().map(|a| a.email());
    log::info!("Saved accounts:");
    for (email, account) in accounts.accounts() {
        let mark = if selected == Some(email) {
            "(selected)"
        } else {
            ""
        };
        log::info!(" [{}] {email} {mark}", account.first_name());
    }
    Ok(())
}

async fn switch(email: &str) -> Result<()> {
    let accounts = saved_accounts().await?;
    if accounts.get_account(email).is_none() {
        return Err(anyhow!(
            "Account '{email}' not found. Use 'account list' to see available accounts."
        ));
    }
    AccountStore::change(&accounts_file(), |accounts| {
        accounts.account_select_sync(email)
    })?;
    log::info!("Switched to account: {email}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidelight_core::developer::qh::{certs::CertsResponse, devices::DevicesResponse};

    const APPLE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/sidelight_core/tests/fixtures/apple/"
    );

    /// A space at either end of a password is part of it.
    #[test]
    fn a_typed_line_loses_only_its_ending() {
        for typed in [" pass word ", " pass word \n", " pass word \r\n"] {
            let read = read_line(typed.as_bytes()).unwrap();
            assert_eq!(read.as_deref(), Some(" pass word "));
        }
        assert_eq!(read_line("\n".as_bytes()).unwrap().as_deref(), Some(""));
        assert_eq!(read_line("".as_bytes()).unwrap(), None);
    }

    /// It used to ask for the password and code, then fail at saving, every time.
    #[test]
    fn a_damaged_settings_file_makes_room_for_a_sign_in() {
        let dir = std::env::temp_dir().join(format!("sidelight-cli-room-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        make_room(&file).unwrap(); // none yet
        std::fs::write(&file, "torn").unwrap();
        assert!(AccountStore::load_sync(&Some(file.clone())).is_err());
        make_room(&file).unwrap();
        let kept = std::fs::read_to_string(dir.join("accounts.unreadable.json"));
        assert_eq!(kept.unwrap(), "torn");
        AccountStore::change(&file, |s| s.set_remote_refresh_sync(true)).unwrap();
        make_room(&file).unwrap(); // a good one stays
        let store = AccountStore::load_sync(&Some(file.clone())).unwrap();
        assert!(store.remote_refresh());
        // One that can't be read stops it before anything is asked
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(make_room(&file).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_piped_password_never_reaches_apple() {
        assert!(given(None, "password").is_err());
        assert!(given(Some(String::new()), "email").is_err());
        assert_eq!(given(Some("a b".into()), "password").unwrap(), "a b");
    }

    #[test]
    fn certificates_by_type_with_or_without_one() {
        let reply: CertsResponse =
            plist::from_file(format!("{APPLE}qh-listAllDevelopmentCerts.plist")).unwrap();
        let certificates = reply.certificates;
        assert!(certificates.iter().any(|c| c.cert_type.is_none()));
        let count = |word| {
            certificates
                .iter()
                .filter(|c| has_word(kind(c), word))
                .count()
        };
        assert_eq!(
            (
                count(None),
                count(Some("DEVELOPMENT")),
                count(Some("distribution"))
            ),
            (2, 2, 0)
        );
    }

    #[test]
    fn devices_by_platform_apple_tvs_and_watches_by_class() {
        let reply: DevicesResponse =
            plist::from_file(format!("{APPLE}qh-listDevices.plist")).unwrap();
        let mut devices = reply.devices;
        assert!(devices.iter().all(|d| platform(d) == "ios"));
        devices[0].device_class = "tvOS".into();
        devices[1].device_class = "watch".into();
        assert_eq!(
            (platform(&devices[0]), platform(&devices[1])),
            ("tvos", "watchos")
        );
    }
}
