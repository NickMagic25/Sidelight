# Building Sidelight

For the self-hosted server, see [the library](docs/server-store.md) and [installing and refreshing apps from it](docs/server-worker.md).
The Docker build is independent of the desktop toolchain below.

## Self-hosted server

[The server](apps/sidelight-server) is its own Rust application in the workspace, alongside [the CLI](apps/sidelight-cli)
and the desktop app. It serves the HTTP API and schedules device work. Its private Rust helper, [sidelight-enroll](apps/sidelight-enroll),
uses the shared signing, storage and device libraries. The server image also includes the CLI and the Tailscale network helper.
The build reads the desktop manifest for Cargo workspace resolution and leaves out the desktop source.

From the repository root, build the two Linux images with `docker compose build`. To check the Rust programs separately
on macOS or Linux, run `cargo check --locked -p sidelight-server -p sidelight-enroll`. For usage and offline checks, see
[the setup guide](docs/server-worker.md).

## Desktop and CLI

Sidelight is written in Rust. Refresh from anywhere adds one small helper written in Go, `sidelight-tailnet`
(`tools/sidelight-tailnet/`, built on Tailscale's `tsnet` library). It ships beside the app, and the app starts it only
while "Refresh from anywhere" is switched on in Settings.

The release workflow (`.github/workflows/release.yml`) is the reference for every platform. It can be run by hand
(workflow_dispatch) to build everything without publishing a release.

## What you need
- **Rust**, through [rustup](https://rustup.rs/), which fetches the version named in `rust-toolchain.toml`. After
  changing that version, run `python3 tools/licences.py` ("Licence notices" below).
- **Go**, the version named in `tools/sidelight-tailnet/go.mod` or later (`go version`). `build.sh` uses `$GO` if set,
  otherwise `go` on the `PATH`.
- **CMake** and a C/C++ compiler.
- **macOS:** Xcode or its Command Line Tools (`codesign`, `lipo`, `strip`).
- **Windows:** NSIS (`makensis`) for the installer, plus `make` and a POSIX shell (Git for Windows' bash is enough).
- **Linux:** `usbmuxd` at run time; the AppImage carries the libraries the window opens while running (its
  keyboard's `libxkbcommon` and `libxkbcommon-x11`, built from a fixed release by the Makefile, as the build
  machine's own is older than many systems' keyboard data: `tools/appimage-libraries.sh`), so a program built
  without it needs those on an X11 desktop. Files are
  chosen in the desktop's own picker, through `xdg-desktop-portal` or `zenity`, or in GTK's where it has neither
  (`apps/sidelight/src/picker.rs`; the AppImage carries the GTK 3 settings descriptions that picker needs, for systems
  without GTK 3, compiled by `glib-compile-schemas` from `libglib2.0-dev`). To build
  (Ubuntu or Debian):
  `sudo apt-get install libclang-dev pkg-config libgtk-3-dev libpng-dev libjpeg-dev libgl1-mesa-dev libglu1-mesa-dev
  libxkbcommon-dev libexpat1-dev libtiff-dev libglib2.0-dev libsecret-1-dev`, and for `APPIMAGE=1`, which builds
  the AppImage's own libxkbcommon, `libxcb-xkb-dev bison ninja-build python3`

## macOS
```sh
make macos BUNDLE=1 PROFILE=release
```
This builds Sidelight and sidelight-cli (one package at a time), the helper, and `dist/Sidelight.app` with the helper at
`Contents/MacOS/sidelight-tailnet`, then signs both ad hoc and checks the signature. The helper is built for Apple
silicon, or universal when the app is built universal, as the release workflow does.

To sign with your own certificate, pass its identity (the 40-character hash that
`security find-identity -v -p codesigning` lists):
```sh
make macos BUNDLE=1 PROFILE=release SIGN_IDENTITY=<hash>
```
The helper and the app are then signed with the hardened runtime, and the app with
`package/macos/Sidelight.entitlements` (Reminders). An ad hoc signature changes with every build, so macOS asks for the
Reminders permission again after each one; a real certificate keeps it. Never write the identity into the repository.

On a Mac with 8 GB of memory, build without debug info; otherwise the final link alone needs over 5 GB:
```sh
CARGO_PROFILE_RELEASE_DEBUG=false make macos BUNDLE=1 PROFILE=release
```

## Windows
```sh
make windows PROFILE=release NSIS=1
```
This builds:
- `dist/Sidelight-<suffix>-setup.exe`, the installer. It puts `sidelight-tailnet.exe` beside `Sidelight.exe` and
  removes both on uninstall. Run while Sidelight is open, it asks it to quit once nothing is being sent to a device,
  replaces it and opens it again in the tray; a copy before 1.2.0 must be quit by hand, or the install stops with
  nothing changed (exit code 2).
- `dist/Sidelight-<suffix>-portable.exe` with `dist/sidelight-tailnet.exe`. Keep these two in the same folder, or
  refresh from anywhere can't start.

The release workflow publishes each portable as a zip holding `Sidelight.exe`, `sidelight-tailnet.exe` and
`THIRD_PARTY_LICENSES.txt`, and attaches the licences file to every release.

## Linux
```sh
make linux PROFILE=release APPIMAGE=1
```
This builds Sidelight, sidelight-cli and the helper for the machine's own processor (x86_64 or aarch64), then
`dist/Sidelight-<suffix>.appimage` with the helper inside,
made by fixed releases of linuxdeploy and the AppImage runtime (the Makefile's `LINUXDEPLOY` and `RUNTIME`), each
checked against its SHA-256 first.
For refresh from anywhere, the plain `dist/Sidelight-<suffix>` needs the helper, `dist/sidelight-tailnet`, in the same
folder. To install with no AppImage, `make install` puts in the programs, the helper, the desktop file, the icons and
the metainfo.

## Building the helper separately
```sh
tools/sidelight-tailnet/build.sh mac       # its targets: mac, mac-universal, linux, linux-arm64, windows, windows-x86, windows-arm64, all
```
The output goes to `tools/sidelight-tailnet/build/`. The build leaves out the parts of Tailscale that Sidelight never
uses: log upload, network flow logs, device posture, the port list, self-update, SSH, Taildrop, the web client, Drive,
packet capture, TPM and the peer API. The tag list is in `build.sh`. The helper is about 20 MB.

## Licence notices
After adding or updating a Rust library or a Go module, run `python3 tools/licences.py`. It rewrites
`THIRD_PARTY_LICENSES.txt`, the licences of everything built into the downloads, and stops if a library has no licence
text: add that to `tools/licences/`. It writes the same for Caddy, which the server's web image is built on, in
`apps/sidelight-web/`: run it after changing that image too. It needs Go, and Rust's own files for Mac, Windows and Linux
(`rustup target add`). The release workflow doesn't publish while the file is out of date.

## Tests

On a minimal Linux system, install a font with Japanese glyphs before running the desktop layout tests
(`fonts-noto-cjk` on Debian and Ubuntu). Without it, the update dialog test can measure Japanese text too narrowly
and fail because the example fits without an ellipsis.

The server's [iPhone and iPad enrollment](docs/server-enrollment.md) has a separate offline rehearsal.
Run `tools/test-enrollment.sh` with Docker, or use the native commands in the guide.
```sh
SIDELIGHT_TEST_SWITCHES=1 cargo test -p sidelight -p sidelight-cli -p sidelight_utils -p sidelight_store -p sidelight_core -p omnisette
SIDELIGHT_TEST_SWITCHES=1 cargo test -p sidelight-server -p sidelight-enroll   # macOS and Linux only
node --test tools/test-library.mjs
(cd tools/sidelight-tailnet && go test -tags "$(sed -n 's/^TAGS=//p' build.sh)" ./...)
```
The Go tests use the same build tags as the helper (the ones that leave out unused parts of Tailscale), so they need
only the modules the helper is built from.
A few tests are marked `#[ignore]` because they need something special, like the Mac's power assertion, the real
helper, or a download from Apple on Windows. Run one with `cargo test -p <package> <test name> -- --ignored` on a
machine that has what it needs.

Builds made with the environment variable `SIDELIGHT_TEST_SWITCHES` set at compile time accept extra test switches at
run time (for example `SIDELIGHT_TEST_COMMANDS`, `SIDELIGHT_TAILNET_HELPER`, `SIDELIGHT_TEST_REFUSE_PROFILE`). Release
builds ignore them completely. Such a build sees no real iPhone, iPad or Apple TV unless the run sets
`SIDELIGHT_TEST_DEVICES=1` (a stand-in device service named in `USBMUXD_SOCKET_ADDRESS` works without it). The tests need such a build: `sidelight_core`'s `apple_requests` sends Apple's traffic to
a local mock server (`SIDELIGHT_TEST_APPLE`), and refuses to run in a build without the switches.

## Writing the update summary

The update box shows a few short points about the new version. They come from a block at the end of the release notes,
written as an HTML comment so GitHub doesn't show it:

```
<!-- update-summary
en:
- Install apps straight from your iPhone or iPad
- Sign apps with your own developer certificate
de:
- Apps direkt vom iPhone oder iPad installieren
- Apps mit deinem eigenen Entwicklerzertifikat signieren
-->
```

Put each language under its file name from `locales/` (`zh_cn`, `ua` and so on), with up to three points each. A
language that's missing gets the English points, and with no block at all the box just shows its usual message.
Sidelight reads the notes every time it checks, so you can still fix the block after a release is out.

To check the block before publishing, save the notes to a file and run:

```
SIDELIGHT_TEST_SWITCHES=1 SIDELIGHT_RELEASE_NOTES="$PWD/notes.md" cargo test -p sidelight release_summary -- --ignored
```

It fails and tells you why if a language is missing, has more than three points, or has a point that won't fit in the
box (English has to fit on one line, other languages on two).
