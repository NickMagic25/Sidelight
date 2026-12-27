//! Uninstalling an app, and finding out what became of it when the device stops answering part way.
use std::time::Duration;

use idevice::IdeviceError;
use tokio::time::timeout;

use crate::device::INSTALLATION_LABEL;
use crate::{Device, Error};

/// How long the device gets to answer (one asleep on Wi-Fi never does), then to remove the app.
const ANSWERING: Duration = Duration::from_secs(30);
const REMOVING: Duration = Duration::from_secs(120);
/// After a failure part way it may still be removing the app: it's asked this often, this many times.
const LOOK_AGAIN: Duration = Duration::from_secs(3);
const LOOKS: usize = 3;

/// What became of an app asked to be uninstalled.
#[derive(Debug)]
pub enum Uninstalled {
    /// It isn't on the device any more, or wasn't.
    Gone,
    /// It's still there, and why.
    Still(Error),
    /// The device stopped answering once it had been asked: either may be so.
    Unsure(Error),
}

/// `work` within `limit`; past it, the connection counts as lost.
async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    timeout(limit, work)
        .await
        .unwrap_or_else(|_| Err(IdeviceError::NoEstablishedConnection.into()))
}

impl Device {
    /// Uninstalls `bundle_id`, its data with it. An Apple TV must already have its tunnel open.
    pub async fn uninstall(&self, bundle_id: &str) -> Uninstalled {
        let there = async || {
            let info = within(ANSWERING, self.installed_info(bundle_id)).await?;
            Ok(info.is_some())
        };
        let reached = within(ANSWERING, async {
            self.link(INSTALLATION_LABEL)?.installation_proxy().await
        });
        let mut apps = match reached.await {
            Ok(apps) => apps,
            Err(e) => return Uninstalled::Still(e),
        };
        match there().await {
            Ok(true) => {}
            Ok(false) => return Uninstalled::Gone,
            Err(e) => return Uninstalled::Still(e),
        }
        let removing = async { Ok(apps.uninstall(bundle_id, None).await?) };
        match within(REMOVING, removing).await {
            Ok(()) => Uninstalled::Gone,
            Err(e) => settled(e, LOOK_AGAIN, there).await,
        }
    }
}

/// What became of the app after a failure once the device had been asked: `there` asks whether it's still on it.
async fn settled(
    failed: Error,
    pause: Duration,
    there: impl AsyncFn() -> Result<bool, Error>,
) -> Uninstalled {
    let mut last = None;
    for look in 0..LOOKS {
        if look > 0 {
            tokio::time::sleep(pause).await;
        }
        last = there().await.ok();
        if last == Some(false) {
            return Uninstalled::Gone;
        }
    }
    match last {
        Some(_) => Uninstalled::Still(failed),
        None => Uninstalled::Unsure(failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn lost() -> Error {
        Error::Other("lost".into())
    }

    /// `answers` in turn, the last one repeated; how many were asked for.
    async fn after(answers: &[Option<bool>]) -> (Uninstalled, usize) {
        let asked = Cell::new(0);
        let there = async || {
            let answer = answers[asked.get().min(answers.len() - 1)];
            asked.set(asked.get() + 1);
            answer.ok_or_else(lost)
        };
        (settled(lost(), Duration::ZERO, there).await, asked.get())
    }

    #[tokio::test]
    async fn an_app_gone_despite_a_lost_connection_counts_as_uninstalled() {
        assert!(matches!(after(&[Some(false)]).await.0, Uninstalled::Gone));
        let slowly = after(&[None, Some(true), Some(false)]).await.0;
        assert!(matches!(slowly, Uninstalled::Gone), "{slowly:?}");
    }

    #[tokio::test]
    async fn an_app_still_there_at_the_last_look_was_kept() {
        let (kept, asked) = after(&[None, Some(true)]).await;
        assert!(matches!(kept, Uninstalled::Still(_)), "{kept:?}");
        assert_eq!(asked, LOOKS);
    }

    #[tokio::test]
    async fn a_device_that_never_answers_again_leaves_it_unsure() {
        let (unsure, _) = after(&[None]).await;
        assert!(matches!(unsure, Uninstalled::Unsure(_)), "{unsure:?}");
        let (unsure, _) = after(&[Some(true), None]).await;
        assert!(
            matches!(unsure, Uninstalled::Unsure(_)),
            "seen before it stopped answering: {unsure:?}"
        );
    }
}
