//! Answers that aren't JSON: an app's icon, and a signed file on its way to the disk. Both only read, so a lost one
//! changed nothing.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::{Response, StatusCode};
use tokio::io::AsyncWriteExt;

use super::{Call, Error, Kind, Result, Session, is_media, read, start};

/// No signed file is larger, whatever a server says.
const FILE_LIMIT: u64 = 4 * 1024 * 1024 * 1024;
/// A server that sends nothing for this long has gone.
const STALL: Duration = Duration::from_secs(60);

/// How much of a file is here, for a progress bar.
#[derive(Clone, Debug, Default)]
pub struct Got {
    so_far: Arc<AtomicU64>,
    whole: Arc<AtomicU64>,
}

impl Got {
    pub fn part(&self) -> f32 {
        match self.whole.load(Ordering::Relaxed) {
            0 => 0.0,
            whole => (self.so_far.load(Ordering::Relaxed) as f64 / whole as f64) as f32,
        }
    }
}

/// Why a file didn't get here whole.
#[derive(Debug)]
pub enum Cut {
    Server(Error),
    /// This computer couldn't write it.
    Disk(std::io::Error),
    /// Its size isn't one to take.
    Size,
    /// The disk hasn't the room for this many bytes.
    NoRoom(u64),
}

impl From<Error> for Cut {
    fn from(error: Error) -> Self {
        Self::Server(error)
    }
}

impl Session {
    /// The answer to `call` if it's `media`, else the refusal in it.
    async fn open(&self, call: Call, media: &'static str) -> Result<Response> {
        let access = self.access;
        let response = start(&self.origin, Some((access, &self.token)), call, media).await?;
        if response.status() == StatusCode::OK && is_media(&response, media) {
            return Ok(response);
        }
        read(response, Kind::Look, Some(access)).await?;
        Err(Error::Unreachable)
    }

    /// A small file, of `limit` bytes at the most.
    pub async fn bytes(&self, call: Call, media: &'static str, limit: usize) -> Result<Vec<u8>> {
        let mut response = self.open(call, media).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Unreachable)? {
            if chunk.len() > limit - bytes.len() {
                return Err(Error::Unreachable);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    /// Writes the answer to `file` as it comes. It's whole only if this says so.
    pub async fn download(
        &self,
        call: Call,
        file: &mut tokio::fs::File,
        got: &Got,
    ) -> std::result::Result<(), Cut> {
        let mut response = self.open(call, "application/octet-stream").await?;
        // Its size is said first, or a file cut short couldn't be told from a whole one.
        let whole = response.content_length().ok_or(Cut::Size)?;
        if whole == 0 || whole > FILE_LIMIT {
            return Err(Cut::Size);
        }
        let room = sidelight_utils::free_space_at(&sidelight_utils::work_dir());
        if room.is_some_and(|room| room < whole) {
            return Err(Cut::NoRoom(whole));
        }
        got.whole.store(whole, Ordering::Relaxed);
        let mut so_far = 0;
        loop {
            let chunk = tokio::time::timeout(STALL, response.chunk()).await;
            let Ok(Ok(chunk)) = chunk else {
                return Err(Error::Unreachable.into());
            };
            let Some(chunk) = chunk else { break };
            so_far += chunk.len() as u64;
            if so_far > whole {
                return Err(Cut::Size);
            }
            file.write_all(&chunk).await.map_err(Cut::Disk)?;
            got.so_far.store(so_far, Ordering::Relaxed);
        }
        if so_far != whole {
            return Err(Error::Unreachable.into());
        }
        file.flush().await.map_err(Cut::Disk)?;
        file.sync_all().await.map_err(Cut::Disk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::api;
    use crate::server::stand_in::{self, Reply, refusal, serve};
    use crate::server::{Access, Linked, Mode};

    fn unlocked(origin: crate::server::Origin) -> Linked {
        let mut linked = stand_in::linked(origin, Mode::Token);
        linked.unlock(stand_in::management(5));
        linked
    }

    #[tokio::test]
    async fn an_icon_is_a_small_png_or_nothing() {
        let icon = |reply| async {
            let (origin, serving) = serve(vec![reply]).await;
            let icon = api::icon(&stand_in::linked(origin, Mode::Token), "a1").await;
            serving.await.unwrap();
            icon
        };
        assert_eq!(
            icon(Reply::File("image/png", vec![7; 256 * 1024])).await,
            Ok(vec![7; 256 * 1024])
        );
        let large = Reply::File("image/png", vec![7; 256 * 1024 + 1]);
        assert_eq!(icon(large).await, Err(Error::Unreachable));
        let page = Reply::File("text/html", vec![7; 10]);
        assert_eq!(icon(page).await, Err(Error::Unreachable));
        let none = icon(refusal(404, "no_icon")).await.unwrap_err();
        assert_eq!(none.code(), Some("no_icon"));
        let ended = icon(refusal(401, "unauthorized")).await;
        assert_eq!(ended, Err(Error::Ended(Access::Everyday)));
    }

    #[tokio::test]
    async fn a_signed_file_is_whole_or_refused() {
        let folder = stand_in::folder("download");
        let path = folder.join("signed.ipa");
        let take = |reply| async {
            let (origin, serving) = serve(vec![reply]).await;
            let mut file = tokio::fs::File::create(&path).await.unwrap();
            let got = Got::default();
            let done = api::exported(&unlocked(origin), "op", &mut file, &got).await;
            let asked = serving.await.unwrap();
            assert_eq!(asked[0].line, "GET /api/v1/operations/op/ipa");
            let manage = stand_in::token(stand_in::MANAGE);
            assert_eq!(asked[0].bearer.as_deref(), Some(manage.0.as_str()));
            (done, got.part())
        };
        let bytes: Vec<u8> = (0..300_000_u32).map(|n| n as u8).collect();
        let (done, part) = take(Reply::File("application/octet-stream", bytes.clone())).await;
        assert!(done.is_ok() && part == 1.0);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);

        let head =
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/octet-stream\r\n";
        let cut = Reply::Raw(format!("{head}Content-Length: 10\r\n\r\nshort"));
        let cut = take(cut).await.0;
        assert!(matches!(cut, Err(Cut::Server(Error::Unreachable))));
        let endless = Reply::Raw(format!("{head}\r\nno size"));
        assert!(matches!(take(endless).await.0, Err(Cut::Size)));
        let huge = Reply::Raw(format!("{head}Content-Length: 5000000000\r\n\r\n"));
        assert!(matches!(take(huge).await.0, Err(Cut::Size)));
        let gone = take(refusal(404, "not_found")).await.0;
        assert!(matches!(gone, Err(Cut::Server(error)) if error.code() == Some("not_found")));

        // Locked, nothing is asked at all.
        let (origin, serving) = serve(vec![]).await;
        let linked = stand_in::linked(origin, Mode::Token);
        let mut file = tokio::fs::File::create(&path).await.unwrap();
        let done = api::exported(&linked, "op", &mut file, &Got::default()).await;
        assert!(matches!(done, Err(Cut::Server(Error::ManageRequired))));
        assert!(serving.await.unwrap().is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
