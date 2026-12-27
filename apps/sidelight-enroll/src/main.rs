//! Enroll and manage one iPhone, iPad or Apple TV per server state directory. No desktop state is used.
#[cfg(unix)]
mod unix;

#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    // No log subscriber: lower layers can log device identifiers or pairing material.
    // For the same reason, a fault says only where it was.
    std::panic::set_hook(Box::new(|fault| {
        let at = fault.location().map(|at| (at.file(), at.line()));
        eprintln!("Fault at {at:?}");
    }));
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
    eprintln!("Sidelight enrollment requires macOS or Linux.");
    std::process::exit(1);
}
