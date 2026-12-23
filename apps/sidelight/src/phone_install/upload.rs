//! An upload from the phone in slices (design, "2. The page"): started with its name and size, then sent in pieces
//! with `Content-Range`, each written where the last one ended. A dropped connection or a page sent to the
//! background asks how much has arrived and goes on from there; choosing the same file again does too. Once it's
//! all in, it's opened as an app (`files.rs`). It waits until installed, replaced, discarded, Sidelight quits or
//! 24 hours pass.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::BodyExt;
use sidelight_utils::{Package, Stage};
use tokio::io::AsyncWriteExt;

use super::files::{self, CAP, FileRefusal};

/// How long an upload waits to be installed.
pub const KEPT: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a slice may send nothing before it's let go (its phone gone, the connection left open).
#[cfg(not(test))]
const QUIET: Duration = Duration::from_secs(60);
#[cfg(test)]
const QUIET: Duration = Duration::from_secs(2);

pub struct Upload {
    pub id: String,
    /// The name it had on the phone: kept in memory only, to resume when the same file is chosen again.
    pub name: String,
    pub size: u64,
    since: Instant,
    pub state: State,
}

pub enum State {
    Receiving(Arc<Receiving>),
    Opening,
    Ready(Package),
    /// Not an app: the words why, for a page asking again after its answer was lost.
    Refused(String),
}

pub struct Receiving {
    writer: tokio::sync::Mutex<Writer>,
    received: AtomicU64,
    /// Bumped by each slice: an older slice still sending (a connection the phone left hanging) stops writing.
    turn: AtomicU64,
}

struct Writer {
    file: Option<tokio::fs::File>,
    path: PathBuf,
    stage: Option<Stage>,
}

impl Upload {
    pub fn received(&self) -> u64 {
        match &self.state {
            State::Receiving(r) => r.received.load(Ordering::SeqCst),
            State::Opening | State::Ready(_) | State::Refused(_) => self.size,
        }
    }

    pub fn ready(&self) -> Option<&Package> {
        match &self.state {
            State::Ready(package) => Some(package),
            _ => None,
        }
    }

    /// What the page is told: its ID, how much has arrived and, once it's an app, its name and version.
    pub fn facts(&self) -> serde_json::Value {
        let mut facts =
            serde_json::json!({ "id": self.id, "received": self.received(), "size": self.size });
        if let Some(package) = self.ready() {
            use sidelight_utils::PlistInfoTrait;
            facts["name"] = package.get_name().into();
            facts["version"] = package.get_version().into();
        }
        if let State::Refused(words) = &self.state {
            facts["error"] = words.as_str().into();
        }
        facts
    }
}

/// The app to install: the one waiting, if it's the one the page shows (`shown`, its ID; a page opened before an
/// update gives none). Another device may have sent its own since.
pub fn to_install<'a>(slot: &'a Option<Upload>, shown: Option<&str>) -> Option<&'a Upload> {
    let waiting = slot.as_ref().filter(|u| u.ready().is_some());
    waiting.filter(|u| shown.is_none_or(|id| id == u.id))
}

/// An upload taken out, its files removed on a thread of their own (gigabytes take a while), off the page's.
pub fn let_go(old: Option<Upload>) {
    if let Some(old) = old {
        std::thread::spawn(move || drop(old));
    }
}

/// Takes out an upload that has waited 24 hours by `now`.
pub fn expire(slot: &mut Option<Upload>, now: Instant) -> Option<Upload> {
    if !slot.as_ref().is_some_and(|u| u.since + KEPT < now) {
        return None;
    }
    log::info!("Phone install: an upload waited 24 hours and was thrown away");
    slot.take()
}

/// The upload `id` is refused for `why`, in the words given back, and its files go.
pub fn refuse(slot: &mut Option<Upload>, id: &str, why: FileRefusal) -> String {
    let words = why.words();
    if let Some(u) = slot.as_mut().filter(|u| u.id == id) {
        u.state = State::Refused(words.clone());
    }
    words
}

