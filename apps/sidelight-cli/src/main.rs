//! sidelight-cli: Sidelight's signing, account and device tools on the command line.

mod commands;

rust_i18n::i18n!("../../locales", fallback = "en");

use clap::Parser;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Not the device library's debug lines: they print whole answers from a device, which can hold its details, and an
    // Apple TV's pairing key (`RUST_LOG` still turns them on).
    sidelight_utils::log_mask::init_logging("debug,idevice=info");
    let _ = rustls::crypto::ring::default_provider().install_default();
    let done = commands::run(commands::Cli::parse()).await;
    if let Err(e) = &done
        && cancelled(e)
    {
        eprintln!("{e}"); // no "Error:", but a script still sees that nothing was installed
        std::process::exit(1);
    }
    done
}

/// Whether the install ended because the person said no.
fn cancelled(e: &anyhow::Error) -> bool {
    e.to_string() == rust_i18n::t!("error_install_cancelled")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_no_is_told_from_an_error() {
        let no = anyhow::anyhow!(rust_i18n::t!("error_install_cancelled"));
        assert!(super::cancelled(&no));
        assert!(!super::cancelled(&anyhow::anyhow!("no room")));
    }
}
