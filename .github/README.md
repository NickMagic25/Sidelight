<div align="center">

<img src="images/icon.png" width="112" alt="Sidelight's icon">

# Sidelight

**Sideload apps onto your iPhone, iPad and Apple TV from a Mac or Windows PC.**<br>
Big updates in seconds, apps that stay signed even when your phone's not home, and no iTunes on Windows.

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
| **Updates in seconds** | Only what changed gets sent. A 7.1 GB game update went across and installed in 2 seconds. |
| **Refresh from anywhere** | Your apps get renewed while your phone's at work, in a hotel or at a friend's. Tailscale's built in. |
| **Install from your phone** | Found an app while you're out? Send it from Safari on your iPhone or iPad and your computer at home installs it. |
| **Sign-in that works** | Verification codes actually turn up, even on accounts that only get them by text. If sign-in breaks, it fixes itself. |
| **Windows without iTunes** | One Set up button grabs Apple's device service straight from Apple. That's it. |
| **Apple TV** | Pair over Wi-Fi with the code on your TV, then install apps and keep them renewed. No cable. |
| **Your own certificate** | Got a .p12 and a profile? Install with them on iPhone, iPad, Apple TV or Mac. No Apple ID, no 7-day renewals. |
| **Auto Refresh you can leave alone** | Renews apps before the 7 days are up, over cable or Wi-Fi, and tells you if it can't. |
| **Your saves stay put** | Installing over another tool's copy keeps the app's keychain, so your game progress doesn't vanish. |
| **No gigabytes left behind** | Every temp copy of an app gets cleaned up, even ones a crash left behind. |
| **Plug in and go** | Asks your phone to trust the computer for you, then sets it up so you can ditch the cable. |
| **Command line too** | Prefer the terminal? `sidelight-cli` comes with every release for Mac and Windows: sign and install apps, manage your Apple ID and pair devices, Apple TV included. |

## Features

### Updates in seconds

Most sideloaders send the whole app every single time, even if only a couple of files changed. Sidelight remembers
what's already on your phone and only sends what's different.

| A 7.1 GB game on an iPad Air | Time |
|---|---|
| First install | 5 min 38 s |
| Update after a small change | 1 min 39 s |
| ...of which sending and installing | **2 s** |

The rest of the update time is your computer unpacking and signing the app, which every install has to do anyway.
There's nothing to switch on. If the copy on your phone doesn't match (say you installed it another way, or from another
computer), Sidelight notices and sends the whole thing instead. → [How it works](../docs/fast-update.md)

### Refresh from anywhere

Apps signed with a free Apple ID stop opening after 7 days, so normally you'd have to get your phone back to your
computer before then. Sidelight renews them while you're out.

