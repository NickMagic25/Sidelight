//! What is being made outside the work folders, where it stays: never left half-made, however the program ends.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::{fs, io};

use uuid::Uuid;

use crate::saving::{Copying, copies};

/// Sidelight's data folder, whose `unfinished` folder has a note of each while it's made. A crash, a kill or a power
/// cut runs nothing of the program: a later start removes what the notes name.
static DATA: OnceLock<PathBuf> = OnceLock::new();
const NOTES: &str = "unfinished";

/// Has what is being made noted in `data`, Sidelight's data folder; said as the program starts.
pub fn note_unfinished_in(data: &Path) {
    let _ = DATA.set(fs::canonicalize(data).unwrap_or_else(|_| data.into()));
}

/// A file or folder being made, under a name nothing else ever has. Removed when dropped, unless it is whole by then;
/// a program told to end waits for that.
pub struct Unfinished {
    path: PathBuf,
    /// The disk it's on, if that can be read.
    disk: Option<u64>,
    whole: bool,
    note: Option<(PathBuf, fs::File)>,
    /// Let go last: the program may end there.
    _copying: Copying<'static>,
}

impl Unfinished {
    /// A file to be `to`, on its disk: `.sidelight-<id>.part` beside it.
    pub fn beside(to: &Path) -> Self {
        Self::at(&to.with_file_name(format!(".sidelight-{}.part", Uuid::new_v4().simple())))
    }

    /// One made under the name it keeps, which has an ID of its own.
    pub fn at(path: &Path) -> Self {
        Self::noted_in(DATA.get().map(PathBuf::as_path), path)
    }

    fn noted_in(data: Option<&Path>, path: &Path) -> Self {
        let _copying = copies().begin();
        let note = data.map(|data| note(data, path)).transpose();
        Self {
            path: path.into(),
            disk: disk(path),
            whole: false,
            note: note.unwrap_or_else(|e| {
                log::warn!("No note of what is being made: {e}");
                None
            }),
            _copying,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// It stays, under the name it has.
    pub fn whole(mut self) {
        self.whole = true;
    }

    /// It stays, as `to`, in place of a file already there.
    pub fn becomes(self, to: &Path) -> io::Result<()> {
        fs::rename(&self.path, to)?;
        self.whole();
        Ok(())
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let gone = self.whole
            || match remove(&self.path) {
                // Never begun; else its drive is out, though the folder it goes on can still be there.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    self.disk.is_some() && disk(&self.path) == self.disk
                }
                removed => removed.is_ok(),
            };
        if let Some((note, file)) = self.note.take().filter(|_| gone) {
            forget(&note, file);
        }
    }
}

/// The disk now holding `path`'s folder. (On Windows a drive's folder doesn't open without it: any will do.)
fn disk(path: &Path) -> Option<u64> {
    let folder = fs::metadata(folder(path)).ok()?;
    #[cfg(unix)]
    return Some(std::os::unix::fs::MetadataExt::dev(&folder));
    #[cfg(windows)]
    return folder.is_dir().then_some(0);
}

fn folder(path: &Path) -> &Path {
    let named = path.parent().filter(|p| !p.as_os_str().is_empty());
    named.unwrap_or(Path::new("."))
}

/// Emptied before the lock goes: a sweep that already has it open would take what is whole by now for a leftover.
fn forget(note: &Path, file: fs::File) {
    let emptied = file.set_len(0).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = fs::remove_file(note) {
        log::warn!("The note of what was made is left, emptied {emptied:?}: {e}");
    }
}

/// Writes that `path` is being made, on the disk before it is begun, and locked until it is done.
fn note(data: &Path, path: &Path) -> io::Result<(PathBuf, fs::File)> {
    use io::Write;
    let whole = fs::canonicalize(folder(path))?;
    let whole = whole.join(path.file_name().unwrap_or_default());
    let text = whole.to_str().filter(|text| !text.contains('\n'));
    let (Some(text), true) = (text, ours(data, &whole)) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let notes = data.join(NOTES);
    fs::create_dir_all(&notes)?;
    let note = notes.join(Uuid::new_v4().simple().to_string());
    let mut file = fs::File::create_new(&note)?;
    let written = file.lock().and_then(|()| writeln!(file, "{text}"));
    if let Err(e) = written.and_then(|()| file.sync_all()) {
        forget(&note, file);
        return Err(e);
    }
    Ok((note, file))
}

/// Whether `path` can only be Sidelight's: in its data folder, or a part's name.
fn ours(data: &Path, path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let id = (name.strip_prefix(".sidelight-")).and_then(|name| name.strip_suffix(".part"));
    id.is_some_and(|id| Uuid::try_parse(id).is_ok()) || path != data && path.starts_with(data)
}

/// Removes what Sidelight or its command line noted and left half-made. One on a drive that isn't plugged in waits for a
/// later time.
pub fn remove_unfinished() {
    if let Some(data) = DATA.get() {
        remove_noted_in(data);
    }
}

pub(crate) fn remove_noted_in(data: &Path) {
    for note in fs::read_dir(data.join(NOTES))
        .into_iter()
        .flatten()
        .flatten()
    {
        match remove_noted(data, &note.path()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                log::info!("Left as it is, half-made: {e}");
            }
            _ => {}
        }
    }
}

