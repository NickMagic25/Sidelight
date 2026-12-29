//! `sidelight-cli apple-tv`: pairing with an Apple TV over the network, and the TVs paired so far. A paired TV then
//! takes installs like any device (`sign --register-and-install --udid <its UDID>`).

use std::io::{self, Write};
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use clap::{Args, Subcommand};
use dialoguer::Select;
use sidelight_utils::apple_tv;
use sidelight_utils::by_code::{self, SEARCH};

use super::data_folder;

#[derive(Args)]
#[command(arg_required_else_help = true)]
pub struct AppleTvArgs {
    #[command(subcommand)]
    command: AppleTvCommand,
}

impl AppleTvArgs {
    pub(super) fn for_server(&self) -> bool {
        matches!(
            &self.command,
            AppleTvCommand::Pair {
                for_server: Some(_)
            }
        )
    }
}

#[derive(Subcommand)]
enum AppleTvCommand {
    /// Pair with an Apple TV showing Settings > Remotes and Devices > Remote App and Devices (it then shows a code)
    Pair {
        /// Pair for a Sidelight server and save the pairing to a new private file. This computer's pairings stay separate.
        #[arg(long, value_name = "FILE")]
        for_server: Option<PathBuf>,
    },
    /// The Apple TVs paired with this computer, and which are on this network now
    List,
    /// Forget a paired Apple TV
    Forget {
        #[arg(short = 'u', long = "udid", value_name = "UDID")]
        udid: String,
    },
}

pub async fn execute(args: AppleTvArgs) -> Result<()> {
    match args.command {
        AppleTvCommand::Pair {
            for_server: Some(path),
        } => {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            {
                use apple_tv::server;
                let path = path.as_path();
                server::pair(
                    path,
                    |prompt, names| {
                        dialoguer::Select::new()
                            .with_prompt(prompt)
                            .items(names)
                            .interact_opt()
                            .ok()
                            .flatten()
                    },
                    |prompt| {
                        dialoguer::Password::new()
                            .with_prompt(prompt)
                            .interact()
                            .ok()
                    },
                )
                .await
                .map_err(|reason| anyhow!(reason))
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            {
                let _ = path;
                Err(anyhow!("--for-server works on macOS and Linux only."))
            }
        }
        AppleTvCommand::Pair { for_server: None } => {
            let dir = data_folder();
            log::info!("Looking for Apple TVs on their pairing page...");
            let waiting = apple_tv::waiting(SEARCH).await?;
            let tv = match waiting.as_slice() {
                [] => {
                    return Err(anyhow!(
                        "No Apple TV is showing its pairing page. On the TV, open Settings > Remotes and Devices > \
                         Remote App and Devices, and keep it there."
                    ));
                }
                [one] => one,
                many => {
                    let names: Vec<_> = many.iter().map(|tv| tv.name.clone()).collect();
                    let picked = Select::new()
                        .with_prompt("Pair with which Apple TV?")
                        .items(&names)
                        .default(0)
                        .interact()?;
                    &many[picked]
                }
            };
            log::info!("Pairing with {} ({})...", tv.name, tv.model);
            let name = tv.name.clone();
            let device = apple_tv::pair(tv, &dir, || {
                let name = name.clone();
                async move { ask_code(&name) }
            })
            .await?;
            println!("Paired with {}: UDID {}", device.shown_name(), device.udid); // the log hides both
            Ok(())
        }
        AppleTvCommand::List => {
            let dir = data_folder();
            let here = by_code::present(&dir, SEARCH).await?;
            for tv in by_code::paired(&dir) {
                let state = match here.contains(&tv.udid) {
                    true => "on this network",
                    false => "not found on this network",
                };
                println!("{}  {} ({}), {state}", tv.udid, tv.shown_name(), tv.model);
            }
            Ok(())
        }
        AppleTvCommand::Forget { udid } => {
            let dir = data_folder();
            by_code::forget(&dir, &udid, |path| Ok(std::fs::remove_file(path)?))?;
            log::info!(
                "Forgotten. Remove Sidelight on the TV too: Remote App and Devices lists it."
            );
            Ok(())
        }
    }
}

/// The code the TV shows, typed by the user (six digits; anything else is dropped).
fn ask_code(name: &str) -> String {
    print!("Type the code shown on {name}: ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    line.chars().filter(char::is_ascii_digit).collect()
}
