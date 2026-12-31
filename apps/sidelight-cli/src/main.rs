//! sidelight-cli: Sidelight's signing, account and device tools on the command line.

mod commands;

rust_i18n::i18n!("../../locales", fallback = "en");

use clap::Parser;

/// Each thread's stack, as in the app.
const ROOM: usize = 16 * 1024 * 1024;

/// On a thread of its own: Windows gives a program's first one 1 MB, too little for an install.
fn main() -> anyhow::Result<()> {
    let work = || {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_stack_size(ROOM)
            .build()?
            .block_on(run())
    };
    let thread = std::thread::Builder::new().stack_size(ROOM).spawn(work)?;
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

async fn run() -> anyhow::Result<()> {
    let cli = commands::Cli::parse();
    // RUST_LOG can turn on device library debug output containing a pairing key.
    // Never install a logger for a server pairing.
    if !cli.pairing_for_server() {
        sidelight_utils::log_mask::init_logging("debug,idevice=info");
    }
    let _ = rustls::crypto::ring::default_provider().install_default();
    let done = commands::run(cli).await;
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
    fn server_pairing_is_an_explicit_choice() {
        use super::commands::Cli;
        use clap::Parser;
        let local = Cli::try_parse_from(["sidelight-cli", "apple-tv", "pair"]).unwrap();
        assert!(!local.pairing_for_server());
        let server = Cli::try_parse_from([
            "sidelight-cli",
            "apple-tv",
            "pair",
            "--for-server",
            "TV.sltv",
        ])
        .unwrap();
        assert!(server.pairing_for_server());
    }

    #[test]
    fn a_no_is_told_from_an_error() {
        let no = anyhow::anyhow!(rust_i18n::t!("error_install_cancelled"));
        assert!(super::cancelled(&no));
        assert!(!super::cancelled(&anyhow::anyhow!("no room")));
    }
}
