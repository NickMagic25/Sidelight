# Update installs

Sidelight can install a new build of an app by sending only the files that changed since this computer last installed
that app on the device. The device then patches the installed copy, using the same delta format Apple's `devicectl`
sends. Sending the whole app on every install means that changing a few megabytes of a 7.1 GB game costs four
minutes of sending and installing. As an update, the same install sends 17.7 MB, and sending and installing take two
seconds; unpacking and signing on the computer take as long as for a full install.

## Using it

There's nothing to set up: every install to an iPhone or iPad works this way. The first install of an app sends the
whole app and keeps a record of it. Each later install of the same app to the same device sends only what changed. The
progress screen is the same ("Sending to device...", then "Installing..."); the sending part ends sooner.

When an update isn't possible, Sidelight installs the whole app instead, without asking. That happens when this
computer has no record of the app on that device, when the app has been installed again since (by another computer or
another tool), or when the device refuses the patch. In the last two cases the log says
`Update not possible (...); installing the whole app`. The one exception is Apple's block on an Apple ID's signing
(0xe8008024 or 0xe8008018, `signing_blocked` in `crates/sidelight_utils/src/blocked.rs`): the whole app would be refused
just the same, so the install ends there.

It has no effect in Export mode or for installs to the Mac.

Sidelight logs only errors unless `RUST_LOG` is set. Started with `RUST_LOG=info`, it logs a line for each install,
giving how many files and bytes were sent out of the app's total (`Sending 6 of 813 files, ...`).

### Command line

```sh
sidelight-cli sign --package App.ipa --apple-id --register-and-install --update
```

`--update` needs `--register-and-install`, and works with `--apple-id`, `--pem` and ad hoc signing alike. sidelight-cli
and the app keep their records in the same data folder, so either can update an app the other installed. sidelight-cli
logs at debug level by default, which includes each update's commands file.

`--udid` takes the device's UDID, or the device service's number for it. Leave it out to choose the device from a list.

## How it works

The code is in `crates/sidelight_utils/src/update.rs`, reached through `Device::install_app_update` in
`crates/sidelight_utils/src/device.rs`.

### The record

After every install through this path, Sidelight writes a record of it:

- macOS and Linux: `~/.config/Sidelight/updates/<UDID>/<bundle ID>.txt` (under `$XDG_CONFIG_HOME` when set)
- Windows: `%APPDATA%\Sidelight\updates\<UDID>\<bundle ID>.txt`

The first line holds the device's own markers for that install, read from `installation_proxy`: the app's
`SequenceNumber` and `Path`. Both change with every install and stay the same when the app is only opened. Each
further line describes one file of the signed app: its SHA-256, its size and its path inside the bundle. Symbolic links
are left out, as in the normal install.

### A connection lost as the app installs

Once a device has been told to install, it goes on by itself, so a cable that drops then doesn't stop it: on an iPhone,
the app arrived each time the connection was cut from a third of a second in to just before the end. So Sidelight doesn't
call that a failure before asking (`run_install`, `turns_up`). It reads the app's markers just before the install; if the
connection is lost, it waits up to 30 seconds for the device to come back, on the cable or on the Wi-Fi, and compares
them. New ones mean the app is there, and the install goes on as usual: the record is kept, and the app goes on Auto
Refresh. A device that's back is given 30 seconds to finish, and a second more for each 50 MB of the app. Otherwise the
connection is reported as lost. One lost while the app is still being sent has nothing to install, and ends there.

### Update or full install

On the next install, `install` scans the freshly signed app, hashing every file, and loads the record.
`send_changes` asks the device for the app's current `SequenceNumber` and `Path`. If they match the record, the
installed copy is exactly what the record lists, and a delta against it is safe. If they differ, something else
installed the app in between and the record no longer describes it, so Sidelight deletes the record and does a full
install.

### The sparse package

The changed and new files are uploaded over AFC into a package folder in `PublicStaging`:

```
PublicStaging/<App>.app_sparse.ipa/
    Payload/<App>.app/                          changed and new files only
    com.apple.deltainstallcommands.<bundle ID>  the commands file
```

`<App>.app` is the installed app's folder name, taken from the device's `Path` rather than from the local copy (a
refresh signs a stored copy named `Name-<uuid>.app`). `installation_proxy` then installs the package with these
options:

- `PackageType`: `Developer`
- `CFBundleIdentifier`: the bundle ID
- `InstallDeltaTypeKey`: `InstallDeltaTypeSparseIPAFiles`

installd builds the new copy from the uploaded files, taking everything else from the installed app.

### The commands file

```
ipaD
1
42 1.2.0
+Frameworks/Engine.framework/Engine
+Info.plist
-Levels/Old
+MyApp
+_CodeSignature/CodeResources
xEOF
```

- `ipaD` and `1` are a fixed header.
- The third line is the installed app's `CFBundleVersion` and `CFBundleShortVersionString` as the device reports them,
  or `0` if it has neither.
- `+path` marks a changed file. `Info.plist` is always sent and always listed, because installd identifies the package
  by it.
- `-path` marks a removed file. When a whole folder is gone, only the outermost removed folder is listed.
- New files get no line; uploading them is enough.
- `xEOF` ends the file.

The lines are sorted as a walk through the folders, each folder's names in byte order (`sort_key`), so `x/y.txt` comes
before `x.txt`. installd walks the installed app in that order and reads the lines in step with its walk.

### What installd rejects

Each of these errors comes from a commands file that broke one of the rules above:

- `Missing bundle ID` (IXErrorDomain 13): the package held no `Info.plist`. installd reads it to know which app it is
  patching, so it is always sent.