It uses Apple's own RemotePairing connection (the one Xcode uses), sent over the internet by
[Tailscale](https://tailscale.com), which comes built into Sidelight. No server to run, no Docker, no router settings
and no addresses to type in. Switch it on in Settings, scan the QR code with Tailscale on your phone, and tap Trust.
After that your phone just needs Tailscale and any Wi-Fi, and your computer stays on at home with Sidelight sitting in
the menu bar or tray.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/anywhere-dark.png">
  <img src="images/anywhere-light.png" width="860" alt="Refresh from anywhere in Settings: the QR code to sign in to Tailscale, then signed in with two phones">
</picture>
</div>

In testing, a renewal from another network took 16 seconds from opening Sidelight, and 11 seconds with the phone locked
the whole time.

> [!NOTE]
> Mobile data on its own won't do it: iOS only opens the connection Sidelight needs while the phone's on Wi-Fi.
> Any Wi-Fi works though, even another phone's hotspot.

→ [How it works](../docs/refresh-from-anywhere.md)

### Install from your phone

Found an app you want while you're away from your computer? Switch on Install from your phone and Sidelight puts a
small page on your own Tailscale network. Open it on your iPhone or iPad (it goes on your Home Screen with Sidelight's
icon), pick the app from Files, and your computer at home signs it and installs it, onto that phone or another of yours.
An update to an app Sidelight installed replaces it, so your data stays.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/phone-install-dark.png">
  <img src="images/phone-install-light.png" width="860" alt="Sidelight's page on an iPhone and an iPad: choosing an app, then installing it">
</picture>
</div>

Only your own devices on your Tailscale account can open the page, and it uses the same set-up as Refresh from
anywhere, so there's nothing else to install. → [How it works](../docs/install-from-your-phone.md)

### Auto Refresh you can leave alone

Leave Auto Refresh on when you install an app and Sidelight renews it before the 7 days run out. Cable pulled out? It
carries on over Wi-Fi. If a renewal fails, it tries again after 30 minutes, then less often, up to every 6 hours. Two
days before an app would stop opening you get a notification, and on a Mac a reminder can pop up on your phone through
the Reminders app. It'll never put an older version back over one you've installed since.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/install-dark.png">
  <img src="images/install-light.png" width="560" alt="The install page with Auto Refresh switched on">
</picture>
</div>

→ [How it works](../docs/auto-refresh.md)

### Sign-in that works

Apple changed what it accepts at sign-in, and for loads of people the verification code stopped turning up, or the code
box just kept coming back. Sidelight signs in the same way a current Mac does, so codes arrive again, even on accounts
that only get them by text. Type a wrong or late code and it asks again with Apple's reason, instead of getting stuck.
If the computer's sign-in identity goes bad, Sidelight makes a fresh one and carries on.

If Apple blocks one way of signing in, Sidelight moves on to the next one on its list and remembers the one that worked,
so a change on Apple's end doesn't mean waiting around for an update.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/code-dark.png">
  <img src="images/code-light.png" width="420" alt="The Apple ID sign-in window asking for the verification code">
</picture>
</div>

→ [How it works](../docs/sign-in.md)

### Windows without iTunes

Windows needs Apple's device service to talk to an iPhone, and normally that means installing iTunes. On a PC without
it, Sidelight shows a **Set up** button on the main page. It downloads Apple Mobile Device Support (about 40 MB)
straight from Apple, checks Apple's signature and installs it. If the service restarts or gets swapped out later,
Sidelight reconnects to your phone by itself. No restart needed.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/setup-dark.png">
  <img src="images/setup-light.png" width="560" alt="The main page on a PC without Apple's device service, with the Set up button">
</picture>
</div>

→ [How it works](../docs/windows-device-service.md)

### Apple TV

On your Apple TV, go to Settings, then Remotes and Devices, then Remote App and Devices. In Sidelight, pick **Add an
Apple TV…** from the device menu and type in the code the TV shows. After that the TV shows up in the device menu just
like a phone: drop a tvOS app on the window to install it, and Auto Refresh keeps it renewed, even while the TV's
asleep. The TV and the computer need to be on the same Wi-Fi. → [How it works](../docs/apple-tv.md)

### Your own certificate

Got your own signing certificate (a `.p12` and its profile), from a paid developer account or a seller? Add it in
Settings and Sidelight installs with it on an iPhone, iPad, Apple TV or Mac, with no Apple ID and nothing to renew
until it runs out, usually a year. It picks the right profile for each device, and if one's missing it tells you
which, with the device's ID ready to copy. → [How it works](../docs/own-certificate.md)

### Your saves stay put

Some apps, games especially, keep their save key in the keychain. Install over a copy another tool put there and the app
usually can't read that key any more, so it starts from scratch. Sidelight signs the new copy so it still can. If the
copy on your phone came from a different Apple ID, Sidelight checks with you first.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/other-id-dark.png">
  <img src="images/other-id-light.png" width="560" alt="Sidelight asking before installing over a copy from another Apple ID">
</picture>
</div>

→ [How it works](../docs/keychain.md)

### Plug in and go

Plug in a phone that doesn't trust your computer yet and Sidelight asks it to, then shows you what to tap. Once it's
trusted, Sidelight switches on the phone's own setting for being found over Wi-Fi, so after that the cable's optional.
Settings shows whether the phone's ready to go without it.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/trust-dark.png">
  <img src="images/trust-light.png" width="860" alt="The main page asking for Trust on the phone, and Settings showing the phone ready without the cable">
</picture>
</div>

→ [Trust](../docs/trust.md) · [Without the cable](../docs/without-the-cable.md)

### No gigabytes left behind

Every install unpacks the app into a temp folder first, and for a big game that copy can be 12 to 16 GB. Sidelight
deletes each one as soon as the install's done, and clears out any that a crash left lying around. → [How it
works](../docs/work-folders.md)

