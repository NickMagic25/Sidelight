//! One iPad enrolled with a server, and the server's installs, updates and refreshes. No desktop state is used.
#[cfg(unix)]
mod unix;

#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    // No log subscriber: lower layers can log device identifiers or pairing material.
    let _ = rustls::crypto::ring::default_provider().install_default();
    match unix::run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("Stopped: {reason}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("The iPad enrollment experiment requires macOS and Linux.");
    std::process::exit(1);
}