fn remove_noted(data: &Path, note: &Path) -> io::Result<()> {
    use io::Read;
    let mut file = fs::File::options().read(true).write(true).open(note)?;
    if file.try_lock().is_err() {
        return Ok(()); // still being made
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    // One cut short itself has no line's end, and nothing was begun by then.
    let path = text.strip_suffix('\n').map(Path::new);
    let Some(path) = path.filter(|path| ours(data, path)) else {
        return Ok(());
    };
    if path.starts_with(data) && !path.exists() {
        return fs::remove_file(note); // gone with its folder
    }
    let folder = path.parent().unwrap_or(data);
    if fs::canonicalize(folder)? != folder {
        return Ok(()); // a link now stands in its way
    }
    let kind = fs::symlink_metadata(path)?.file_type();
    if !(kind.is_file() || kind.is_dir() && path.starts_with(data)) {
        return Ok(());
    }
    remove(path)?;
    drop(file);
    fs::remove_file(note)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path)?.is_dir() {
        true => crate::remove_all(path),
        false => fs::remove_file(path).or_else(|_| {
            crate::make_ours(path)?; // a copy keeps the original's locks until it's whole
            fs::remove_file(path)
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Stage;

    /// A data folder and another folder, as one run of the program has them; its notes are written by hand, as `DATA` is
    /// one for the whole test program.
    struct Run {
        stage: Stage,
        data: PathBuf,
        saves: PathBuf,
    }

    impl Run {
        fn new() -> Self {
            let stage = Stage::new("test").unwrap();
            let real = fs::canonicalize(stage.path()).unwrap();
            let (data, saves) = (real.join("Sidelight"), real.join("Saves"));
            fs::create_dir_all(&data).unwrap();
            fs::create_dir_all(&saves).unwrap();
            Self { stage, data, saves }
        }

        fn part(&self) -> PathBuf {
            let id = Uuid::new_v4().simple();
            self.saves.join(format!(".sidelight-{id}.part"))
        }

        fn notes(&self) -> Vec<PathBuf> {
            let notes = fs::read_dir(self.data.join(NOTES)).into_iter().flatten();
            notes.flatten().map(|note| note.path()).collect()
        }

        /// What a later start does.
        fn sweep(&self) {
            remove_noted_in(&self.data);
        }
    }

    #[test]
    fn a_part_left_by_a_kill_goes_at_the_next_start_and_nothing_else_does() {
        let run = Run::new();
        let (part, beside) = (run.part(), run.part());
        let older = run.saves.join("Game.ipa");
        for file in [&part, &beside, &older] {
            fs::write(file, "bytes").unwrap();
        }
        let living = note(&run.data, &part).unwrap();
        run.sweep();
        assert!(part.exists(), "taken from the program writing it");
        drop(living); // killed
        run.sweep();
        assert!(!part.exists(), "a part is left");
        assert!(beside.exists() && older.exists(), "one never noted went");
        assert!(run.notes().is_empty());
    }

    #[test]
    fn a_part_on_a_drive_that_isnt_plugged_in_waits_for_it() {
        let run = Run::new();
        let part = run.part();
        fs::write(&part, "bytes").unwrap();
        drop(note(&run.data, &part).unwrap());
        let away = run.stage.path().join("unplugged");
        fs::rename(&run.saves, &away).unwrap();
        run.sweep();
        assert_eq!(run.notes().len(), 1);
        fs::rename(&away, &run.saves).unwrap();
        run.sweep();
        assert!(!part.exists() && run.notes().is_empty());
    }

    /// A drive pulled out in the middle of a save, whose own folder stays (one of Linux's fstab, or not removed yet): here
    /// `/dev`, another disk.
    #[cfg(unix)]
    #[test]
    fn a_part_on_a_drive_that_went_is_still_noted_where_its_folder_stays() {
        let run = Run::new();
        let drive = run.stage.path().join("drive");
        let put_in = |folder: &Path| {
            let _ = fs::remove_file(&drive);
            std::os::unix::fs::symlink(folder, &drive).unwrap();
        };
        put_in(&run.saves);
        let whole = run.part();
        let path = drive.join(whole.file_name().unwrap());
        let part = Unfinished::noted_in(Some(&run.data), &path);
        fs::write(part.path(), "bytes").unwrap();
        put_in(Path::new("/dev"));
        drop(part);
        assert_eq!(run.notes().len(), 1, "nothing tells of the part on it");
        run.sweep();
        assert!(!whole.exists() && run.notes().is_empty());
    }

    /// A folder that can't be written in, say; the second is saved where the program was started, by its name alone.
    #[test]
    fn one_never_begun_leaves_no_note() {
        let run = Run::new();
        let part = run.part();
        for path in [&part, Path::new(part.file_name().unwrap())] {
            drop(Unfinished::noted_in(Some(&run.data), path));
            assert!(run.notes().is_empty(), "{}", path.display());
        }
    }

    /// Whatever a note says: damaged ones too, as a power cut can leave them.
    #[test]
    fn only_sidelight_s_own_can_be_removed() {
        let run = Run::new();
        let (theirs, folder) = (run.saves.join("Holiday.mp4"), run.part());
        fs::write(&theirs, "bytes").unwrap();
        fs::create_dir(&folder).unwrap(); // a part outside the data folder is always a file
        fs::write(folder.join("inside"), "bytes").unwrap();
        let app = run.data.join("refresh_store/Game.app");
        fs::create_dir_all(&app).unwrap();
        assert!(note(&run.data, &theirs).is_err(), "noted");
        fs::create_dir_all(run.data.join(NOTES)).unwrap();
        let noted = |name: &str, text: String| {
            fs::write(run.data.join(NOTES).join(name), text).unwrap();
        };
        noted("1", format!("{}\n", theirs.display()));
        noted("2", format!("{}\n", folder.display()));
        noted("3", format!("{}\n", run.data.display()));
        noted("4", app.parent().unwrap().display().to_string()); // cut short, so no line's end
        noted("5", String::new());
        noted(
            "6",
            format!("{}\n", run.data.join("..").join("Saves").display()),
        );
        run.sweep();
        assert!(theirs.exists() && folder.join("inside").exists());
        assert!(app.exists());
    }

    /// A sweep has the note open as the program finishes, and gets its lock just after.
    #[test]
    fn a_whole_one_isnt_taken_by_a_sweep_that_was_looking() {
        use std::io::Read;
        let run = Run::new();
        let app = run.data.join("Game.app");
        fs::create_dir(&app).unwrap();
        let (path, file) = note(&run.data, &app).unwrap();
        let mut looking = fs::File::open(&path).unwrap();
        forget(&path, file);
        let mut text = String::new();
        looking.read_to_string(&mut text).unwrap();
        assert_eq!(text, "");
        run.sweep();
        assert!(app.exists() && run.notes().is_empty());
    }

    /// A full disk can refuse to empty it, and what a note names is removed at the next start.
    #[test]
    fn a_note_that_cant_be_emptied_goes_all_the_same() {
        let run = Run::new();
        let app = run.data.join("Game.app");
        fs::create_dir(&app).unwrap();
        let (path, file) = note(&run.data, &app).unwrap();
        drop(file);
        forget(&path, fs::File::open(&path).unwrap()); // one only for reading refuses too
        run.sweep();
        assert!(app.exists() && run.notes().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_never_followed() {
        let run = Run::new();
        let (theirs, away) = (run.saves.join("Holiday.mp4"), run.stage.path().join("away"));
        fs::write(&theirs, "bytes").unwrap();
        let link = run.part();
        std::os::unix::fs::symlink(&theirs, &link).unwrap();
        drop(note(&run.data, &link).unwrap());
        let part = run.part();
        fs::write(&part, "bytes").unwrap();
        drop(note(&run.data, &part).unwrap());
        run.sweep();
        assert!(theirs.exists() && link.is_symlink() && !part.exists());
        fs::write(&part, "bytes").unwrap();
        drop(note(&run.data, &part).unwrap());
        fs::rename(&run.saves, &away).unwrap();
        std::os::unix::fs::symlink(&away, &run.saves).unwrap();
        run.sweep();
        assert!(part.exists(), "gone through a link");
    }

    #[test]
    fn a_folder_half_copied_into_the_data_folder_goes_and_a_whole_one_stays() {
        let run = Run::new();
        let store = run.data.join("refresh_store");
        fs::create_dir(&store).unwrap();
        let (half, whole) = (store.join("Game-1.app"), store.join("Game-2.app"));
        for app in [&half, &whole] {
            fs::create_dir(app).unwrap();
            fs::write(app.join("Game"), "bytes").unwrap();
        }
        drop(note(&run.data, &half).unwrap());
        Unfinished::at(&whole).whole();
        run.sweep();
        assert!(!half.exists() && whole.join("Game").exists());
        drop(Unfinished::at(&whole));
        assert!(!whole.exists());
    }
}