## Make it yours

**More options** on the install page lets you tweak an app before it goes on:

- Rename it, or change its bundle ID and version.
- Force File Sharing, iPad full screen, Game Mode, ProMotion or Liquid Glass, and add your own entitlements.
- Inject `.deb` and `.dylib` tweaks, add `.framework`, `.bundle` and `.appex` folders, and swap Cydia Substrate for
  ElleKit.
- Install without a signature for jailbroken devices and TrollStore, or leave an app signed the way it already is.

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

**Settings** is where your Apple IDs and teams live, along with Launch on Startup, the language, Refresh from anywhere and
installing from your phone, each phone's details and pairing files, and a reset for when sign-in keeps failing. You can also export a P12 of your
certificate from there for SideStore, AltStore and LiveContainer, and put pairing files on your phone for the apps that
need them.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/settings-dark.png">
  <img src="images/settings-light.png" width="860" alt="Settings, from the top and scrolled to the end">
</picture>
</div>

### Light and dark, in 15 languages

Sidelight follows your computer's light or dark mode, and comes in Arabic, Chinese (simplified and traditional),
English, Finnish, French, German, Italian, Japanese, Polish, Russian, Spanish, Turkish, Ukrainian and Vietnamese.
Right-to-left languages are laid out properly, and Chinese and Japanese text wraps where it should.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/languages-dark.png">
  <img src="images/languages-light.png" width="860" alt="The install page in Japanese, Arabic and German">
</picture>
</div>

It installs any `.ipa` or `.tipa` on iPhone, iPad, Apple TV and Apple-silicon Macs. If you'd rather use a terminal,
`sidelight-cli` does the same, plus `check` commands that catch changes on Apple's side early.

## How it compares

Every sideloader does things a bit differently, and they're all good at what they do. This table just covers the two
things Sidelight does that most others don't. Checked against each one in December 2026.

