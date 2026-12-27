//! The commands, one module each, and what several of them need: the data folder, the saved sign-in and the team.

use std::{env, fs, path::PathBuf};

use anyhow::{Result, anyhow};
use clap::{Parser, Subcommand};
use dialoguer::Select;
use sidelight_core::{AnisetteConfiguration, developer::DeveloperSession};
use sidelight_store::{AccountStore, damaged};

pub mod account;
pub mod apple_tv;
pub mod check;
pub mod device;
pub mod macho;
pub mod sign;

#[derive(Parser)]
#[command(
    version,
    about = "iOS code signing and inspection tool",
    disable_help_subcommand = true,
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

impl Cli {
    pub fn pairing_for_server(&self) -> bool {
        matches!(&self.command, Command::AppleTv(args) if args.for_server())
    }
}

#[derive(Subcommand)]
enum Command {
    /// Sign an iOS app bundle with certificate and provisioning profile
    Sign(sign::SignArgs),
    /// Inspect Mach-O binaries
    MachO(macho::MachArgs),
    /// Manage Apple Developer account authentication
    Account(account::AccountArgs),
    /// Device management commands
    Device(device::DeviceArgs),
    /// Pair with an Apple TV over the network, list and forget paired ones
    AppleTv(apple_tv::AppleTvArgs),
    /// Health checks of Apple's sign-in and developer services (docs/apple-changes.md)
    Check(check::CheckArgs),
    /// The licences of Sidelight and of everything built into it
    #[command(alias = "licenses")]
    Licences,
}

pub async fn run(cli: Cli) -> Result<()> {
    // Only an app signed here with an Apple ID can meet Apple's block on that Apple ID.
    let apple_id_signed = matches!(&cli.command, Command::Sign(args) if args.apple_id);
    let ran = match cli.command {
        Command::Sign(args) => sign::execute(args).await,
        Command::MachO(args) => macho::execute(args).await,
        Command::Account(args) => account::execute(args).await,
        Command::Device(args) => device::execute(args).await,
        Command::AppleTv(args) => apple_tv::execute(args).await,
        Command::Check(args) => check::execute(args).await,
        Command::Licences => licences(),
    };
    ran.map_err(|e| plain(e, apple_id_signed))
}

