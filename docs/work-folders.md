# Work folders

To sign an app, Sidelight copies the chosen `.ipa` into a work folder in the system's temp folder and unpacks it there.
For a 4 to 5 GB game one folder holds over 12 GB: the copied `.ipa`, the unpacked and signed app, and sometimes a
re-packed `resigned.ipa`. If the code deletes a work folder at just one point, the folder is left behind permanently
after an error, a quit, or any path that never reaches that point; three such folders from installs of one large game
came to 40 GB. Sidelight removes every work folder when its work ends, whichever way it ends, and clears away anything
a crash or a quit leaves behind, Impactor's leftover folders included, when it starts and every hour after.

## What the user sees

Nothing changes in the window; the disk space is freed. The work folders sit in the temp folder that
`std::env::temp_dir()` returns: `$TMPDIR` on macOS (a folder under `/var/folders/`), `%TEMP%` on Windows, `$TMPDIR` or
`/tmp` on Linux. Many Linux systems keep `/tmp` in memory (tmpfs), too small for a big app; there they go in `/var/tmp`,
the system's folder for big temporary files (`work_dir` in `stage.rs`).

With `RUST_LOG=info`, Sidelight logs `Removing a work folder left behind: <path>` for each folder the sweep removes. A
removal that fails is logged as a warning, `Couldn't remove the work folder <path>: <error>`.

## The folders

| Folder | Made by | Holds |
|---|---|---|
| `plume_stage_<id>` | `Package::new`, for the chosen app file | `stage.ipa`, `Payload/`, sometimes `resigned.ipa` |
| `plume_tweak_<id>` | `Tweak::new` | the unpacked tweak |
| `plume_ellekit_<id>` | `Tweak::install_ellekit` | `ellekit.deb` |
| `plume_mac_stage_<id>` | `install_app_mac`, for an iOS app installed on an Apple silicon Mac | the wrapped app, until it moves to `/Applications/iOS`, in place of the copy with its bundle ID or under a name no other app has |
| `plume_device_service_<id>` | Set up of Apple's device service on Windows (`device_service_setup::set_up`) | the downloaded installer and Windows Installer's log |

Impactor used the same names for the first four kinds, so the sweep below also finds the folders it left behind.

## How it works

### One type: `Stage`

All five kinds use `Stage` (`crates/sidelight_utils/src/stage.rs`). `Stage::new(kind)` makes `plume_<kind>_<id>` in the
temp folder, where `<id>` is an upper-case UUID, open to this user alone (0700: Linux's temp folder is everyone's).
Dropping the `Stage` removes the folder. Every exit path drops it:
normal completion, an error returned with `?`, or a cancelled task.

`Package` holds its stage as `Arc<Stage>`, shared by every clone of the package, so the folder is deleted when the
last clone is dropped. A running install holds a clone, so going back to the start screen during an install doesn't
remove the folder from under it; the folder is deleted when the install ends.

No code removes a work folder explicitly. `sidelight-cli device --install` keeps its package until the install ends, as
dropping it straight after unpacking would remove the app before it was sent.

### Links inside an app

A link in an `.ipa`, or in a tweak's framework, becomes what it points at (`make_links` in `package.rs`): each file a
hard link, which takes no room. A symbolic link would be listed in the app's signature but not sent to the device, and
Windows makes them only with Developer Mode on. A link to nothing, or to a folder it is in, is left out; one leading out
of the app refuses an `.ipa`, and is left out of a tweak.

### Files made ours

An app's files come with the marks its maker gave them: read-only, or in some .ipa files no access at all. A copy on the
same Mac disk also keeps the Finder's Locked box. Signing rewrites Info.plist, the seal, the profile and every program, and
a locked file can't even be removed, so each file is made ours to read, change and remove as it comes in: unpacking an
.ipa adds the owner's read and write, and `make_ours` (`ours.rs`) does the same for a copied file or folder, an unpacked
`.deb`, and an app folder sidelight-cli signs in place, once it's known to be one. The original keeps its marks, and a
file belonging to another user is left alone. `remove_all` (`stage.rs`) makes a folder ours first if it has to, so a work
folder, or an app or tweak kept for its updates, goes even when an earlier version left a locked file in it. A file kept
for an app's updates stays until the new one is whole.

### Room on the disk

A copy, download or unpacking starts only once all of it is known to fit: `ensure_room` (`stage.rs`) refuses it with
`Error::NoRoom` and the bytes it needs. The size is always the file's full length, never the room it takes where it is,
as a sparse file can be 2 TB long and take almost none.

