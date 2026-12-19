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
    commands::run(commands::Cli::parse()).await
}
