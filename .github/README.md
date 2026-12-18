<div align="center">

<img src="images/icon.png" width="112" alt="Sidelight's icon">

# Sidelight

**Sideload apps onto your Apple devices from Mac or Windows.**<br>
Big updates in seconds, apps that stay signed even when your phone's not home, and no iTunes on Windows.

<a href="https://github.com/second-light/sidelight/releases/latest/download/Sidelight-macos-universal.dmg"><img src="images/download-mac.png" width="276" alt="Download for Mac"></a>
<a href="https://github.com/second-light/sidelight/releases/latest/download/Sidelight-windows-x86_64-setup.exe"><img src="images/download-windows.png" width="276" alt="Download for Windows"></a>
<a href="#linux-is-coming-soon"><img src="images/download-linux.png" width="276" alt="Linux: coming soon"></a>

[![Latest release](https://img.shields.io/github/v/release/second-light/sidelight?style=flat&labelColor=2d333b&color=2c60d6&label=release)](https://github.com/second-light/sidelight/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/second-light/sidelight/total?style=flat&labelColor=2d333b&color=2c60d6)](https://github.com/second-light/sidelight/releases)
[![Licence: GPL-3.0](https://img.shields.io/github/license/second-light/sidelight?style=flat&labelColor=2d333b&color=2c60d6&label=licence)](../LICENSE)
[![Support on Ko-fi](images/support-badge.svg)](https://ko-fi.com/secondlight)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/hero-dark.png">
  <img src="images/hero-light.png" width="880" alt="Sidelight's main page, install page and Settings, in light and dark">
</picture>

[Features](#features) · [Make it yours](#make-it-yours) · [Linux coming soon](#linux-is-coming-soon) · [How it compares](#how-it-compares) · [Getting started](#getting-started) · [Docs](../docs/README.md) · [Support](#support-sidelight)

</div>

## At a glance

> [!TIP]
> **No certificate to buy.** Most people pay for a certificate or a developer account just to get past the free Apple
> ID's 7 days. Sidelight renews your apps by itself before the 7 days are up, over cable or Wi-Fi at home, and with
> Refresh from anywhere while your phone's at work, in a hotel or at a friend's. So with a free Apple ID your apps just
> keep working. There's nothing to pay Apple, and no shared certificate that can get revoked and take every app it
> signed down with it. All it needs is your computer left on with Sidelight running, Tailscale set up once, and your
> phone on Wi-Fi. Apple's limit of 3 apps at a time still applies.

| Feature&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp; | In short |
|:--|:--|
| <a href="#auto-refresh-you-can-leave-alone"><img src="images/icon-auto-refresh.svg" width="24" alt="More about Auto Refresh you can leave alone" title="More about Auto Refresh you can leave alone" align="top"></a>&nbsp;&nbsp;**Auto Refresh you can leave alone** | Renews your apps before the 7 days are up, over cable or Wi-Fi, and tells you if it can't. |
| <a href="#app-updates"><img src="images/icon-app-updates.svg" width="24" alt="More about App Updates" title="More about App Updates" align="top"></a>&nbsp;&nbsp;**App Updates** | Paste an app's GitHub page, or an AltStore, SideStore or Feather source, once. Sidelight installs the app, then keeps it up to date by itself, and your app data stays as it was. |
| <a href="#updates-in-seconds"><img src="images/icon-fast-update.svg" width="24" alt="More about Updates in seconds" title="More about Updates in seconds" align="top"></a>&nbsp;&nbsp;**Updates in seconds** | Only what changed gets sent. A 7.1 GB game update went across and installed in 2 seconds. |
| <a href="#sign-in-that-works"><img src="images/icon-sign-in.svg" width="24" alt="More about Sign-in that works" title="More about Sign-in that works" align="top"></a>&nbsp;&nbsp;**Sign-in that works** | Verification codes actually turn up, even on accounts that only get them by text. If sign-in breaks, it fixes itself. |
| <a href="#plug-in-and-go"><img src="images/icon-plug-in.svg" width="24" alt="More about Plug in and go" title="More about Plug in and go" align="top"></a>&nbsp;&nbsp;**Plug in and&nbsp;go** | Asks your phone to trust your computer for you, then sets it up so you can ditch the cable. |
| <a href="#windows-without-itunes"><img src="images/icon-windows-setup.svg" width="24" alt="More about Windows without iTunes" title="More about Windows without iTunes" align="top"></a>&nbsp;&nbsp;**Windows without iTunes** | One Set up button grabs Apple's device service straight from Apple. That's it. |
| <a href="#your-saves-stay-put"><img src="images/icon-saves.svg" width="24" alt="More about Your saves stay put" title="More about Your saves stay put" align="top"></a>&nbsp;&nbsp;**Your saves stay put** | Installing over another sideloader's copy keeps the app's keychain, so you don't lose your progress. |
| <a href="#no-gigabytes-left-behind"><img src="images/icon-clean-up.svg" width="24" alt="More about No gigabytes left behind" title="More about No gigabytes left behind" align="top"></a>&nbsp;&nbsp;**No gigabytes left behind** | Every temporary copy of an app gets deleted, even ones a crash left lying around. |
| <a href="#refresh-from-anywhere"><img src="images/icon-anywhere.svg" width="24" alt="More about Refresh from anywhere" title="More about Refresh from anywhere" align="top"></a>&nbsp;&nbsp;**Refresh from anywhere** | Your apps get renewed while your phone's at work, in a hotel or at a friend's. Tailscale's built in. |
| <a href="#install-from-your-phone"><img src="images/icon-phone-install.svg" width="24" alt="More about Install from your phone" title="More about Install from your phone" align="top"></a>&nbsp;&nbsp;**Install from your phone** | Found an app while you're out? Send it straight to your computer at home and it'll install it on your phone. |
| <a href="#apple-tv"><img src="images/icon-apple-tv.svg" width="24" alt="More about Apple TV" title="More about Apple TV" align="top"></a>&nbsp;&nbsp;**Apple TV** | Pair over Wi-Fi, then install apps and keep them renewed. No cable needed. |
| <a href="#your-own-certificate"><img src="images/icon-certificate.svg" width="24" alt="More about Your own certificate" title="More about Your own certificate" align="top"></a>&nbsp;&nbsp;**Your own certificate** | Install with your own .p12 and profile on any of your Apple devices, Macs included. |
| <a href="#command-line-too"><img src="images/icon-command-line.svg" width="24" alt="More about Command line too" title="More about Command line too" align="top"></a>&nbsp;&nbsp;**Command line too** | `sidelight-cli` comes with every release for Mac and Windows. It signs and installs apps, manages your Apple ID and pairs devices, Apple TV included. |

## Features

### Auto Refresh you can leave alone

Leave Auto Refresh on when you install an app and Sidelight renews it before the 7 days run out. Cable pulled out? It
carries on over Wi-Fi. If a renewal fails, it tries again after 30 minutes, then less often, until it's trying every 6
hours. Two days before an app would stop opening you get a notification, and on a Mac a reminder can pop up on your
phone through the Reminders app. It'll never put an older version back over one you've installed since.

<a href="../docs/auto-refresh.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/install-dark.png">
  <img src="images/install-light.png" width="628" alt="The install page with Auto Refresh switched on">
</picture>
</div>

### App Updates

Loads of sideloaded apps put their new versions on GitHub, or list them in an AltStore, SideStore or Feather source.
Hit **Paste a link** under the drop area and paste the app's GitHub page or the source's link. For a source, pick the
app from its list; apps that won't run on your device are greyed out with the reason. Sidelight installs the newest
version for you, then keeps an eye on the page or source and puts every new version on by itself, and your app data
stays as it was. Your phone only updates while it's plugged in to charge, so an app you're using doesn't get closed on
you, and the **App Updates** menu in the menu bar or tray lets you check right away or stop. Every download is checked
against GitHub's or the source's checksum, and Sidelight never puts an older version or a different app over yours.

<a href="../docs/app-updates.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/github-dark.png">
  <img src="images/github-light.png" width="880" alt="Installing from a GitHub page: picking the app's file, then the install page with Updates from GitHub switched on">
</picture>
</div>

### Updates in seconds

Most sideloaders send the whole app every single time, even if only a couple of files changed. Sidelight remembers
what's already on your phone and only sends what's different. There's nothing to switch on.

| A 7.1 GB game on an iPad Air | Time |
|---|---|
| First install | 5 min 38 s |
| Update after a small change | 1 min 39 s |
| ...of which sending and installing | **2 s** |

The rest of the update time is your computer unpacking and signing the app, which every install has to do anyway. If
the copy on your phone doesn't match (say you installed it another way, or from another computer), Sidelight notices
and sends the whole thing instead.

<a href="../docs/fast-update.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

### Sign-in that works

Apple changed what it accepts at sign-in, and for loads of people the verification code stopped turning up, or the code
box just kept coming back. Sidelight signs in the same way a current Mac does, so codes turn up again, even on accounts
that only get them by text. Type a wrong or expired code and it asks again with Apple's reason, instead of getting
stuck. If your computer's sign-in identity goes bad, Sidelight makes a fresh one and carries on.

If Apple blocks one way of signing in, Sidelight moves on to the next one on its list and remembers the one that worked,
so a change on Apple's end doesn't mean waiting around for an update.

<a href="../docs/sign-in.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/code-dark.png">
  <img src="images/code-light.png" width="490" alt="The Apple ID sign-in window asking for the verification code">
</picture>
</div>

### Plug in and go

Plug in a phone that doesn't trust your computer yet and Sidelight asks it to, then shows you what to tap. Once it's
trusted, Sidelight switches on the phone's own setting for being
[found over Wi-Fi](../docs/without-the-cable.md), so from then on the cable's optional. Settings shows whether each
phone's ready to go without it.

<a href="../docs/trust.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/trust-dark.png">
  <img src="images/trust-light.png" width="880" alt="The main page asking for Trust on the phone, and Settings showing the phone ready without the cable">
</picture>
</div>

### Windows without iTunes

Windows needs Apple's device service to talk to your phone, and normally that means installing iTunes. On a PC without
it, Sidelight shows a **Set up** button on the main page. It downloads Apple Mobile Device Support (about 40 MB)
straight from Apple, checks Apple's signature and installs it. If the service restarts or gets swapped out later,
Sidelight reconnects to your phone by itself, with no restart needed.

<a href="../docs/windows-device-service.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/setup-dark.png">
  <img src="images/setup-light.png" width="628" alt="The main page on a PC without Apple's device service, with the Set up button">
</picture>
</div>

### Your saves stay put

Some apps, games especially, keep the key to your progress in the keychain. Install over a copy another sideloader put
there and the app usually can't read that key any more, so it starts from scratch. Sidelight signs the new copy so it
still can. If the copy on your phone came from a different Apple ID, Sidelight checks with you first.

<a href="../docs/keychain.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/other-id-dark.png">
  <img src="images/other-id-light.png" width="628" alt="Sidelight asking before installing over a copy from another Apple ID">
</picture>
</div>

### No gigabytes left behind

Every install unpacks the app into a temp folder first, and for a big game that copy can be 12 to 16 GB. Sidelight
deletes each one as soon as the install's done, and clears out any that a crash left lying around.

<a href="../docs/work-folders.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

### Refresh from anywhere

Apps signed with a free Apple ID stop opening after 7 days, so normally you'd have to get your phone back to your
computer before then. Sidelight renews them while you're out.

It uses Apple's own RemotePairing connection (the one Xcode uses), sent over the internet by
[Tailscale](https://tailscale.com), which comes built into Sidelight. No server to run, no Docker, no router settings
and no addresses to type in. Switch it on in Settings, scan the QR code with Tailscale on your phone, and tap Trust.
**Show me how**, right beside the switch, walks you through it. After that your phone just needs Tailscale and any
Wi-Fi, and your computer stays on at home with Sidelight sitting in the menu bar or tray.

In testing, a renewal from another network took 16 seconds from opening Sidelight, and 11 seconds with the phone locked
the whole time.

> [!NOTE]
> Mobile data on its own won't do it: iOS only opens the connection Sidelight needs while the phone's on Wi-Fi.
> Any Wi-Fi works though, even another phone's hotspot.

<a href="../docs/refresh-from-anywhere.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/anywhere-dark.png">
  <img src="images/anywhere-light.png" width="880" alt="Refresh from anywhere in Settings: the QR code to sign in to Tailscale, then signed in with two phones">
</picture>
</div>

### Install from your phone

Found an app you want while you're away from your computer? Switch on Install from your phone and Sidelight puts a
small page on your own Tailscale network. Pick the app on your phone, and your computer at home signs it and installs
it, onto that phone or any of your other devices.

<a href="#install-from-your-phone"><img src="images/step-1.svg" width="24" align="absmiddle" alt="1"></a> **Switch it
on.** In Settings, under Refresh from anywhere, switch on **Install from your phone**. Then scan the QR code with your
phone's camera.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/phone-step-qr-dark.png">
  <img src="images/phone-step-qr-light.png" width="585" alt="Install from your phone switched on in Settings, with the page's QR code">
</picture>
</div>

<a href="#install-from-your-phone"><img src="images/step-2.svg" width="24" align="absmiddle" alt="2"></a> **Sidelight's
page opens in Safari.**

<div align="center">
<img src="images/phone-step-page.png" width="300" alt="Sidelight's page on an iPhone: Choose an app to install">
</div>

<a href="#install-from-your-phone"><img src="images/step-3.svg" width="24" align="absmiddle" alt="3"></a> **Put it on
your Home Screen.** Tap Share, then **Add to Home Screen**. It gets Sidelight's icon and opens full screen, like an app.

<div align="center">
<img src="images/phone-step-home.png" width="300" alt="Sidelight's icon on an iPhone's Home Screen">
</div>

<a href="#install-from-your-phone"><img src="images/step-4.svg" width="24" align="absmiddle" alt="4"></a> **Pick the
app.** Download the app in Safari first, then tap **Choose App…** on Sidelight's page and pick it in Files.

<div align="center">
<img src="images/phone-step-files.png" width="300" alt="Files open from Sidelight's page, showing two apps to pick from">
</div>

<a href="#install-from-your-phone"><img src="images/step-5.svg" width="24" align="absmiddle" alt="5"></a> **Install
it.** Check where it's going and tap **Install**. Your computer does the rest, and you can lock your phone while it
works. If Sidelight installed the app before, the new version replaces it and your app data stays as it was.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/phone-install-dark.png">
  <img src="images/phone-install-light.png" width="860" alt="Sidelight's page on an iPhone and an iPad: choosing an app, then installing it">
</picture>
</div>

Only your own devices on your Tailscale account can open the page, and it uses the same set-up as Refresh from
anywhere, so there's nothing else to install.

<a href="../docs/install-from-your-phone.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

### Apple TV

On your Apple TV, go to Settings, then Remotes and Devices, then Remote App and Devices. In Sidelight, pick **Add an
Apple TV…** from the device menu and type in the code it shows. From then on it's in the device menu just like a
phone. Drop a tvOS app on the window to install it, and Auto Refresh keeps it renewed, even while it's asleep. Your
Apple TV and your computer need to be on the same Wi-Fi.

<a href="../docs/apple-tv.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

### Your own certificate

Got your own signing certificate (a `.p12` and its profile), from a paid developer account or a seller? Add it in
Settings and Sidelight installs with it on your Apple devices, Macs included, with nothing to renew until it runs out,
usually after a year. It picks the right profile for each device, and if one's missing it tells you which, with the
device's ID ready to copy.

<a href="../docs/own-certificate.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/certificate-dark.png">
  <img src="images/certificate-light.png" width="880" alt="A certificate and its two profiles in Settings, then the install page signing with it">
</picture>
</div>

### Command line too

Prefer the terminal? `sidelight-cli` comes with every release for Mac and Windows. It signs and installs apps, manages
your Apple ID and pairs devices, Apple TV included, and its `check` commands catch changes on Apple's side early. Run
`sidelight-cli --help` to see everything it can do.

## Make it yours

Sidelight installs any `.ipa` or `.tipa` on your Apple devices, Apple-silicon Macs included. **More options** on the
install page lets you tweak an app before it goes on:

- Rename it, or change its bundle ID and version.
- Force File Sharing, iPad full screen, Game Mode, ProMotion or Liquid Glass, and add your own entitlements.
- Inject `.deb` and `.dylib` tweaks, add `.framework`, `.bundle` and `.appex` folders, and swap Cydia Substrate for
  ElleKit.
- Install without a signature for jailbroken devices and TrollStore, or leave an app signed the way it already is.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/options-dark.png">
  <img src="images/options-light.png" width="628" alt="More options: name, identifier, version, entitlements, tweaks and every switch">
</picture>
</div>

**Settings** is where your Apple IDs, teams and certificates live, along with Launch on Startup, the language, Refresh
from anywhere and Install from your phone, each phone's details and pairing files, and a reset for when sign-in keeps
failing. You can also export a P12 of your certificate from there for SideStore, AltStore and LiveContainer, and put
pairing files on your phone for the apps that need them.

If you'd rather not have the icon in your menu bar or tray, switch off **Show in Menu Bar** (**Show in System Tray** on
Windows) and Sidelight keeps refreshing in the background with no icon.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/settings-dark.png">
  <img src="images/settings-light.png" width="880" alt="Settings, from the top and scrolled to the end">
</picture>
</div>

### Light and dark, in 15 languages

Sidelight follows your computer's light or dark mode, and comes in Arabic, Chinese (simplified and traditional),
English, Finnish, French, German, Italian, Japanese, Polish, Russian, Spanish, Turkish, Ukrainian and Vietnamese.
Right-to-left languages are laid out properly, and Chinese and Japanese text wraps where it should.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/languages-dark.png">
  <img src="images/languages-light.png" width="880" alt="The install page in Japanese, Arabic and German, in light and dark">
</picture>
</div>

## Linux is coming soon

Sidelight for Linux is on the way, with everything the Mac and Windows versions have.

## How it compares

Every sideloader does things a bit differently, and they're all good at what they do. This table just covers the two
things Sidelight does that most others don't. Checked against each one in December 2026.

| | Renews apps on a phone away from home | Works on Windows without iTunes |
|---|---|---|
| **Sidelight** | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> From the desktop app, with Tailscale built in | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> Set up installs Apple's device service |
| **SideStore** | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> On the phone itself, on any Wi-Fi, with no computer needed (it takes up one of your 3 app slots) | <a href="#how-it-compares"><img src="images/mark-not-needed.svg" width="16" align="absmiddle" alt="Not needed"></a> Not needed, it runs on the phone |
| **atvloadly** | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> Over Tailscale, as a web service run in Docker on a server, with the device's address typed in | <a href="#how-it-compares"><img src="images/mark-not-needed.svg" width="16" align="absmiddle" alt="Not needed"></a> Not needed, it runs on a server |
| **AltServer** | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> It finds devices by Bonjour, which Tailscale doesn't carry | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> It needs iTunes and iCloud from Apple's website |
| **Sideloadly** | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> It needs iTunes and iCloud from Apple's website |
| **iLoader** | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> It installs SideStore and pairing files | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> It needs iTunes from the Microsoft Store |

## How it's tested

Every change gets built and tested on a Mac with Apple silicon (macOS 27) and a Windows 11 PC before it goes in.

| Check | What it covers |
|---|---|
| **547 automated tests** | Apple's sign-in and developer replies (recorded, so they run without an account), the file formats Sidelight reads and writes, signing, saved accounts, update planning, Auto Refresh's timing, and the connection to a phone away from home. |
| **Every screen, picture by picture** | Every screen and box in the app is drawn in dark and light, in English and German, and compared with reference screenshots whenever a change could touch it. The longest languages get checked to make sure they fit. |
| **Real devices** | Everything that touches a phone was tried on a real iPad Air on iOS 27.2.1: installs, updates, Auto Refresh over cable and over Wi-Fi, and Refresh from anywhere from another network, locked and unlocked. Install from your phone was tried from the iPad and an iPhone, to a Mac and to a Windows PC. Apple TV pairing, installs and Auto Refresh were tried on an Apple TV 4K, and Sidelight updating itself on both computers. |

Each feature's [document](../docs/README.md) says exactly how it was tested and what was measured. Every time and size
on this page was actually measured.

## Getting started

<a href="#getting-started"><img src="images/step-1.svg" width="24" align="absmiddle" alt="1"></a> Download Sidelight
and open it. On Windows without iTunes, hit **Set up** on the main page first.

<a href="#getting-started"><img src="images/step-2.svg" width="24" align="absmiddle" alt="2"></a> Plug in your phone and
tap **Trust** on it.

<a href="#getting-started"><img src="images/step-3.svg" width="24" align="absmiddle" alt="3"></a> Drop an `.ipa` on the
window (or click it to pick one), and sign in with your Apple ID when it asks.

<a href="#getting-started"><img src="images/step-4.svg" width="24" align="absmiddle" alt="4"></a> Leave **Auto Refresh**
on and hit **Install**.

<a href="#getting-started"><img src="images/step-5.svg" width="24" align="absmiddle" alt="5"></a> The first time, on iOS
16 or later, turn on Developer Mode on your phone: Settings, Privacy & Security, Developer Mode.

> [!NOTE]
> The Windows downloads aren't code-signed yet, so the first time you open one, Windows will say "Windows protected
> your PC". Click **More info**, then **Run anyway**. The [Code signing policy](../docs/code-signing.md) has the details.

To keep your apps signed while your phone's out and about, switch on **Refresh from anywhere** in Settings. Then
switch on **Install from your phone** under it to send apps from your phone too.

For the terminal, grab `sidelight-cli` from the same release page and run `sidelight-cli --help`.

When a new version comes out, Sidelight lets you know, with a quick summary of what's new. Hit **Update** and it
downloads it from GitHub, checks it and reopens, with your settings and apps exactly as they were.

<details>
<summary><b>Downloads in full</b></summary>

| Computer | File |
|---|---|
| Mac | `Sidelight-macos-universal.dmg`: open it and drag Sidelight into Applications |
| Windows 11 (x64) | `Sidelight-windows-x86_64-setup.exe`, the installer |
| Windows 11 (x64), no install | `Sidelight-windows-x86_64-portable.zip`: unzip all of it, since the two programs inside need to stay together |
| Command line | `sidelight-cli` for each, on the same page |

Windows code signing has been applied for through SignPath Foundation. See the [Code signing policy](../docs/code-signing.md).

The Mac app and both Windows downloads update themselves. Copies built from the source don't check for updates.

</details>

<details>
<summary><b>Moving from Impactor</b></summary>

Quit Impactor first, then open Sidelight. The first time it opens, Sidelight brings over Impactor's sign-ins, the apps
it was keeping signed, paired phones and Launch on Startup, so there's nothing to set up again. Then uninstall Impactor
(on a Mac, drag it to the Bin) so the two don't both try to renew the same apps.

</details>

## Apple ID and Apple's limits

With a free Apple ID, apps are signed for 7 days, you can have 3 apps on a device at once, and you get 10 new App IDs a
week. Those limits are Apple's, not Sidelight's. A paid developer account signs apps for a year, but you don't need one
just for that: Auto Refresh and Refresh from anywhere do the 7-day renewals for you.

> [!IMPORTANT]
> Sidelight signs apps with your Apple ID, the same way Xcode does, and Apple decides what that Apple ID's allowed to
> do. In 2026 Apple has stopped some free Apple IDs from signing apps ("The provisioning profile is banned"), with every
> sideloader and even Xcode itself, and hasn't said why. Sidelight keeps its requests to Apple to a minimum, but it
> can't stop this happening, and nobody outside Apple can undo it. If you don't want to risk your main Apple ID, use a
> separate one just for sideloading. Too many failed sign-ins in a short time will get an account locked by Apple. If
> that happens, stop trying and unlock it at iforgot.apple.com.

## Privacy

Sidelight talks to Apple, the anisette server it signs in through, and your own devices. If you switch them on, it also
talks to your own Tailscale account (Refresh from anywhere) and, on a Mac, Reminders. Install from your phone's page
can only be opened by your own devices on your Tailscale account, and nothing is opened on your home network or the
internet. If you add your own certificate, it asks Apple whether it's been revoked, the same question an iPhone asks
when an app opens. On Windows it only reaches Apple's download servers when you hit Set up.

When it starts, and once a day after that, it asks GitHub if there's a newer version, without sending anything about
you or your devices (Settings, **Check for Updates**, turns this off). For apps you install from a GitHub page or a
source, it reads that page's releases or the source's list every few hours, again with nothing about you or your
devices, and a source's app icons are fetched only while its list is open. No usage
tracking, no crash reporting, and Sidelight's own log leaves out emails, your home folder, certificate names and phone
names. → [What Sidelight contacts](../docs/apple-changes.md#what-sidelight-contacts)

## More

- [Documentation](../docs/README.md): how every feature works, its limits and how it was tested
- [Troubleshooting](../docs/troubleshooting.md): problems you might run into, and what to do
- [Discussions](https://github.com/second-light/Sidelight/discussions): ask questions, throw ideas around, or show off your setup
- [Code signing policy](../docs/code-signing.md): how the downloads are signed, and by whom
- [Changelog](../CHANGELOG.md): every change
- [Building](../BUILDING.md): building on macOS and Windows, the tests and the test switches
- **Translating:** every language is a file in [`locales/`](../locales). To add one, copy `en.toml` to
  `<language code>.toml` and translate the text on the right of each line.

## Support Sidelight

Sidelight's free, with no ads and nothing locked behind a paywall. If it's saved you buying a certificate, or just made
sideloading less of a hassle, a tip on Ko-fi helps keep it going. It goes into new features, and into quick fixes
whenever Apple changes something that would otherwise stop your apps installing or refreshing.

<p align="center">
  <a href="https://ko-fi.com/secondlight"><img src="images/support-kofi.png" width="460" alt="Support Sidelight: leave a tip on Ko-fi"></a>
</p>

<p align="center">Can't tip right now?<br>A star helps other people find Sidelight.</p>

<p align="center">
  <a href="https://github.com/second-light/sidelight"><img src="images/support-star.png" width="338" alt="Star Sidelight on GitHub"></a>
</p>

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

GNU General Public License 3.0, see [LICENSE](../LICENSE). Versions up to 1.0.2 came out under the MIT licence, and
stay that way. Libraries in `3rdparty/` keep their own licences, in their folders. The Tailscale
helper's Go modules are listed with their licences in `tools/sidelight-tailnet/THIRD_PARTY_LICENSES.txt`, which comes
with every download.