`room_to_copy` says what a copy takes: nothing where a Mac disk (APFS) shares the file's blocks, its whole length
anywhere else, a copy within one Windows disk included. `copy_file` and `copy_dir_recursively` check for themselves. A
download is checked by `self_update::download`; one with no size given may take half the room left. A tweak's `.deb` gives
its files' sizes one at a time, so each is checked as it is reached.

A file from the internet needs its size on the disk it's downloaded to, and again where it's opened, twice when that is
one disk (`room_to_download`). A download has no fixed limit.

A write that runs out of room all the same, as something else filled the disk, removes what it had written. So does a
copy under way when Sidelight quits, whether it opens an app, saves one to a file or keeps one for Auto Refresh:
`stop_copies` (`saving.rs`) stops it and waits for that, 10 seconds at most. On a Mac or Linux it also runs as the program
ends, which is how macOS quits an app from the Dock, and a log-out, a closed terminal or Ctrl-C waits for it in the same
way; on Windows signing out does.

A crash, a power cut or a drive pulled out runs nothing of Sidelight, and leaves the hidden `.sidelight-<ID>.part` beside
the file being saved. So each part is noted in the data folder's `unfinished` before it is begun (`unfinished.rs`), and
the next start of Sidelight, its hourly sweep or `sidelight-cli sign` removes what a note nobody holds the lock of
names. Only a file Sidelight noted is ever removed; one on a drive that isn't plugged in waits until it is.

### The lock

Each live folder holds a lock on its `.in-use` file (`File::lock`: `flock` on macOS and Linux, `LockFileEx` on
Windows). The system releases the lock when the program ends, however it ends, so the sweep can tell a folder in use
from one left by a crash.

The file is created and locked as `.in-use.new` and only then renamed to `.in-use`, so a `.in-use` file is never seen
unlocked while its folder is in use. If the lock can't be taken (a file system without locks), a warning is logged and
the file stays `.in-use.new`. The folder then counts as one without a lock file (below) and is never removed sooner
than a day after it last changed.

### The sweep

`remove_left_stages` runs in the Sidelight app on a thread of its own, at start-up and every hour after
(`apps/sidelight/src/main.rs`). It looks at each entry in the temp folder, and in `/var/tmp` where that is used instead,
whose name starts with `plume_`:

- A plain file or a link named like a work folder (a symbolic link, or a junction on Windows) is skipped and never
  followed.
- `plume_trash_<id>` is a removal that stopped partway, and is removed.
- A folder of one of the five kinds:
  - with an `.in-use` file whose lock can be taken: nothing holds it, so it is removed;
  - with an `.in-use` file that is locked: it is in use, so it stays;
  - without an `.in-use` file (left by Impactor, made where locks failed, or being made at that moment): it
    is removed once nothing in it has changed for a day.
- Anything else, such as `plume_other_`, is left alone.

### Removal

`remove` first renames the folder to `plume_trash_<id>`, then deletes it. If the deletion stops partway (a crash, or on
Windows a file held open by another program such as antivirus), what is left is named `plume_trash_` and can't pass
for a folder in use, so the next sweep finishes it. A folder that can't even be renamed (on Windows, a file in it held
open) is left whole, lock file and all, for the next sweep. The lock file is closed before the removal, as Windows
can't delete an open file.

Renaming first also means a link someone puts in a shared temp folder is moved, never followed. Linux machines with
several users share `/tmp`; the macOS and Windows temp folders belong to each user.

### In the app window

In `apps/sidelight/src/screen/mod.rs`:

- A chosen file is copied into its work folder away from the window (`GeneralScreen::open` in `general.rs`). Cancel,
  another file dropped, or going back to the start screen stops the copy, and its folder is removed.
- Closing the window to the menu bar or the system tray goes back to the start screen unless an install is running or
  waiting for a sign-in (`let_go_of_package`). The same happens when an install or a sign-in ends while the window is
  closed, and when an app file finishes loading after the window was closed. While Sidelight waits in the menu bar, it
  holds no copy of an app, and reopening the window shows the start screen.
- Going back to the start screen drops the old screens on another thread (`navigate_to_screen`), so the window keeps
  responding while gigabytes are deleted.
- "Quit Sidelight" in the menu bar or tray menu, or beside Settings' Show in Menu Bar switch while the icon is hidden,
  drops the screens before calling `process::exit`, which runs no clean-up of its own. If an install is still running,
  its copy of the package keeps the folder, and the next sweep removes it.
- A sign-in window closed with its own close button counts as a cancel (`window::Event::Closed` becomes
  `LoginCancel`), and a cancelled sign-in drops the install that was waiting for it.