/// The notices packed in by build.rs.
fn licences() -> Result<()> {
    let packed: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/licences.gz"));
    let mut notices = flate2::read::GzDecoder::new(packed);
    match std::io::copy(&mut notices, &mut std::io::stdout().lock()) {
        // Not a failure: `| head` stops reading early.
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

/// Apple's block on an Apple ID's signing, and its lock on an Apple ID, said plainly above Apple's own words.
fn plain(e: anyhow::Error, apple_id_signed: bool) -> anyhow::Error {
    let words = format!("{e:#}");
    if apple_id_signed && sidelight_utils::signing_blocked(&words) {
        e.context(
            "Apple has stopped this Apple ID from signing apps for this device. This isn't caused by the app or by \
             Sidelight, and making a new certificate won't help. To keep sideloading, sign in with a different Apple ID.",
        )
    } else if words.contains(&format!("error {}:", sidelight_core::ACCOUNT_LOCKED)) {
        e.context(
            "Apple has locked this Apple ID after too many sign-in attempts. Stop trying for now, unlock it at \
             iforgot.apple.com, then sign in once.",
        )
    } else {
        e
    }
}

pub fn accounts_file() -> PathBuf {
    data_folder().join("accounts.json")
}

/// Sidelight's data folder, made if it isn't there: `%APPDATA%` on Windows, else `$XDG_CONFIG_HOME` or `~/.config`.
/// Impactor's folder stands in until Sidelight's first launch has moved it.
pub fn data_folder() -> PathBuf {
    data_folder_if_any().expect(if cfg!(windows) {
        "APPDATA is not set"
    } else {
        "HOME is not set"
    })
}

/// Signing alone works without one: only its notes of what is half-made are missing then.
pub fn note_unfinished() {
    if let Some(data) = data_folder_if_any() {
        sidelight_utils::note_unfinished_in(&data);
        sidelight_utils::remove_unfinished();
    }
}

fn data_folder_if_any() -> Option<PathBuf> {
    let parent = |name: &str| env::var(name).ok().map(PathBuf::from);
    let base = if cfg!(windows) {
        parent("APPDATA")?
    } else {
        parent("XDG_CONFIG_HOME")
            .filter(|folder| folder.is_absolute()) // an empty or relative one ignored, as the app does
            .or_else(|| Some(parent("HOME")?.join(".config")))?
    };
    let (sidelight, impactor) = (base.join("Sidelight"), base.join("PlumeImpactor"));
    let folder = if !sidelight.exists() && impactor.is_dir() {
        impactor
    } else {
        sidelight
    };
    let _ = fs::create_dir_all(&folder);
    Some(folder)
}

pub fn anisette() -> AnisetteConfiguration {
    AnisetteConfiguration::default().set_configuration_path(data_folder())
}

pub async fn saved_accounts() -> Result<AccountStore> {
    let file = accounts_file();
    AccountStore::load(&Some(file.clone()))
        .await
        .map_err(|e| match damaged(&e) {
            true => anyhow!(
                "The settings file ({}) is damaged. 'sidelight-cli account login' keeps it aside and starts a new one.",
                file.display()
            ),
            false => e.into(),
        })
}

/// The developer services of the account in use, through its saved token (no password asked).
pub async fn signed_in() -> Result<DeveloperSession> {
    let accounts = saved_accounts().await?;
    let selected = accounts.selected_account().map(|account| account.email());
    let used = selected.map(|email| accounts.sign_in(email)).transpose()?;
    let (account, route) = used.flatten().ok_or_else(|| {
        anyhow!("No account selected. Please login first using 'sidelight-cli account login'")
    })?;
    let email = account.email();
    log::info!("Restoring session for {email}...");
    let (adsid, token) = (account.adsid().clone(), account.xcode_gs_token().clone());
    let session = DeveloperSession::new(adsid, token, anisette(), route.clone()).await;
    // Marked as the app marks it, so the app asks too.
    let ended = matches!(&session, Err(e) if sidelight_core::sign_in_ended(&e.to_string()));
    if ended || session.is_ok() {
        let _ = AccountStore::note_sign_in(&accounts_file(), account, ended);
    }
    session.map_err(|e| {
        let why = why_not(&e.to_string(), email, accounts.asks_to_move(email));
        let e = anyhow::Error::new(e);
        match why {
            Some(why) => e.context(why),
            None => e,
        }
    })
}

/// What to do about a saved sign-in that can't be used, ahead of the technical words; `alone`: no other server can stand
/// in for its own.
fn why_not(error: &str, email: &str, alone: bool) -> Option<String> {
    let again = "sign in again with 'sidelight-cli account login'";
    if sidelight_core::sign_in_ended(error) {
        return Some(format!("Apple has ended the sign-in for {email}: {again}"));
    }
    sidelight_core::server_down(error).then(|| match alone {
        true => format!(
            "The older server the sign-in for {email} uses isn't answering. The sign-in is kept: wait for the server \
            to come back, or {again} to move to servers that can stand in for each other"
        ),
        false => format!(
            "No Anisette server that the sign-in for {email} can use is answering. The sign-in is kept: check the \
            internet connection, or try again later"
        ),
    })
}

/// The account's only team, or the one picked from its list.
pub async fn pick_team(session: &DeveloperSession) -> Result<String> {
    let teams = session.qh_list_teams().await?.teams;
    if let [team] = teams.as_slice() {
        return Ok(team.team_id.clone());
    }
    let names: Vec<_> = teams
        .iter()
        .map(|t| format!("{} ({})", t.name, t.team_id))
        .collect();
    let picked = Select::new().items(&names).default(0).interact()?;
    Ok(teams[picked].team_id.clone())
}

/// Something typed unseen in a terminal.
#[cfg(not(windows))]
fn hidden(prompt: &str, may_be_empty: bool) -> Result<String> {
    let ask = dialoguer::Password::new().with_prompt(prompt);
    Ok(ask.allow_empty_password(may_be_empty).interact()?)
}

/// Something typed unseen in a terminal. `dialoguer` can't do it here: it leaves out Backspace, so a mistake put right
/// stays in the password.
#[cfg(windows)]
fn hidden(prompt: &str, may_be_empty: bool) -> Result<String> {
    let term = dialoguer::console::Term::stderr();
    if !term.is_term() {
        return Err(anyhow!("There's no terminal to ask in"));
    }
    loop {
        term.write_str(&format!("{prompt}: "))?;
        // Older Git Bash has a terminal of its own kind, whose keys can't be read.
        let typed = typed(|| term.read_key()).map_err(|_| {
            anyhow!("This terminal can't hide what you type. Use PowerShell or Command Prompt")
        })?;
        term.write_line("")?;
        if may_be_empty || !typed.is_empty() {
            return Ok(typed);
        }
    }
}

/// The line these keys type, Backspace taking back the last letter.
#[cfg(any(windows, test))]
fn typed(
    mut key: impl FnMut() -> std::io::Result<dialoguer::console::Key>,
) -> std::io::Result<String> {
    use dialoguer::console::Key;
    let mut line = String::new();
    loop {
        match key()? {
            Key::Enter => return Ok(line),
            Key::Backspace => _ = line.pop(),
            Key::Char(letter) => line.push(letter),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    #[test]
    fn backspace_takes_back_a_letter_typed_unseen() {
        use dialoguer::console::Key;
        let line = |keys: &[Key]| {
            let mut keys = keys.iter().cloned();
            super::typed(|| {
                keys.next()
                    .ok_or_else(|| std::io::ErrorKind::BrokenPipe.into())
            })
        };
        let [a, e, b, back] = [
            Key::Char('a'),
            Key::Char('é'),
            Key::Char('b'),
            Key::Backspace,
        ];
        let keys = [back.clone(), a, e, back, Key::ArrowLeft, b, Key::Enter];
        assert_eq!(line(&keys).unwrap(), "ab");
        assert_eq!(line(&[Key::Enter]).unwrap(), "");
        assert!(line(&[]).is_err());
    }

    /// clap's own checks of every command and option; a debug build otherwise makes them only on the command run.
    #[test]
    fn every_command_is_well_formed() {
        super::Cli::command().debug_assert();
    }

    #[test]
    fn a_sign_in_that_cant_be_used_says_what_to_do() {
        let why = |error, alone| super::why_not(error, "name@example.com", alone);
        let down = "Anisette error: Request Error error sending request";
        assert!(why(down, false).unwrap().contains("try again later"));
        assert!(why(down, true).unwrap().contains("account login"));
        let ended = why("Anisette error: Anisette not provisioned!", true);
        assert!(ended.unwrap().starts_with("Apple has ended"));
        assert_eq!(why("Developer API error 35", false), None);
    }

    #[test]
    fn apples_block_and_lock_are_said_plainly() {
        let refused = || {
            anyhow::anyhow!(
                "Failed to install app: 0xe8008024 (The provisioning profile is banned.)"
            )
        };
        let blocked = super::plain(refused(), true);
        assert!(
            blocked
                .to_string()
                .starts_with("Apple has stopped this Apple ID")
        );
        assert!(
            format!("{blocked:#}").contains("0xe8008024"),
            "Apple's own words are kept"
        );
        // An app installed as it came (its own signature) isn't about an Apple ID
        assert!(
            super::plain(refused(), false)
                .to_string()
                .starts_with("Failed to install app")
        );
        let locked = super::plain(
            sidelight_core::Error::AuthSrpWithMessage(-20209, "Locked.".into()).into(),
            false,
        );
        assert!(locked.to_string().contains("iforgot.apple.com"));
        let other = super::plain(anyhow::anyhow!("Developer API error 1100"), true);
        assert_eq!(other.to_string(), "Developer API error 1100");
    }
}
