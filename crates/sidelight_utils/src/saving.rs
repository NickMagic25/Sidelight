//! Big files copied: saved where a person chose, whole or not at all, and an app copied in to be opened.
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};
use std::{fs, io};

use crate::{Error, Unfinished, ensure_room, free_space_at, room_to_copy};

/// Copies `file` to `chosen`, in place of a file already there once the whole of it is on that disk.
/// `told` hears the bytes copied so far.
pub fn save_file(file: &Path, chosen: &Path, told: impl FnMut(u64)) -> Result<(), Error> {
    save_with(copies(), file, chosen, told)
}

fn save_with(
    copies: &Copies,
    file: &Path,
    chosen: &Path,
    mut told: impl FnMut(u64),
) -> Result<(), Error> {
    let _copying = copies.begin();
    put(file, chosen, |from, to| {
        copies.copy(from, to, |copied| {
            told(copied);
            true
        })
    })
}

/// The big copies under way outside this program's own work: they stop when it quits, which waits while each removes
/// its part.
pub(crate) struct Copies {
    under_way: AtomicUsize,
    stopping: AtomicBool,
    waited: AtomicBool,
}

static COPIES: Copies = Copies::new();

/// This program's. They're stopped as it ends too: macOS ends it itself for Quit in the Dock. (Windows runs nothing
/// then, so Quit calls `stop_copies`.)
pub(crate) fn copies() -> &'static Copies {
    #[cfg(unix)]
    {
        extern "C" fn ending() {
            stop_copies();
        }
        static ASKED: std::sync::Once = std::sync::Once::new();
        ASKED.call_once(|| {
            // SAFETY: a function that takes nothing and never unwinds.
            unsafe { libc::atexit(ending) };
            signals::catch();
        });
    }
    &COPIES
}

/// A log-out or shutdown, a closed terminal and Ctrl+C end a program by a signal, which runs nothing of it: the copies
/// are stopped first, and the last to go ends it by that same signal. With none under way it ends at once.
#[cfg(unix)]
mod signals {
    use super::{COPIES, LONGEST, SeqCst};
    use std::sync::atomic::AtomicI32;

    static TOLD: AtomicI32 = AtomicI32::new(0);

    pub(super) fn catch() {
        for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            // SAFETY: `told` only does what a signal's handler may. One the starter had ignored (nohup) stays so.
            unsafe {
                let mut now: libc::sigaction = std::mem::zeroed();
                libc::sigaction(signal, std::ptr::null(), &mut now);
                if now.sa_sigaction == libc::SIG_DFL {
                    now.sa_sigaction = told as extern "C" fn(libc::c_int) as usize;
                    now.sa_flags = libc::SA_RESTART;
                    if signal == libc::SIGINT {
                        now.sa_flags |= libc::SA_RESETHAND; // a second Ctrl+C ends it at once
                    }
                    libc::sigaction(signal, &now, std::ptr::null_mut());
                }
            }
        }
    }

    /// Runs in the middle of anything: atomics, `alarm`, `signal` and `raise` only.
    extern "C" fn told(signal: libc::c_int) {
        if TOLD.swap(signal, SeqCst) == 0 {
            // SAFETY: only a timer, whose own signal ends the program.
            unsafe { libc::alarm(LONGEST.as_secs() as libc::c_uint) };
        }
        COPIES.stopping.store(true, SeqCst);
        end_if_told();
    }

    pub(super) fn end_if_told() {
        let signal = TOLD.load(SeqCst);
        if signal != 0 && COPIES.under_way.load(SeqCst) == 0 {
            // SAFETY: with its handler off, it ends the program.
            unsafe {
                libc::signal(signal, libc::SIG_DFL);
                libc::raise(signal);
            }
        }
    }
}

const LONGEST: Duration = Duration::from_secs(10);

/// Before the program ends: stops its big copies, and waits (10 seconds at most) until each has removed its part.
pub fn stop_copies() {
    copies().stop();
}

/// Held by work that can't stop half-way (an uninstall): the program waits for it too, however it's ended.
pub fn let_end() -> impl Sized + Send {
    copies().begin()
}