### Set up on Windows

Set up of Apple's device service downloads Apple Mobile Device Support (about 40 MB) into a
`Stage::new("device_service")` folder, so quitting or a crash during Set up leaves nothing the sweep won't remove. When
installing fails, Windows Installer's log is first copied to `%TEMP%\Sidelight device service install.log`, written
over each time, so it outlives the folder. See [windows-device-service.md](windows-device-service.md).

## Limits and known issues

- The macOS Quit command (Command-Q) and logging out end Sidelight without the "Quit Sidelight" step. The lock is released
  when the program ends, so the next sweep removes what is left.
- A `sidelight-cli` run removes its own folders as it ends; one that is killed leaves its folder until the app next
  starts or sweeps, or `sidelight-cli` next signs or installs an app.
- A folder without a lock file waits a day before the sweep removes it. That covers Impactor's leftover folders and
  folders on file systems without locks.
- A folder held by another program on Windows stays until a sweep finds it free.
- Closing the window while an install is running keeps the folder until the install ends. This hasn't been tried with a
  real device; it rests on the same shared `Arc<Stage>` as going back to the start screen.

## How it was tested

Every run below had `TMPDIR` (or `TMP` and `TEMP` on Windows) pointing at its own empty folder, and the app ran with a
temporary home or `APPDATA` folder, so no real settings, accounts or temp files were touched.

`sidelight-cli sign`, on macOS and on Windows 11, left no work folder behind after signing a tiny test app with a tiny
tweak (so ElleKit too), after a broken app file (no `Info.plist`), or after a bad tweak (a `.txt` file).

The app on macOS:

- At start-up it removed a crashed run's folder (an unlocked `.in-use`), a half-removed one, an old one with no lock
  file (two days old) and a `plume_trash_` one. It kept a fresh folder with no lock file, one holding only
  `.in-use.new`, an unrelated `plume_other_` folder, a plain file named `plume_stage_FILE`, and a link named
  `plume_stage_LINK` to a two-day-old folder, which was left untouched.
- Opening a tiny test app in the window made `plume_stage_<id>` holding `stage.ipa` and `.in-use`.
- Pressing Install with no Apple ID (the sign-in window opens), then closing the main window: the folder was kept, as
  the install was waiting for the sign-in. Then closing the sign-in window with its close button: the folder was
  removed at once and Sidelight stayed in the menu bar.
- Reopening the window showed the start screen. Opening the test app again and then choosing "Quit Sidelight" removed
  the folder.
- The lock: `sidelight-cli` signed a 500 MB test app while the app started in the same temp folder. The work folder was
  kept, signing finished with a 500 MB signed app, and nothing was left afterwards.

On Windows 11 the start-up sweep and the lock test gave the same results, with a junction (`mklink /J`) in place of the
symbolic link. A leftover `plume_device_service_` folder was removed at start-up, and one whose `.in-use` was held open was
kept. These Windows checks used the Windows release build. The macOS release build, opened once the same way, showed
the start screen and removed a planted leftover folder at start-up.

The unit tests in `stage::tests` run on macOS and Linux (they backdate folders): `left_folders_go_and_used_ones_stay`
and `set_ups_download_folder_left_by_a_quit_goes_too`. They sweep the real temp folder, as Sidelight does, so run them
with `TMPDIR` set to an empty folder:

```sh
TMPDIR=/path/to/empty/folder/ cargo test --release -p sidelight_utils --lib stage
```

## Code map

- `crates/sidelight_utils/src/stage.rs`: `Stage`, the lock, `remove_left_stages`, `remove`, the unit tests.
- `crates/sidelight_utils/src/package.rs`: `Package`, holding `Arc<Stage>`.
- `crates/sidelight_utils/src/tweak.rs`: `Tweak::new`, `Tweak::install_ellekit`.
- `crates/sidelight_utils/src/device.rs`: `install_app_mac`.
- `crates/sidelight_utils/src/device_service_setup.rs`: `set_up` (Windows).
- `crates/sidelight_utils/src/saving.rs`: `save_file`, `stop_copies`, the signals.
- `crates/sidelight_utils/src/unfinished.rs`: `Unfinished`, the notes, `remove_unfinished`.
- `apps/sidelight/src/main.rs`: the sweep's thread.
- `apps/sidelight/src/screen/mod.rs`: `let_go_of_package`, `navigate_to_screen`, Quit, the sign-in window's close.
- `apps/sidelight-cli/src/commands/device.rs`: the package kept until `device --install` ends.
- `apps/sidelight-cli/src/commands/sign.rs`: the package lives until the command ends.