- `PackagePatchFailed (Could not hardlink copy ...)`, with the device log reporting commands left in the manifest: the
  lines weren't in installd's walk order. The folder-by-folder sort fixes it.
- The same failure when a removed folder's files were listed one by one. Only the outermost removed folder may be
  listed.
- `Invalid manifest file`, then `Could not hardlink copy ... (Failed to open manifest)`, even with no `+` or `-` lines:
  the third line was always `0`, which is only right for an app with no version. It must be the installed app's build
  and version.

Approaches that didn't work:

- Hard links on the device, to rebuild the app from the installed copy: AFC refuses them.
- Keeping an unpacked copy of the app in `PublicStaging` between installs: installd consumes the folder when it
  installs from it.
- The `#CreateSparseIPA` line `devicectl` sometimes writes into its commands file: it has no effect, so Sidelight leaves
  it out.

### Falling back

If the update fails for any reason (the markers differ, an upload fails, installd refuses the delta), Sidelight logs
it and does a full install, except when Apple has blocked the Apple ID from signing (above). A sparse package that
installd refused is removed from `PublicStaging`, and each update clears any old one before it starts. The record is
deleted before the full install, so a full install that fails leaves no stale record. After a successful install by
either route a new record is written. If the device can't be asked for its markers at that point, the install still
counts as done and the next update sends everything.

### Full installs

A full install through this path (the first install of an app, and every fall-back) uploads the app with
Sidelight's own code (`send_all`), reading each file in 8 MiB pieces. idevice's install helper, which the plain install
uses, reads each file whole into memory, which matters for files of several gigabytes. Folders are made first, empty
ones included.

### Auto Refresh and refresh from anywhere

Each refresh that re-signs the app reinstalls it through the same path, so while the record still matches it sends
only the files the new signature changed.

A refresh through Tailscale also passes a size limit (`max_send`, from `send_limit` in
`apps/sidelight/src/remote/reach.rs`): 100 MB through Tailscale's relays, 1 GB over a direct connection. Only what
would actually be sent counts: the changed files and `Info.plist`, or the whole app when there is no usable record
(`changes_size`). Above the limit nothing is sent (`NeedsFullInstall`) and the refresh waits for the cable or the same
Wi-Fi. See [auto-refresh.md](auto-refresh.md) and [refresh-from-anywhere.md](refresh-from-anywhere.md).

## Limits and known issues

- A connection lost as the app installs: an Apple TV, a phone reached through Tailscale, and on Windows or Linux one that
  moves from the cable to Wi-Fi, can't be asked again, so it's reported as lost though the app may have arrived.
- Records belong to one computer. An install from another computer or tool in between changes the device's markers,
  and the next install is a full one.
- Unpacking, signing and hashing take as long as for a full install (1 min 37 s for the 7.1 GB game below). The update
  shortens only the transfer and the install on the device.
- In the tests, a full install over an app already on the device needed about twice the app's size free on the
  device.
- The delta format isn't documented by Apple. It was worked out from what `devicectl` sends.
- Only installs to an iPhone or iPad use it.

## How it was tested

- Unit test: `update::tests::only_what_changed_counts_towards_the_limit` (only new and changed files, plus
  `Info.plist`, count towards a refresh's size limit).
- A connection lost as the app installs: the unit test `an_app_that_arrived_as_the_link_dropped_is_installed`, and on an
  iPhone 17 (iOS 27.3.1) over Wi-Fi with sidelight-cli, its connections cut and refused for 5 seconds: at 0.35, 0.6 and
  0.8 seconds after the sending and at 90% of the installing, each reported as installed about 6 seconds later, with a new
  folder on the phone; cut before the sending ended, reported as failed at once, the copy there untouched.
- On an iPad Air (iOS 27.2.1), with a test app under its own bundle ID: files added, changed and removed at the top
  level and inside folders, and whole folders removed, each installed as a delta. Also the fall-back after another tool
  reinstalled the app, and after a damaged record.
- Through Sidelight's window, with a small test app of 9 files: the first install sent all 9, the second only the 4
  that re-signing changes.
- A 6-file test app (`sidelight-cli --update`) on an iPhone, from macOS and from Windows: with the app not yet on the
  phone, the fall-back did a full install; a new build over it then sent 5 of 6 files (107 KB of 1.16 MB). The app
  opened both times and kept its data.
- A 7.1 GB game (813 files, unpacked size) on the same iPad Air over the cable, with one file added between the two
  installs:

| | Full install | Update |
|---|---|---|
| Unpack the `.ipa`, sign, hash the files | 1 min 37 s | 1 min 37 s |
| Send and install | 4 min 0 s (7.1 GB) | 2 s (6 files, 17.7 MB) |
| Total | 5 min 38 s | 1 min 39 s |

For comparison, Apple's `devicectl` took 2 min 19 s for the full install and 2.6 s for the same update, starting from
an app that was already signed.

## Code map

- `crates/sidelight_utils/src/update.rs`: the record, the scan, the commands file, the sparse package, the streamed full
  install, a connection lost as it installs (`run_install`, `turns_up`, `now_on`), the unit tests.
- `crates/sidelight_utils/src/device.rs`: `Device::install_app_update`.
- `apps/sidelight/src/install.rs`: `run_installation` installs every app through the update path.
- `apps/sidelight/src/defaults.rs`: `get_update_records_path`.
- `apps/sidelight/src/refresh.rs`: refreshes that re-sign and reinstall.
- `apps/sidelight-cli/src/commands/sign.rs`: `--update`.