pub(crate) struct Copying<'a>(&'a Copies);

impl Copies {
    pub(crate) const fn new() -> Self {
        Self {
            under_way: AtomicUsize::new(0),
            stopping: AtomicBool::new(false),
            waited: AtomicBool::new(false),
        }
    }

    /// Held by a copy until any part of it is removed.
    pub(crate) fn begin(&self) -> Copying<'_> {
        self.under_way.fetch_add(1, SeqCst);
        Copying(self)
    }

    /// `copy_told`, stopped by quitting too.
    pub(crate) fn copy(
        &self,
        file: &Path,
        to: &Path,
        mut going: impl FnMut(u64) -> bool,
    ) -> io::Result<()> {
        let stopping = || self.stopping.load(SeqCst);
        if stopping() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        copy_told(file, to, |copied| !stopping() && going(copied))
    }

    fn stop(&self) {
        self.stopping.store(true, SeqCst);
        if self.waited.swap(true, SeqCst) {
            return; // waited for already
        }
        let asked = Instant::now();
        while self.under_way.load(SeqCst) > 0 && asked.elapsed() < LONGEST {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Copying<'_> {
    fn drop(&mut self) {
        self.0.under_way.fetch_sub(1, SeqCst);
        #[cfg(unix)]
        signals::end_if_told();
    }
}

/// Copies `file` to `to` once the whole of it is known to fit; one that runs out of room all the same leaves nothing.
pub fn copy_file(file: &Path, to: &Path) -> Result<(), Error> {
    let size = fs::metadata(file)?.len();
    let folder = to.parent().unwrap_or(Path::new("."));
    ensure_room(&[(folder, room_to_copy(file, folder, size))])?;
    let part = Unfinished::beside(to);
    let copied = copies().copy(file, part.path(), |_| true);
    let copied = copied.and_then(|()| part.becomes(to));
    copied.map_err(|e| Error::from(e).or_no_room(size))
}

fn put(
    file: &Path,
    chosen: &Path,
    copy: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> Result<(), Error> {
    let size = fs::metadata(file)?.len();
    let chosen = fs::canonicalize(chosen).unwrap_or_else(|_| chosen.into()); // a link stays a link
    let named = chosen.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = named.unwrap_or(Path::new("."));
    if size > u64::from(u32::MAX) && is_fat(folder) {
        return Err(Error::TooBigForDrive);
    }
    // The old file stays until the new one is whole: with room for one of them, it's the old one that's in the way.
    let old = fs::metadata(&chosen).map_or(0, |m| m.len());
    let no_room = || match free_space_at(folder) {
        Some(free) if free < size && free.saturating_add(old) >= size => {
            Error::NoRoomBesideOld(size)
        }
        _ => Error::NoRoomToSave(size),
    };
    if ensure_room(&[(folder, room_to_copy(file, folder, size))]).is_err() {
        return Err(no_room());
    }
    let part = Unfinished::beside(&chosen);
    let copied = copy(file, part.path()).and_then(|()| part.becomes(&chosen));
    copied.map_err(|e| match e.kind() {
        io::ErrorKind::StorageFull => no_room(),
        io::ErrorKind::FileTooLarge => Error::TooBigForDrive,
        _ => e.into(),
    })
}

/// Whether the disk holding `dir` is FAT32 or FAT16, whose files stop at 4 GB.
fn is_fat(dir: &Path) -> bool {
    #[cfg(target_os = "macos")]
    return crate::stage::statfs(dir)
        .is_some_and(|disk| disk.f_fstypename.map(|c| c as u8).starts_with(b"msdos\0"));
    #[cfg(target_os = "linux")]
    return crate::stage::statfs(dir).is_some_and(|disk| disk.f_type == libc::MSDOS_SUPER_MAGIC);
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
        let Some(drive) = dir.components().next() else {
            return false;
        };
        let root = drive.as_os_str().encode_wide().chain([u16::from(b'\\'), 0]);
        let (root, mut kind) = (root.collect::<Vec<u16>>(), [0u16; 32]);
        // SAFETY: a NUL-ended path and a buffer with its length; what isn't asked for is null.
        let read = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                kind.as_mut_ptr(),
                kind.len() as u32,
            )
        };
        read != 0 && String::from_utf16_lossy(&kind).starts_with("FAT")
    }
}