/// Takes out the upload `id` once it's installed (not a newer one chosen meanwhile).
pub fn installed(slot: &mut Option<Upload>, id: &str) -> Option<Upload> {
    slot.take_if(|u| u.id == id)
}

/// `POST /upload/start`: a new upload, replacing any other, or the one there when it's the same file (name and
/// size), arriving or done. `free` measures the space on the temp folder's disk, if known (blocking: the old
/// upload's files are removed first). Answers its ID and what has arrived.
pub fn start(
    slot: &mut Option<Upload>,
    name: &str,
    size: u64,
    free: impl FnOnce() -> Option<u64>,
) -> Result<(String, u64), FileRefusal> {
    if let Some(u) = slot.as_ref()
        && u.name == name
        && u.size == size
        && !matches!(u.state, State::Refused(_))
    {
        return Ok((u.id.clone(), u.received()));
    }
    let kind = files::kind(name)
        .filter(|_| size > 0)
        .ok_or(FileRefusal::NotAnApp)?;
    if size > CAP {
        return Err(FileRefusal::TooBig);
    }
    *slot = None;
    let needed = size.saturating_mul(3); // the file, the unpacked app, the signed app
    if free().is_some_and(|free| free < needed) {
        return Err(FileRefusal::NoSpace(needed));
    }
    let stage = Stage::new("phone").map_err(|_| FileRefusal::CantSave)?;
    let path = stage.path().join(format!("upload.{kind}"));
    let file = std::fs::File::create(&path).map_err(|_| FileRefusal::CantSave)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    *slot = Some(Upload {
        id: id.clone(),
        name: name.to_string(),
        size,
        since: Instant::now(),
        state: State::Receiving(Arc::new(Receiving {
            writer: tokio::sync::Mutex::new(Writer {
                file: Some(tokio::fs::File::from_std(file)),
                path,
                stage: Some(stage),
            }),
            received: AtomicU64::new(0),
            turn: AtomicU64::new(0),
        })),
    });
    Ok((id, 0))
}

/// A slice's place: `Content-Range: bytes <first>-<last>/<size>`.
pub fn range(header: &str, size: u64) -> Option<(u64, u64)> {
    let (span, total) = header.strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = span.split_once('-')?;
    let (first, last): (u64, u64) = (first.parse().ok()?, last.parse().ok()?);
    (total.parse() == Ok(size) && first <= last && last < size).then_some((first, last + 1))
}

/// How a slice went.
#[derive(Debug, PartialEq)]
pub enum Slice {
    /// Written; this much has arrived now.
    Taken(u64),
    /// Not where the last one ended (a repeat, or one after a gap): nothing written; send from here.
    Elsewhere(u64),
    /// The connection ended or another slice took over part-way: what arrived is kept; send from here.
    Cut(u64),
    /// More bytes than its range, or a range that doesn't fit the file.
    Wrong,
    /// The disk refused it.
    CantSave,
}

/// `PUT /upload/<id>`: one slice, `from..to`, written where the last one ended.
pub async fn put<B>(receiving: &Receiving, (from, to): (u64, u64), mut body: B) -> Slice
where
    B: hyper::body::Body<Data = Bytes> + Unpin,
{
    let turn = {
        let _writer = receiving.writer.lock().await; // waits for an older slice's write in progress
        let received = receiving.received.load(Ordering::SeqCst);
        if from != received {
            return Slice::Elsewhere(received);
        }
        receiving.turn.fetch_add(1, Ordering::SeqCst) + 1
    };
    let mut at = from;
    while let Ok(Some(frame)) = tokio::time::timeout(QUIET, body.frame()).await {
        let Ok(Ok(data)) = frame.map(|f| f.into_data()) else {
            break;
        };
        if at + data.len() as u64 > to {
            return Slice::Wrong;
        }
        let mut writer = receiving.writer.lock().await;
        if receiving.turn.load(Ordering::SeqCst) != turn {
            break;
        }
        let Some(file) = writer.file.as_mut() else {
            break;
        };
        if file.write_all(&data).await.is_err() {
            return Slice::CantSave;
        }
        at += data.len() as u64;
        receiving.received.store(at, Ordering::SeqCst);
    }
    if at == to {
        Slice::Taken(at)
    } else {
        Slice::Cut(receiving.received.load(Ordering::SeqCst))
    }
}