| | Renews apps on a phone away from home | Works on Windows without iTunes |
|---|---|---|
| **Sidelight** | Yes, from the desktop app, with Tailscale built in | Yes, Set up installs Apple's device service |
| **SideStore** | Refreshes on the phone itself, on any Wi-Fi, with no computer needed (it uses one of a free Apple ID's 3 app slots) | Not needed: it runs on the phone |
| **atvloadly** | Yes, over Tailscale, as a web service run in Docker on a server, with the device's address typed in | Not needed: it runs on a server |
| **AltServer** | No (it finds devices by Bonjour, which Tailscale doesn't carry) | No, it needs iTunes and iCloud from Apple's website |
| **Sideloadly** | No | No, it needs iTunes and iCloud from Apple's website |
| **iLoader** | No (it installs SideStore and pairing files) | No, it needs iTunes from the Microsoft Store |

## How it's tested

Every change gets built and tested on a Mac with Apple silicon (macOS 27) and a Windows 11 PC before it goes in.

| Check | What it covers |
|---|---|
| **399 automated tests** | Apple's sign-in and developer replies (recorded, so they run without an account), the file formats Sidelight reads and writes, signing, saved accounts, update planning, Auto Refresh's timing, and the connection to a phone away from home. |
| **Every screen, picture by picture** | Every screen and box in the app is drawn in dark and light, in English and German, and compared with reference screenshots whenever a change could touch it. The longest languages get checked to make sure they fit. |
| **Real devices** | Everything that touches a phone was tried on a real iPad Air on iOS 27.2.1: installs, updates, Auto Refresh with and without the cable, and Refresh from anywhere from another network, locked and unlocked. Install from your phone was tried from the iPad and an iPhone, to a Mac and to a Windows PC. Apple TV pairing, installs and Auto Refresh were tried on an Apple TV 4K, and Sidelight updating itself on both computers. |

Each feature's [document](../docs/README.md) says exactly how it was tested and what was measured. Every time and size
on this page was actually measured.

## Getting started

1. Download Sidelight and open it. On Windows without iTunes, hit **Set up** on the main page first. The Windows
   downloads aren't code-signed yet, so Windows might say "Windows protected your PC" the first time. Click
   **More info**, then **Run anyway** ([Code signing policy](../docs/code-signing.md)).
2. Plug in your iPhone or iPad and tap **Trust** on it.
3. Drop an `.ipa` on the window (or click it to pick one), and sign in with your Apple ID when it asks.
4. Leave **Auto Refresh** on and hit **Install**.
5. On iOS 16 and later, turn on Developer Mode the first time: Settings, Privacy & Security, Developer Mode.

Want your apps kept signed while your phone's out and about? Open Settings and switch on **Refresh from anywhere**.
Then switch on **Install from your phone** under it to send apps from your phone too.

Prefer the terminal? Grab `sidelight-cli` from the same release page and run `sidelight-cli --help` to see everything it can do.

When a new version comes out, Sidelight lets you know. Hit **Update** and it downloads it from GitHub, checks it and
reopens, with your settings and apps exactly as they were.

<details>
<summary><b>Downloads in full</b></summary>

| Computer | File |
|---|---|
| Mac | `Sidelight-macos-universal.dmg`: open it and drag Sidelight into Applications |
| Windows 11 (x64) | `Sidelight-windows-x86_64-setup.exe`, the installer |
| Windows 11 (x64), no install | `Sidelight-windows-x86_64-portable.zip`: unzip all of it, since the two programs inside need to stay together |
| Command line | `sidelight-cli` for each, on the same page |

Windows code signing is planned through SignPath Foundation. See the [Code signing policy](../docs/code-signing.md).

The Mac app and both Windows downloads update themselves. Copies built from the source don't check for updates.

</details>

<details>
<summary><b>Moving from Impactor</b></summary>

Quit Impactor first, then open Sidelight. The first time it opens, Sidelight brings over Impactor's sign-ins, the apps
it was keeping signed, paired phones and Launch on Startup, so there's nothing to set up again. Then uninstall Impactor
(on a Mac, drag it to the Bin) so the two don't both try to renew the same apps.

</details>

## Apple ID and Apple's limits

> [!IMPORTANT]
> Sidelight signs apps with your Apple ID, the same way Xcode does, and Apple decides what that Apple ID's allowed to
> do. In 2026 Apple has stopped some free Apple IDs from signing apps ("The provisioning profile is banned"), with every
> sideloading tool and even Xcode itself, and hasn't said why. Sidelight keeps its requests to Apple to a minimum, but it
> can't stop this happening, and nobody outside Apple can undo it. If you don't want to risk your main Apple ID, use a
> separate one just for sideloading. Too many failed sign-ins in a short time will get an account locked by Apple. If
> that happens, stop trying and unlock it at iforgot.apple.com.

With a free Apple ID, apps are signed for 7 days, you can have 3 apps on a device at once, and you get 10 new App IDs a
week. Those limits are Apple's, not Sidelight's. A paid developer account signs apps for a year.

## Privacy

Sidelight talks to Apple, the anisette server it signs in through, and your own devices. If you switch them on, it also
talks to your own Tailscale account (Refresh from anywhere) and, on a Mac, Reminders. Install from your phone's page
can only be opened by your own devices on your Tailscale account, and nothing is opened on your home network or the
internet. If you add your own certificate,
it asks Apple whether it's been revoked, the same question an iPhone asks when an app opens. On Windows it only reaches Apple's
download servers when you hit Set up. When it starts, and once a day after that, it asks GitHub if there's a newer
version, without sending anything about you or your devices (Settings, **Check for Updates**, turns this off). No usage
tracking, no crash reporting, and Sidelight's own log leaves out emails, your home folder, certificate names and phone
names.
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

Sidelight's free. If it's useful to you, you can [leave a tip on Ko-fi](https://ko-fi.com/secondlight). Starring the
repo helps other people find it too.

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