/// Copies `file` to `to`, telling `going` the bytes copied so far; when that says false, it stops with
/// `Interrupted`. The copy is ours to change, whatever the original's marks. A disk that can share a file's blocks
/// makes the copy at once.
pub(crate) fn copy_told(
    file: &Path,
    to: &Path,
    mut going: impl FnMut(u64) -> bool,
) -> io::Result<()> {
    /// Under a second for a slow USB stick: a log-out ends whatever hasn't stopped within a few.
    const PIECE: u64 = 4 << 20;
    // A Mac shares them for a whole file only; Linux does a piece at a time, inside `io::copy`.
    if (to.parent()).is_some_and(|folder| room_to_copy(file, folder, 1) == 0) {
        fs::copy(file, to)?;
        return crate::make_ours(to); // it has the original's marks
    }
    let (from, to) = (fs::File::open(file)?, fs::File::create(to)?);
    let mut to = io::BufWriter::with_capacity(1 << 20, to);
    let mut copied = 0;
    loop {
        let piece = io::copy(&mut (&from).take(PIECE), &mut to)?;
        copied += piece;
        if piece == 0 {
            return to.flush();
        }
        if !going(copied) {
            return Err(io::ErrorKind::Interrupted.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Stage, stage::room::Room};

    /// A new file saved over an older one in a folder of its own, by a copy that writes half and stops with `why`.
    fn cut_short(why: io::ErrorKind) -> Error {
        let dir = Stage::new("test").unwrap();
        let (file, chosen) = (dir.path().join("new"), dir.path().join("Game.ipa"));
        fs::write(&file, b"the new one").unwrap();
        fs::write(&chosen, b"the old one").unwrap();
        let before = fs::read_dir(dir.path()).unwrap().count();
        let failed = put(&file, &chosen, |_, to| {
            fs::write(to, b"the n")?;
            Err(why.into())
        });
        assert_eq!(fs::read(&chosen).unwrap(), b"the old one");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), before);
        failed.unwrap_err()
    }

    #[test]
    fn a_save_cut_short_leaves_no_part_and_keeps_the_old_file() {
        let full = cut_short(io::ErrorKind::StorageFull);
        assert!(matches!(full, Error::NoRoomToSave(11)), "{full:?}");
        let big = cut_short(io::ErrorKind::FileTooLarge);
        assert!(matches!(big, Error::TooBigForDrive), "{big:?}");
        let other = cut_short(io::ErrorKind::PermissionDenied);
        assert!(matches!(other, Error::Io(_)), "{other:?}");
    }

    /// Quitting while a file is saved: it stops, with no part left and the older file whole.
    #[test]
    fn a_save_stops_for_a_quit_which_waits_for_it() {
        let dir = Stage::new("test").unwrap();
        let (file, chosen) = (dir.path().join("new"), dir.path().join("Game.ipa"));
        fs::write(&file, b"the new one").unwrap();
        fs::write(&chosen, b"the old one").unwrap();
        let before = fs::read_dir(dir.path()).unwrap().count();
        let copies = Copies::new();
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let (copying, done) = (copies.begin(), &done);
            scope.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(200));
                done.store(true, SeqCst);
                drop(copying);
            });
            copies.stop();
            assert!(done.load(SeqCst), "it didn't wait");
        });
        let _disk = Room::only(1_000); // copied piece by piece
        let stopped = save_with(&copies, &file, &chosen, |_| ());
        assert!(
            matches!(&stopped, Err(Error::Io(e)) if e.kind() == io::ErrorKind::Interrupted),
            "{stopped:?}"
        );
        assert_eq!(fs::read(&chosen).unwrap(), b"the old one");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), before);
    }

    fn part(dir: &Path) -> bool {
        let mut files = fs::read_dir(dir).unwrap().flatten();
        files.any(|f| f.file_name().to_string_lossy().ends_with(".part"))
    }

    /// However the program ends by itself (macOS ends it for Quit in the Dock): run again as one that saves and ends.
    #[test]
    fn a_program_ending_mid_save_leaves_no_part() {
        let dir = Stage::new("test").unwrap();
        let ended = ended_mid_save(&dir, "0");
        assert!(ended.success(), "{ended}");
        assert!(!part(dir.path()), "a part is left");
        assert!(!dir.path().join("Game.ipa").exists());
    }

    /// A log-out, a shutdown, a closed terminal, Ctrl+C: ended by that signal still, as its starter expects.
    #[cfg(unix)]
    #[test]
    fn a_program_ended_by_a_signal_mid_save_leaves_no_part() {
        use std::os::unix::process::ExitStatusExt;
        for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            let dir = Stage::new("test").unwrap();
            let ended = ended_mid_save(&dir, &signal.to_string());
            assert_eq!(ended.signal(), Some(signal), "{ended}");
            assert!(!part(dir.path()), "a part is left by signal {signal}");
            assert!(!dir.path().join("Game.ipa").exists());
        }
    }

    /// Quit in the Dock, and a log-out: run again as one that does such work and is ended in the middle of it.
    #[test]
    fn work_let_end_is_done_before_the_program_is() {
        const WORKS_IN: &str = "SIDELIGHT_TEST_WORKS_IN";
        let name = "saving::tests::work_let_end_is_done_before_the_program_is";
        if let Some(done) = std::env::var_os(WORKS_IN) {
            #[cfg(unix)]
            // SAFETY: this program itself; a test run may ignore the signal (nohup).
            unsafe {
                libc::signal(libc::SIGTERM, libc::SIG_DFL)
            };
            let working = let_end();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                fs::write(done, b"").unwrap();
                drop(working);
            });
            if cfg!(windows) {
                stop_copies(); // as Quit does: nothing is run there as a program ends
            }
            #[cfg(unix)]
            if std::env::var(ENDED_BY).is_ok() {
                // SAFETY: this program itself, as its desktop would.
                unsafe { libc::raise(libc::SIGTERM) };
                std::thread::sleep(Duration::from_secs(30)); // ended long before
            }
            std::process::exit(0);
        }
        for by_signal in [false, true] {
            let dir = Stage::new("test").unwrap();
            let done = dir.path().join("done");
            let mut again = std::process::Command::new(std::env::current_exe().unwrap());
            again.args(["--exact", name]).env(WORKS_IN, &done);
            if by_signal {
                again.env(ENDED_BY, "1");
            }
            let ended = again.output().unwrap().status;
            assert!(done.exists(), "not waited for: {ended}");
        }
    }

    /// zsh passes a closed terminal's signal on as well, so two come.
    #[cfg(unix)]
    #[test]
    fn a_second_signal_waits_too_and_neither_for_ever() {
        use std::os::unix::process::ExitStatusExt;
        const HOLDS: &str = "SIDELIGHT_TEST_HOLDS";
        if std::env::var_os(HOLDS).is_some() {
            // SAFETY: this program itself; a test run may ignore the signal (nohup).
            unsafe { libc::signal(libc::SIGHUP, libc::SIG_DFL) };
            let _never_ends = copies().begin();
            unsafe { libc::raise(libc::SIGHUP) };
            unsafe { libc::raise(libc::SIGHUP) };
            std::thread::sleep(Duration::from_secs(30));
            std::process::exit(0);
        }
        let asked = Instant::now();
        let name = "saving::tests::a_second_signal_waits_too_and_neither_for_ever";
        let ended = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(HOLDS, "1")
            .output()
            .unwrap()
            .status;
        assert_eq!(ended.signal(), Some(libc::SIGALRM), "{ended}");
        assert!(asked.elapsed() > Duration::from_secs(9), "not waited for");
    }

    /// A log-out takes the screen as well, so the program ends by itself just after the signal.
    #[test]
    fn an_ending_just_after_the_signal_waits_too() {
        let copies = Copies::new();
        let copying = copies.begin();
        copies.stopping.store(true, SeqCst); // the signal
        std::thread::scope(|threads| {
            threads.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                drop(copying);
            });
            copies.stop();
            assert_eq!(copies.under_way.load(SeqCst), 0, "not waited for");
        });
    }

    /// Nothing of a program runs as it's killed or crashes, or the power goes: the next start has its note.
    #[cfg(unix)]
    #[test]
    fn a_part_a_killed_program_left_goes_at_the_next_start() {
        let dir = Stage::new("test").unwrap();
        ended_mid_save(&dir, &libc::SIGKILL.to_string());
        assert!(part(dir.path()), "it wasn't killed mid-save");
        let data = fs::canonicalize(dir.path().join("data")).unwrap();
        crate::unfinished::remove_noted_in(&data);
        assert!(!part(dir.path()), "a part is left");
    }

    /// This test program run again as one that saves a big file in `dir` and ends half-way: by itself, or by a signal.
    fn ended_mid_save(dir: &Stage, by: &str) -> std::process::ExitStatus {
        let file = fs::File::create(dir.path().join("new")).unwrap();
        // Never saved whole. Windows sets all of it aside.
        let size = if cfg!(windows) { 400 } else { 4_000 };
        file.set_len(size * 1_000_000).unwrap();
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "saving::tests::saves_and_ends"])
            .envs([(SAVES_IN, dir.path().as_os_str()), (ENDED_BY, by.as_ref())])
            .output()
            .unwrap()
            .status
    }

    const SAVES_IN: &str = "SIDELIGHT_TEST_SAVES_IN";
    const ENDED_BY: &str = "SIDELIGHT_TEST_ENDED_BY";

    /// Does nothing by itself: what `ended_mid_save` runs.
    #[test]
    fn saves_and_ends() {
        if let Some(dir) = std::env::var_os(SAVES_IN) {
            let dir = std::path::PathBuf::from(dir);
            let (file, chosen) = (dir.join("new"), dir.join("Game.ipa"));
            #[cfg(unix)]
            for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
                // SAFETY: this program itself; nohup may have it ignored.
                unsafe { libc::signal(signal, libc::SIG_DFL) };
            }
            fs::create_dir(dir.join("data")).unwrap();
            crate::note_unfinished_in(&dir.join("data"));
            std::thread::spawn(move || {
                let _disk = Room::only(u64::MAX);
                save_file(&file, &chosen, |_| ())
            });
            let begun = std::time::Instant::now();
            while !part(&dir) && !dir.join("Game.ipa").exists() {
                assert!(begun.elapsed().as_secs() < 30, "nothing is saved");
                std::thread::yield_now();
            }
            if cfg!(windows) {
                stop_copies(); // as Quit does: nothing is run there as a program ends
            }
            #[cfg(unix)]
            {
                let signal = std::env::var(ENDED_BY).unwrap().parse().unwrap();
                // SAFETY: this program itself, as its desktop or terminal would; 0 is none.
                unsafe { libc::kill(libc::getpid(), signal) };
                if signal != 0 {
                    std::thread::sleep(Duration::from_secs(30)); // ended long before
                }
            }
            std::process::exit(0);
        }
    }

    /// The old file stays until the new one is whole, so a drive with room for one is told as that.
    #[test]
    fn a_drive_with_room_for_one_of_two_says_to_delete_the_old() {
        let dir = Stage::new("test").unwrap();
        let (file, chosen) = (dir.path().join("new"), dir.path().join("Game.ipa"));
        fs::write(&file, b"the new one").unwrap();
        let _disk = Room::only(6);
        let refused = |old: &[u8]| {
            fs::write(&chosen, old).unwrap();
            save_file(&file, &chosen, |_| ()).unwrap_err()
        };
        assert!(matches!(refused(b"12345"), Error::NoRoomBesideOld(11)));
        assert!(matches!(refused(b"1234"), Error::NoRoomToSave(11)));
        fs::write(&chosen, b"12345").unwrap();
        let _disk = Room::only(11);
        let filled_since = put(&file, &chosen, |_, _| {
            std::mem::forget(Room::only(6)); // something else took the room
            Err(io::ErrorKind::StorageFull.into())
        });
        assert!(matches!(filled_since, Err(Error::NoRoomBesideOld(11))));
    }

    /// On one disk too: only a Mac's copy takes no room there.
    #[test]
    fn nothing_is_copied_or_saved_where_the_whole_file_doesnt_fit() {
        let dir = Stage::new("test").unwrap();
        let (file, to) = (dir.path().join("new"), dir.path().join("Game.ipa"));
        fs::write(&file, b"the new one").unwrap();
        let _disk = Room::only(10);
        let saved = put(&file, &to, |_, _| panic!("begun with no room"));
        assert!(matches!(saved, Err(Error::NoRoomToSave(11))), "{saved:?}");
        let copied = copy_file(&file, &to);
        assert!(matches!(copied, Err(Error::NoRoom(11))), "{copied:?}");
        assert!(!to.exists());
        let _disk = Room::only(11);
        copy_file(&file, &to).unwrap();
        save_file(&file, &to, |_| ()).unwrap();
    }

    #[tokio::test]
    async fn a_folder_that_doesnt_fit_whole_isnt_begun() {
        let dir = Stage::new("test").unwrap();
        let (from, to) = (dir.path().join("A.app"), dir.path().join("kept"));
        fs::create_dir_all(from.join("Inside")).unwrap();
        fs::write(from.join("A"), b"123456").unwrap();
        fs::write(from.join("Inside/B"), b"123456").unwrap();
        let _disk = Room::only(11);
        let copied = crate::copy_dir_recursively(&from, &to).await;
        assert!(matches!(copied, Err(Error::NoRoom(12))), "{copied:?}");
        assert_eq!(crate::folder_bytes(&to), 0);
        let _disk = Room::only(12);
        crate::copy_dir_recursively(&from, &to).await.unwrap();
        assert_eq!(crate::folder_bytes(&to), 12);
    }

    /// A link isn't sent to a device, so an app holding one would lack a file its signature lists.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_copied_folders_links_are_what_they_point_at() {
        use std::os::unix::fs::symlink;
        let dir = Stage::new("test").unwrap();
        let (from, to) = (dir.path().join("F.framework"), dir.path().join("copy"));
        fs::create_dir_all(from.join("Versions/A")).unwrap();
        fs::write(from.join("Versions/A/F"), b"framework").unwrap();
        fs::write(dir.path().join("private"), b"outside it").unwrap();
        symlink("Versions/Current/F", from.join("F")).unwrap();
        symlink("A", from.join("Versions/Current")).unwrap();
        symlink("../private", from.join("Out")).unwrap();
        symlink(".", from.join("Loop")).unwrap();
        for _ in 0..2 {
            crate::copy_dir_recursively(&from, &to).await.unwrap(); // over the one there, the second time
            for name in ["F", "Versions/Current/F", "Versions/A/F"] {
                assert!(!to.join(name).is_symlink(), "{name}");
                assert_eq!(fs::read(to.join(name)).unwrap(), b"framework", "{name}");
            }
            assert!(!to.join("Versions/Current").is_symlink());
            assert!(!to.join("Out").exists() && !to.join("Loop").exists());
        }
    }

    /// Auto Refresh's copy of an app is outside the work folders, so nothing else would ever remove part of one.
    #[tokio::test]
    async fn a_folder_s_copy_stops_for_a_quit_and_leaves_nothing() {
        static QUITTING: Copies = Copies::new();
        let dir = Stage::new("test").unwrap();
        let (from, to) = (dir.path().join("A.app"), dir.path().join("kept"));
        fs::create_dir_all(from.join("Inside")).unwrap();
        fs::write(from.join("Inside/B"), b"123456").unwrap();
        QUITTING.stop();
        let stopped = crate::copy_dir_with(&QUITTING, &from, &to).await;
        assert!(
            matches!(&stopped, Err(Error::Io(e)) if e.kind() == io::ErrorKind::Interrupted),
            "{stopped:?}"
        );
        assert!(!to.exists());
        // A folder there before is never removed.
        fs::create_dir(&to).unwrap();
        crate::copy_dir_with(&QUITTING, &from, &to)
            .await
            .unwrap_err();
        assert!(to.exists());
    }

    #[test]
    fn a_save_tells_how_far_it_is() {
        let dir = Stage::new("test").unwrap();
        let (file, chosen) = (dir.path().join("new"), dir.path().join("Game.ipa"));
        let size = 10 << 20;
        fs::File::create(&file).unwrap().set_len(size).unwrap();
        let _disk = Room::only(u64::MAX);
        let mut told = Vec::new();
        save_file(&file, &chosen, |saved| told.push(saved)).unwrap();
        assert_eq!(told, [4 << 20, 8 << 20, size]);
    }

    #[test]
    fn a_save_replaces_the_old_file() {
        let dir = Stage::new("test").unwrap();
        let (file, chosen) = (dir.path().join("new"), dir.path().join("Game.ipa"));
        fs::write(&file, b"the new one").unwrap();
        fs::write(&chosen, b"the old one").unwrap();
        save_file(&file, &chosen, |_| ()).unwrap();
        assert_eq!(fs::read(&chosen).unwrap(), b"the new one");
        assert!(file.exists());
    }

    #[test]
    fn a_copy_tells_how_far_it_is_and_stops_when_told() {
        let dir = Stage::new("test").unwrap();
        let (file, to) = (dir.path().join("a"), dir.path().join("b"));
        let bytes: Vec<u8> = (0..10u32 << 18).flat_map(u32::to_le_bytes).collect();
        fs::write(&file, &bytes).unwrap();
        let mut told = Vec::new();
        copy_told(&file, &to, |copied| {
            told.push(copied);
            true
        })
        .unwrap();
        assert!(fs::read(&to).unwrap() == bytes, "the copy is the same");
        if !cfg!(target_os = "macos") {
            assert_eq!(told, [4 << 20, 8 << 20, 10 << 20]);
            let stopped = copy_told(&file, &to, |_| false).unwrap_err();
            assert_eq!(stopped.kind(), io::ErrorKind::Interrupted);
        }
    }

    /// What `work` finds on a drive of `size` formatted as `kind`.
    #[cfg(target_os = "macos")]
    fn on_a_drive<T>(kind: &str, size: &str, work: impl FnOnce(&Path) -> T) -> T {
        let run = |args: &[&str]| {
            let done = std::process::Command::new("hdiutil").args(args).output();
            assert!(done.unwrap().status.success(), "hdiutil {args:?}");
        };
        let dir = Stage::new("test").unwrap();
        let (image, at) = (dir.path().join("d.dmg"), dir.path().join("at"));
        let (image, mount) = (image.to_str().unwrap(), at.to_str().unwrap());
        fs::create_dir(&at).unwrap();
        run(&[
            "create", "-size", size, "-fs", kind, "-volname", "TEST", "-type", "SPARSE", image,
        ]);
        let image = format!("{image}.sparseimage");
        run(&["attach", "-nobrowse", "-mountpoint", mount, &image]);
        let found = work(&at);
        run(&["detach", mount]);
        found
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "mounts disk images"]
    fn a_real_small_or_fat32_drive_is_told_before_anything_is_written() {
        let dir = Stage::new("test").unwrap();
        let file = dir.path().join("Game.ipa");
        let sized = |size| fs::File::create(&file).unwrap().set_len(size).unwrap();
        sized(50_000_000);
        on_a_drive("APFS", "60m", |drive| {
            let (mut told, to) = (0, drive.join("copied"));
            let stopped = copy_told(&file, &to, |copied| {
                told = copied;
                copied < 20_000_000
            });
            assert_eq!(told, 32 << 20, "{stopped:?}");
            fs::remove_file(to).unwrap();
        });
        on_a_drive("APFS", "20m", |drive| {
            let full = save_file(&file, &drive.join("Game.ipa"), |_| ());
            assert!(
                matches!(full, Err(Error::NoRoomToSave(50_000_000))),
                "{full:?}"
            );
            assert!(!drive.join("Game.ipa").exists());
        });
        sized(u64::from(u32::MAX) + 1);
        on_a_drive("MS-DOS FAT32", "8g", |drive| {
            let big = save_file(&file, &drive.join("Game.ipa"), |_| ());
            assert!(matches!(big, Err(Error::TooBigForDrive)), "{big:?}");
            assert!(!drive.join("Game.ipa").exists());
        });
    }
}