/// Once every byte is in: the file closed and opened as an app (on a blocking thread: unpacking a zip takes a
/// while). `None` if a slice still has it.
pub async fn open(receiving: &Receiving, name: String) -> Option<Result<Package, FileRefusal>> {
    let (stage, path) = {
        let mut writer = receiving.writer.lock().await;
        let mut file = writer.file.take()?;
        if file.flush().await.is_err() || file.sync_all().await.is_err() {
            return Some(Err(FileRefusal::CantSave));
        }
        (writer.stage.take()?, writer.path.clone())
    };
    let opened = tokio::task::spawn_blocking(move || files::open(stage, path, &name)).await;
    Some(opened.unwrap_or(Err(FileRefusal::NotAnApp)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone_install::files::tests::tiny_ipa;
    use futures::StreamExt;
    use http_body_util::{Full, StreamBody};
    use hyper::body::Frame;

    fn receiving(slot: &Option<Upload>) -> Arc<Receiving> {
        match &slot.as_ref().unwrap().state {
            State::Receiving(r) => r.clone(),
            _ => panic!("not receiving"),
        }
    }

    fn body(bytes: &[u8]) -> Full<Bytes> {
        Full::new(Bytes::copy_from_slice(bytes))
    }

    /// A disk that filled up part way keeps nothing of the upload, and the phone is told when it asks again.
    #[test]
    fn an_upload_that_cant_be_saved_leaves_nothing() {
        let mut slot = None;
        let (id, _) = start(&mut slot, "Game.ipa", 1_000, || None).unwrap();
        let folder = {
            let receiving = receiving(&slot);
            let writer = receiving.writer.try_lock().unwrap();
            writer.path.parent().unwrap().to_path_buf()
        };
        assert!(folder.exists());
        refuse(&mut slot, "another", FileRefusal::CantSave);
        assert!(folder.exists());
        let words = refuse(&mut slot, &id, FileRefusal::CantSave);
        assert!(!folder.exists());
        assert!(matches!(&slot.unwrap().state, State::Refused(said) if *said == words));
    }

    #[test]
    fn ranges_are_read_strictly() {
        assert_eq!(range("bytes 0-99/1000", 1000), Some((0, 100)));
        assert_eq!(range("bytes 900-999/1000", 1000), Some((900, 1000)));
        assert_eq!(range("bytes 900-1000/1000", 1000), None);
        assert_eq!(range("bytes 0-99/999", 1000), None);
        assert_eq!(range("bytes 50-10/1000", 1000), None);
        assert_eq!(range("bytes 0-99/*", 1000), None);
        assert_eq!(range("items 0-99/1000", 1000), None);
    }

    #[test]
    fn big_files_and_full_disks_are_refused_before_anything_arrives() {
        let mut slot = None;
        assert_eq!(
            start(&mut slot, "Game.ipa", CAP + 1, || None).unwrap_err(),
            FileRefusal::TooBig
        );
        assert_eq!(
            start(&mut slot, "Game.ipa", 1_000, || Some(2_999)).unwrap_err(),
            FileRefusal::NoSpace(3_000)
        );
        assert_eq!(
            start(&mut slot, "Game.pdf", 1_000, || None).unwrap_err(),
            FileRefusal::NotAnApp
        );
        assert_eq!(
            start(&mut slot, "Empty.ipa", 0, || None).unwrap_err(),
            FileRefusal::NotAnApp
        );
        assert!(slot.is_none());
        assert!(start(&mut slot, "Game.ipa", 1_000, || Some(3_000)).is_ok());
    }

    /// Another phone's app takes the place of the one a page shows: that page's Install puts neither on.
    #[test]
    fn the_app_installed_is_the_one_the_page_shows() {
        let dir = std::env::temp_dir().join(format!("sidelight-shown-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Tiny.ipa"), tiny_ipa()).unwrap();
        let mut slot = None;
        let mut sent = |name: &str| {
            start(&mut slot, name, 1_000, || None).unwrap();
            let app = Package::new(dir.join("Tiny.ipa")).unwrap();
            slot.as_mut().unwrap().state = State::Ready(app);
            slot.as_ref().unwrap().facts()["id"]
                .as_str()
                .map(String::from)
        };
        let (first, second) = (sent("A.ipa"), sent("B.ipa"));
        assert!(to_install(&slot, first.as_deref()).is_none());
        assert_eq!(to_install(&slot, second.as_deref()).unwrap().name, "B.ipa");
        assert!(to_install(&None, second.as_deref()).is_none());
        assert!(
            to_install(&slot, None).is_some(),
            "a page from before an update"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A file that turned out not to be an app says why when asked again, and choosing it again starts afresh
    /// rather than resuming something that can't be installed.
    #[test]
    fn a_refused_upload_says_why_and_starts_afresh() {
        let mut slot = None;
        let (id, _) = start(&mut slot, "Game.ipa", 1_000, || None).unwrap();
        slot.as_mut().unwrap().state = State::Refused("Not an app.".into());
        let facts = slot.as_ref().unwrap().facts();
        assert_eq!(
            (facts["error"].as_str(), facts["received"].as_u64()),
            (Some("Not an app."), Some(1_000))
        );
        let (again, from) = start(&mut slot, "Game.ipa", 1_000, || None).unwrap();
        assert_ne!(again, id);
        assert_eq!(from, 0);
    }

    /// Slices in order, a repeat, one after a gap, a cut connection resumed, a slice taken over by a newer one,
    /// the same file chosen again: the file comes out byte for byte and opens as the app.
    #[test]
    fn slices_build_the_file_whatever_happens_on_the_way() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ipa = tiny_ipa();
            let size = ipa.len() as u64;
            let third = size / 3;
            let mut slot = None;
            let (id, from) = start(&mut slot, "Tiny.ipa", size, || None).unwrap();
            assert_eq!(from, 0);
            let r = receiving(&slot);
            let a = &ipa[..third as usize];
            assert_eq!(put(&r, (0, third), body(a)).await, Slice::Taken(third));
            // The same slice again (its answer was lost): nothing written twice.
            assert_eq!(put(&r, (0, third), body(a)).await, Slice::Elsewhere(third));
            // One after a gap: refused, with where to send from.
            let gap = (2 * third, size);
            let tail = &ipa[2 * third as usize..];
            assert_eq!(put(&r, gap, body(tail)).await, Slice::Elsewhere(third));
            // A connection cut part-way: what came is kept.
            let mid = &ipa[third as usize..2 * third as usize];
            let half = mid.len() / 2;
            let cut = StreamBody::new(futures::stream::iter(vec![
                Ok::<_, std::io::Error>(Frame::data(Bytes::copy_from_slice(&mid[..half]))),
                Err(std::io::Error::other("gone")),
            ]));
            let half_at = third + half as u64;
            assert_eq!(put(&r, (third, 2 * third), cut).await, Slice::Cut(half_at));
            // The page sent to the background, then the same file chosen again: the same upload, from there.
            assert_eq!(
                start(&mut slot, "Tiny.ipa", size, || None).unwrap(),
                (id.clone(), half_at)
            );
            // A slice that hangs after its first byte is taken over by a newer one, and writes nothing more.
            let (tx, rx) =
                futures::channel::mpsc::unbounded::<Result<Frame<Bytes>, std::io::Error>>();
            let hanging = tokio::spawn({
                let r = r.clone();
                async move { put(&r, (half_at, 2 * third), StreamBody::new(rx)).await }
            });
            tx.unbounded_send(Ok(Frame::data(Bytes::copy_from_slice(&mid[half..=half]))))
                .unwrap();
            while r.received.load(Ordering::SeqCst) != half_at + 1 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let rest = &mid[half + 1..];
            assert_eq!(
                put(&r, (half_at + 1, 2 * third), body(rest)).await,
                Slice::Taken(2 * third)
            );
            tx.unbounded_send(Ok(Frame::data(Bytes::from_static(b"stale"))))
                .unwrap();
            drop(tx);
            assert_eq!(hanging.await.unwrap(), Slice::Cut(2 * third));
            assert_eq!(put(&r, gap, body(tail)).await, Slice::Taken(size));
            let package = open(&r, "Tiny.ipa".into()).await.unwrap().unwrap();
            use sidelight_utils::PlistInfoTrait;
            assert_eq!(package.get_name().as_deref(), Some("Tiny"));
            assert_eq!(std::fs::read(package.package_file()).unwrap(), ipa);
        });
    }

    /// The space a new upload needs is measured once the one it replaces is gone; a finished upload is picked up
    /// again when the same file is chosen (the page reopened after uploading), and goes once installed.
    #[test]
    fn an_upload_is_measured_picked_up_again_and_goes_once_installed() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let mut slot = None;
            start(&mut slot, "Old.ipa", 10, || None).unwrap();
            let old = receiving(&slot).writer.try_lock().unwrap().path.clone();
            start(&mut slot, "New.ipa", 10, || {
                assert!(!old.exists(), "measured before the old upload went");
                Some(30)
            })
            .unwrap();
            let ipa = tiny_ipa();
            let size = ipa.len() as u64;
            let (id, _) = start(&mut slot, "Tiny.ipa", size, || None).unwrap();
            let r = receiving(&slot);
            assert_eq!(put(&r, (0, size), body(&ipa)).await, Slice::Taken(size));
            let package = open(&r, "Tiny.ipa".into()).await.unwrap().unwrap();
            let dir = package.package_file().parent().unwrap().to_path_buf();
            slot.as_mut().unwrap().state = State::Ready(package);
            assert_eq!(
                start(&mut slot, "Tiny.ipa", size, || None).unwrap(),
                (id.clone(), size)
            );
            assert!(slot.as_ref().unwrap().ready().is_some());
            installed(&mut slot, "another");
            assert!(slot.is_some());
            installed(&mut slot, &id);
            assert!(slot.is_none() && !dir.exists());
        });
    }

    /// A slice whose phone went quiet is let go, so its upload can be replaced or expire and its disk freed.
    #[test]
    fn a_slice_gone_quiet_is_let_go() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let mut slot = None;
            start(&mut slot, "Tiny.ipa", 10, || None).unwrap();
            let r = receiving(&slot);
            let (tx, rx) =
                futures::channel::mpsc::unbounded::<Result<Frame<Bytes>, std::io::Error>>();
            tx.unbounded_send(Ok(Frame::data(Bytes::from_static(b"123"))))
                .unwrap();
            let quiet = tokio::time::timeout(QUIET * 20, put(&r, (0, 10), StreamBody::new(rx)));
            assert_eq!(quiet.await, Ok(Slice::Cut(3)));
            drop(tx);
        });
    }

    #[test]
    fn a_slice_longer_than_its_range_is_refused() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let mut slot = None;
            start(&mut slot, "Tiny.ipa", 10, || None).unwrap();
            let r = receiving(&slot);
            assert_eq!(put(&r, (0, 4), body(b"123456")).await, Slice::Wrong);
            assert_eq!(r.received.load(Ordering::SeqCst), 0);
            let chunks = futures::stream::iter([&b"12"[..], b"345", b"67"])
                .map(|c| Ok::<_, std::io::Error>(Frame::data(Bytes::from_static(c))));
            assert_eq!(put(&r, (0, 6), StreamBody::new(chunks)).await, Slice::Wrong);
            assert_eq!(r.received.load(Ordering::SeqCst), 5);
        });
    }

    #[test]
    fn an_upload_goes_after_24_hours() {
        let mut slot = None;
        start(&mut slot, "Tiny.ipa", 10, || None).unwrap();
        expire(&mut slot, Instant::now() + KEPT - Duration::from_secs(60));
        assert!(slot.is_some());
        let dir = {
            let r = receiving(&slot);
            let w = r.writer.try_lock().unwrap();
            w.path.parent().unwrap().to_path_buf()
        };
        expire(&mut slot, Instant::now() + KEPT + Duration::from_secs(1));
        assert!(slot.is_none());
        assert!(!dir.exists());
    }
}
