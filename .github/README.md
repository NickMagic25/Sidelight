<div align="center">

<img src="images/icon.png" width="112" alt="Sidelight's icon">

# Sidelight

**Sideload apps onto your iOS devices from Mac or Windows.**<br>
Big updates in seconds, apps kept signed while your phone is away from home, and no iTunes needed on Windows.

[![Download for Mac](https://img.shields.io/badge/Download%20for%20Mac-2c60d6?style=for-the-badge&logo=apple&logoColor=white)](https://github.com/second-light/sidelight/releases/latest/download/Sidelight-macos-universal.dmg)
[![Download for Windows](https://img.shields.io/badge/Download%20for%20Windows-2c60d6?style=for-the-badge&logo=windows11&logoColor=white)](https://github.com/second-light/sidelight/releases/latest/download/Sidelight-windows-x86_64-setup.exe)

[![Latest release](https://img.shields.io/github/v/release/second-light/sidelight?style=flat-square&color=2c60d6&label=release)](https://github.com/second-light/sidelight/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/second-light/sidelight/total?style=flat-square&color=2c60d6)](https://github.com/second-light/sidelight/releases)
[![Licence: MIT](https://img.shields.io/github/license/second-light/sidelight?style=flat-square&color=2c60d6&label=licence)](../LICENSE)
[![Support on Ko-fi](https://img.shields.io/badge/support-%E2%99%A5-2c60d6?style=flat-square&logo=kofi&logoColor=white)](https://ko-fi.com/secondlight)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/hero-dark.png">
  <img src="images/hero-light.png" width="880" alt="Sidelight's main page, install page and Settings, in light and dark">
</picture>

[Features](#features) · [Make it yours](#make-it-yours) · [How it compares](#how-it-compares) · [Getting started](#getting-started) · [Docs](../docs/README.md)

</div>

## At a glance

| | |
|---|---|
| **Updates in seconds** | Only the files that changed go to the phone. A 7.1 GB game's update sent and installed in 2 seconds. |
| **Refresh from anywhere** | Apps renewed while the phone is at work, in a hotel or at a friend's, with Tailscale built in. |
| **Sign-in that works** | Verification codes arrive reliably, even for accounts that only get them by text, and a broken sign-in fixes itself. |
| **Windows without iTunes** | One Set up button installs Apple's device service, straight from Apple. |
| **Apple TV** | Pair over Wi-Fi with the code your TV shows, then install apps and keep them renewed. No cable needed. |
| **Auto Refresh you can leave alone** | Renews before the 7 days run out, over the cable or Wi-Fi, and warns you if it can't. |
| **Your saves stay put** | Installing over another tool's copy keeps the app's keychain, so games keep their progress. |
| **No gigabytes left behind** | Every temporary copy of an app is cleaned up, even ones a crash left. |
| **Plug in and go** | Asks the phone to trust the computer for you, then gets it ready to work without the cable. |

## Features

### Updates in seconds

Most sideloaders send the whole app every time, even when only a few files changed. Sidelight remembers what's on the
phone and sends only what changed.

| A 7.1 GB game on an iPad Air | Time |
|---|---|
| First install | 5 min 38 s |
| Update after a small change | 1 min 39 s |
| ...of which sending and installing | **2 s** |

The rest of an update is unpacking and signing on the computer, which every install does. Nothing needs switching on:
if the copy on the phone doesn't match (installed another way, or from another computer), Sidelight notices and sends
the whole app instead. → [How it works](../docs/fast-update.md)

### Refresh from anywhere

Apps signed with a free Apple ID stop opening after 7 days, which normally means getting the phone back to the computer
before then. Sidelight renews them while the phone is out.

It uses Apple's own RemotePairing connection, the one Xcode uses, carried over the internet by
[Tailscale](https://tailscale.com), which is built into Sidelight. There's no server to run, no Docker, no router
settings and no address to type in. Switch it on in Settings, scan the QR code with the phone's Tailscale app, and tap
Trust on the phone. From then on the phone needs only Tailscale and any Wi-Fi, and the computer stays on at home with
Sidelight in the menu bar or tray.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/anywhere-dark.png">
  <img src="images/anywhere-light.png" width="860" alt="Refresh from anywhere in Settings: the QR code to sign in to Tailscale, then signed in with two phones">
</picture>
</div>

In testing, a renewal from another network took 16 seconds from opening Sidelight, and 11 seconds on a phone that
stayed locked the whole time.

> [!NOTE]
> Mobile data alone isn't enough: iOS only opens the connection Sidelight needs while the phone is on Wi-Fi.
> Any Wi-Fi will do, including another phone's hotspot.

→ [How it works](../docs/refresh-from-anywhere.md)

### Auto Refresh you can leave alone

Leave Auto Refresh on when you install an app, and Sidelight renews it before its 7 days run out. If the cable's been
pulled, it carries on over Wi-Fi. If a renewal fails, it tries again after 30 minutes, then less often, up to every
6 hours. Two days before an app would stop opening you get a notification, and on a Mac a reminder can reach your phone
through the Reminders app. It never puts an older version back over one you've installed since.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/install-dark.png">
  <img src="images/install-light.png" width="560" alt="The install page with Auto Refresh switched on">
</picture>
</div>

→ [How it works](../docs/auto-refresh.md)

### Sign-in that works

Apple changed what it accepts at sign-in, and for a lot of people the verification code stopped arriving or the code
box kept coming back. Sidelight signs in the way a current Mac does, so codes arrive again, including for accounts that
only get them by text. A wrong or late code asks again with Apple's reason instead of getting stuck, and if the
computer's sign-in identity goes bad, Sidelight makes a fresh one and carries on.

When Apple refuses a sign-in route, Sidelight moves on to the next one on its list and remembers the one that worked,
so a change on Apple's side doesn't have to mean waiting for an update.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/code-dark.png">
  <img src="images/code-light.png" width="420" alt="The Apple ID sign-in window asking for the verification code">
</picture>
</div>

→ [How it works](../docs/sign-in.md)

### Windows without iTunes

Windows needs Apple's device service to talk to an iPhone, and that usually means installing iTunes. On a PC without
it, Sidelight's main page shows a **Set up** button. It downloads Apple Mobile Device Support (about 40 MB) straight
from Apple, checks Apple's signature and installs it. If the service restarts or gets replaced later, Sidelight
reconnects to your phone automatically, with no restart needed.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/setup-dark.png">
  <img src="images/setup-light.png" width="560" alt="The main page on a PC without Apple's device service, with the Set up button">
</picture>
</div>

→ [How it works](../docs/windows-device-service.md)

### Apple TV

On the Apple TV, open Settings, then Remotes and Devices, then Remote App and Devices. In Sidelight, choose
**Add an Apple TV…** from the device menu and type in the code the TV shows. From then on the TV is in the device menu
like a phone: drop a tvOS app on the window to install it, and Auto Refresh keeps it renewed, even while the TV is
asleep. The TV and the computer need to be on the same Wi-Fi. → [How it works](../docs/apple-tv.md)

### Your saves stay put

Some apps, games especially, keep their save key in the keychain. If you install over a copy that another tool
installed, the app normally can't read that key any more and starts from scratch. Sidelight signs the new copy so it
still can. If the copy on the phone came from a different Apple ID, Sidelight asks before installing.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/other-id-dark.png">
  <img src="images/other-id-light.png" width="560" alt="Sidelight asking before installing over a copy from another Apple ID">
</picture>
</div>

→ [How it works](../docs/keychain.md)

### Plug in and go

Plug in a phone that doesn't trust the computer yet and Sidelight asks it to, then shows on the main page what to tap.
Once it trusts the computer, Sidelight turns on the phone's own setting for being found over Wi-Fi, so from then on the
cable is optional. Settings shows whether the phone is ready without it.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/trust-dark.png">
  <img src="images/trust-light.png" width="860" alt="The main page asking for Trust on the phone, and Settings showing the phone ready without the cable">
</picture>
</div>

→ [Trust](../docs/trust.md) · [Without the cable](../docs/without-the-cable.md)

### No gigabytes left behind

Every install unpacks the app into a temporary folder first, and for a big game that copy can be 12 to 16 GB.
Sidelight removes each one as soon as its install ends, and clears out any that a crash left behind.
→ [How it works](../docs/work-folders.md)

## Make it yours

**More options** on the install page has everything for changing an app before it's installed:

- Rename it, or change its bundle ID and version.
- Force File Sharing, iPad full screen, Game Mode, ProMotion or Liquid Glass, and add your own entitlements.
- Inject `.deb` and `.dylib` tweaks, add `.framework`, `.bundle` and `.appex` folders, and swap Cydia Substrate for
  ElleKit.
- Install without a signature for jailbroken devices and TrollStore, or leave an app as it's already signed.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/options-dark.png">
  <img src="images/options-light.png" width="560" alt="More options: name, identifier, version, entitlements, tweaks and every switch">
</picture>
</div>

**Settings** holds your Apple IDs and teams, Launch on Startup, the language, Refresh from anywhere, each phone's
details and pairing files, and a reset for when sign-in keeps failing. From there you can also export a P12 of your
certificate for SideStore, AltStore and LiveContainer, and put pairing files on the phone for the apps that need them.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/settings-dark.png">
  <img src="images/settings-light.png" width="860" alt="Settings, from the top and scrolled to the end">
</picture>
</div>

### Light and dark, in 15 languages

Sidelight follows your computer's light or dark look, and speaks Arabic, Chinese (simplified and traditional),
English, Finnish, French, German, Italian, Japanese, Polish, Russian, Spanish, Turkish, Ukrainian and Vietnamese.
Right-to-left languages are laid out correctly, and Chinese and Japanese text wraps in the right places.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/languages-dark.png">
  <img src="images/languages-light.png" width="860" alt="The install page in Japanese, Arabic and German">
</picture>
</div>

It installs any `.ipa` or `.tipa` on iPhone, iPad, Apple TV and Apple-silicon Macs. `sidelight-cli` does the same from a
terminal, plus `check` commands that spot changes on Apple's side early.

## How it compares

Every sideloader makes different trade-offs, and each of these does its own job well. This table only covers the two
things Sidelight does that most others don't. Checked against each project in December 2026.

| | Renews apps on a phone away from home | Works on Windows without iTunes |
|---|---|---|
| **Sidelight** | Yes, from the desktop app, with Tailscale built in | Yes, Set up installs Apple's device service |
| **SideStore** | Refreshes on the phone itself, on any Wi-Fi, with no computer needed (it uses one of a free Apple ID's 3 app slots) | Not needed: it runs on the phone |
| **atvloadly** | Yes, over Tailscale, as a web service run in Docker on a server, with the device's address typed in | Not needed: it runs on a server |
| **AltServer** | No (it finds devices by Bonjour, which Tailscale doesn't carry) | No, it needs iTunes and iCloud from Apple's website |
| **Sideloadly** | No | No, it needs iTunes and iCloud from Apple's website |
| **iLoader** | No (it installs SideStore and pairing files) | No, it needs iTunes from the Microsoft Store |

## How it's tested

Changes are built and tested on both a Mac with Apple silicon (macOS 27) and a Windows 11 PC before they're merged.

| Check | What it covers |
|---|---|
| **286 automated tests** | Apple's sign-in and developer replies (recorded, so they run without an account), the file formats Sidelight reads and writes, signing, saved accounts, update planning, Auto Refresh's timing, and the connection to a phone away from home. |
| **Every screen, picture by picture** | Each of the app's screens and boxes is drawn in dark and light, in English and German, and compared against reference screenshots whenever a change could affect them. The longest languages are checked to fit. |
| **Real devices** | Everything that touches a phone was tried on a real iPad Air on iOS 27.2.1: installs, updates, Auto Refresh with and without the cable, and Refresh from anywhere from another network, locked and unlocked. Apple TV pairing, installs and Auto Refresh were tried on an Apple TV 4K, and Sidelight updating itself on both computers. |

Each feature's [document](../docs/README.md) says exactly how it was tested and what was measured. The times and
sizes on this page were all measured.

## Getting started

1. Install Sidelight and open it. On Windows without iTunes, press **Set up** on the main page first. The Windows
   downloads aren't code-signed yet, so Windows may say "Windows protected your PC" the first time: click
   **More info**, then **Run anyway** ([Code signing policy](../docs/code-signing.md)).
2. Plug in your iPhone or iPad and tap **Trust** on it.
3. Drop an `.ipa` on the window (or click it to choose one), and sign in with your Apple ID when asked.
4. Leave **Auto Refresh** on and press **Install**.
5. On iOS 16 and later, turn on Developer Mode the first time: Settings, Privacy & Security, Developer Mode.

To keep apps signed while the phone is away, open Settings and switch on **Refresh from anywhere**.

When a new version is out, Sidelight offers it first; **Update** downloads it from GitHub, checks it and opens
Sidelight again, with your settings and apps as they were.

<details>
<summary><b>Downloads in full</b></summary>

| Computer | File |
|---|---|
| Mac | `Sidelight-macos-universal.dmg`: open it and drag Sidelight into Applications |
| Windows 11 (x64) | `Sidelight-windows-x86_64-setup.exe`, the installer |
| Windows 11 (x64), no install | `Sidelight-windows-x86_64-portable.zip`: unpack the whole zip, as the two programs inside have to stay together |
| Command line | `sidelight-cli` for each, on the same page |

Windows code signing is planned through SignPath Foundation. See the [Code signing policy](../docs/code-signing.md).

The Mac app and both Windows downloads update themselves. Copies built from the source don't look for updates.

</details>

<details>
<summary><b>Moving from Impactor</b></summary>

Quit Impactor first, then open Sidelight. On its first launch Sidelight brings over Impactor's sign-ins, the apps it was
keeping signed, paired phones and Launch on Startup, so nothing needs setting up again. Afterwards uninstall Impactor
(on a Mac, move it to the Bin), so the two don't both try to renew the same apps.

</details>

## Apple ID and Apple's limits

> [!IMPORTANT]
> Sidelight signs apps with your Apple ID, the same way Xcode does. Apple decides what that Apple ID may do. In 2026
> Apple has stopped some free Apple IDs from signing apps ("The provisioning profile is banned"), with every
> sideloading tool and with Xcode itself, without explaining why. Sidelight keeps its requests to Apple to a minimum,
> but it can't prevent this, and nobody outside Apple can undo it. If you'd rather not risk your main Apple ID, use a
> separate Apple ID just for sideloading. Too many failed sign-ins in a short time make Apple lock an account; if that
> happens, stop trying and unlock it at iforgot.apple.com.

With a free Apple ID, apps are signed for 7 days, with at most 3 apps on a device at once and 10 new App IDs a week.
Those limits are Apple's. A paid developer account signs apps for a year.

## Privacy

Sidelight talks to Apple, the anisette server it signs in through, and your own devices. If you switch them on, it
also talks to your own Tailscale account (Refresh from anywhere) and, on a Mac, Reminders. On Windows it reaches Apple's
download servers only when you press Set up. At start and once a day it asks GitHub whether a newer Sidelight is out,
sending nothing about you or your devices (Settings, **Check for Updates**, switches this off). There's no usage
counting and no crash reporting, and Sidelight's own log leaves out emails, your home folder, certificate names and
phone names.
→ [What Sidelight contacts](../docs/apple-changes.md#what-sidelight-contacts)

## More

- [Documentation](../docs/README.md): how every feature works, its limits and how it was tested
- [Troubleshooting](../docs/troubleshooting.md): problems you might run into, and what to do
- [Discussions](https://github.com/second-light/Sidelight/discussions): ask questions, throw ideas around, or show off your setup
- [Code signing policy](../docs/code-signing.md): how the downloads are signed, and by whom
- [Changelog](../CHANGELOG.md): every change
- [Building](../BUILDING.md): building on macOS and Windows, the tests and the test switches
- **Translating:** every language is a file in [`locales/`](../locales). To add one, copy `en.toml` to
  `<language code>.toml` and translate the text on the right of each line.

## Support

Sidelight is free. If it's useful to you, you can [leave a tip on Ko-fi](https://ko-fi.com/secondlight). Starring the
repository helps other people find it too.

## Acknowledgements

Sidelight began from [Impactor](https://github.com/claration/impactor) by CLARATION (MIT licence). It also builds on:

- [SideStore's apple-private-apis](https://github.com/SideStore/apple-private-apis): Apple's sign-in and anisette
- [gms.py](https://gist.github.com/JJTech0130/049716196f5f1751b8944d93e73d3452): sign-in references
- [isideload](https://github.com/nab138/isideload): getting the Xcode token
- [Sideloader](https://github.com/Dadoum/Sideloader) and [PyDunk](https://github.com/nythepegasus/PyDunk): Apple
  developer service references
- [idevice](https://github.com/jkcoxson/idevice) and [jktcp](https://crates.io/crates/jktcp): talking to iPhones and
  iPads, and the TCP stack inside the RemotePairing tunnel
- [apple-codesign-rs](https://github.com/indygreg/apple-platform-rs): code signing
- [Tailscale](https://github.com/tailscale/tailscale): `tsnet`, inside Refresh from anywhere
- [atvloadly](https://github.com/bitxeno/atvloadly) and [iOS-OTA](https://github.com/lyo-zjz/iOS-OTA): showed that
  the RemotePairing port can move
- [iced](https://github.com/iced-rs/iced): the interface
- [Inter](https://rsms.me/inter/) and [Hack](https://sourcefoundry.org/hack/): the typefaces

## Licence

MIT, see [LICENSE](../LICENSE). Libraries in `3rdparty/` keep their own licences, in their folders. The Tailscale
helper's Go modules are listed with their licences in `tools/sidelight-tailnet/THIRD_PARTY_LICENSES.txt`, which comes
with every download.
