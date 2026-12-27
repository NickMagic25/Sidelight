> **Self-hosted Sidelight** · [Set up the Linux server](../docs/server-worker.md) · [Run just the IPA library](../docs/server-store.md) · [Kubernetes](../charts/sidelight/README.md) · [Compared with the desktop app](../docs/server-and-desktop.md) · [Architecture decisions](../docs/adr/README.md)
>
> This branch adds an optional Linux server that installs, updates and refreshes apps on several iPhones, iPads and Apple TVs. For each iPhone or iPad, use the desktop app from this branch and a USB cable once. For Apple TV, [sync an existing desktop pairing](../docs/server-worker.md#copy-the-pairing-from-the-desktop-app) or create a separate one on the web page or with `sidelight-cli`. After setup, the web page and API work with your computers off. The desktop app still works independently. Use one automatic refresher per app.
>
> Build the two images locally. **This is experimental and has only been tested with simulated devices.** By default, one owner token controls every device, so keep the server private. For several people, [connect an identity provider](../docs/users.md), so that each sees only their own devices. The desktop downloads below are upstream releases.

<div align="center">

<img src="images/icon.png" width="112" alt="Sidelight's icon">

# Sidelight

### Install once<br>Forget about the 7 days

Big updates in seconds, no certificate to buy, and no iTunes on Windows.

<a href="../docs/quick-start.md"><img src="images/quick-start-button.png" width="428" alt="Quick start: set up and install your first app"></a>

<a href="https://github.com/second-light/sidelight/releases/latest/download/Sidelight-macos-universal.dmg"><img src="images/download-mac.png" width="276" alt="Download for Mac"></a>
<a href="https://github.com/second-light/sidelight/releases/latest/download/Sidelight-windows-x86_64-setup.exe"><img src="images/download-windows.png" width="276" alt="Download for Windows"></a>
<a href="https://github.com/second-light/sidelight/releases/latest/download/Sidelight-linux-x86_64.appimage"><img src="images/download-linux.png" width="276" alt="Download for Linux"></a>

[![Latest release](https://img.shields.io/github/v/release/second-light/sidelight?style=flat&labelColor=2d333b&color=2c60d6&label=release)](https://github.com/second-light/sidelight/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/second-light/sidelight/total?style=flat&labelColor=2d333b&color=2c60d6)](https://github.com/second-light/sidelight/releases)
[![Licence: GPL-3.0](https://img.shields.io/github/license/second-light/sidelight?style=flat&labelColor=2d333b&color=2c60d6&label=licence)](../LICENSE)
[![Support on Ko-fi](images/support-badge.svg)](https://ko-fi.com/secondlight)
[![Follow on X](images/x-badge.svg)](https://x.com/SecondLight98)

<img src="images/hero-dark.png" width="880" alt="Sidelight's main page, install page and Settings, in light and dark">

[**Quick start**](../docs/quick-start.md) · [Features](#features) · [Make it yours](#make-it-yours) · [How it compares](#how-it-compares) · [Getting started](#getting-started) · [Docs](../docs/README.md) · [Support](#support-sidelight)

</div>

## Contents

| Feature&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp; | In short |
|:--|:--|
| **[Auto Refresh you can leave alone](#auto-refresh-you-can-leave-alone)** | Renews your apps before the 7 days are up, over cable or Wi-Fi, and tells you if it can't. |
| **[Apps and Profiles](#apps-and-profiles)** | See every app you've sideloaded on a device and the days each has left, renew one now, and clear out old profiles. |
| **[App Updates](#app-updates)** | Paste an app's GitHub page, or an AltStore, SideStore or Feather source, once. Sidelight installs the app, then keeps it up to date by itself, and your app data stays as it was. |
| **[Install SideStore or LiveContainer](#install-sidestore-or-livecontainer)** | Pick one, and Sidelight gets it, installs it on your phone and gives it its pairing file. Then it shows what's left to do on the phone. |
| **[Updates in seconds](#updates-in-seconds)** | Only what changed gets sent. A 7.1 GB game update went across and installed in 2 seconds. |
| **[Choose an app's add-ons](#choose-an-apps-add-ons)** | Leave out the widgets, share buttons and keyboards you don't need, so a free Apple ID's 10 App IDs a week go further. |
| **[Sign-in that works](#sign-in-that-works)** | Verification codes actually turn up, even on accounts that only get them by text. If sign-in breaks, it fixes itself. |
| **[Plug in and go](#plug-in-and-go)** | Asks your phone to trust your computer for you, then sets it up so you can ditch the cable. |
| **[Windows without iTunes](#windows-without-itunes)** | One Set up button grabs Apple's device service straight from Apple. That's it. |
| **[Linux too](#linux-too)** | One AppImage with everything the Mac and Windows versions have, Refresh from anywhere included. |
| **[Your saves stay put](#your-saves-stay-put)** | Installing over another sideloader's copy keeps the app's keychain, so you don't lose your progress. |
| **[No gigabytes left behind](#no-gigabytes-left-behind)** | Every temporary copy of an app gets deleted, even ones a crash left lying around. |
| **[Refresh from anywhere](#refresh-from-anywhere)** | Your apps get renewed while your phone's at work, in a hotel or at a friend's. Tailscale's built in. |
| **[Install from your phone](#install-from-your-phone)** | Found an app while you're out? Send it straight to your computer at home and it'll install it on your phone. |
| **[Apple TV](#apple-tv)** | Pair over Wi-Fi, then install apps and keep them renewed. No cable needed. |
| **[Your own certificate](#your-own-certificate)** | Install with your own .p12 and profile on any of your Apple devices, Macs included. |
| **[Command line too](#command-line-too)** | `sidelight-cli` comes with every release for Mac, Windows and Linux. It signs and installs apps, manages your Apple ID and pairs devices, Apple TV included. |

## Features

### Auto Refresh you can leave alone

Leave Auto Refresh on when you install an app and Sidelight renews it before the 7 days run out. Cable pulled out? It
carries on over Wi-Fi. If a renewal fails, it tries again after 30 minutes, then less often, until it's trying every 6
hours. Two days before an app would stop opening you get a notification, and on a Mac a reminder can pop up on your
phone through the Reminders app. It'll never put an older version back over one you've installed since.

<a href="../docs/auto-refresh.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/install-dark.png" width="628" alt="The install page with Auto Refresh switched on">
</div>

### Apps and Profiles

See what's on your iPhone, iPad or Apple TV: every app you've sideloaded, with its icon and the days it has left and
the profiles that keep those apps opening. Apps on Auto Refresh come first, each with a menu to renew it now or stop
refreshing it. Profiles that have run out or been replaced can be cleared in one go, and the ones your apps still need
are never touched. It's in Settings, under This device.

<a href="../docs/apps-and-profiles.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/apps-dark.png" width="880" alt="Apps and Profiles: the Apps tab with an Auto Refresh app's menu open, and the Profiles tab with old profiles ready to remove">
</div>

### App Updates

Loads of sideloaded apps put their new versions on GitHub, or list them in an AltStore, SideStore or Feather source.
Hit **Paste a link** under the drop area and paste the app's GitHub page or the source's link. For a source, pick the
app from its list; apps that won't run on your device are greyed out with the reason. Sidelight installs the newest
version for you, then keeps an eye on the page or source and puts every new version on by itself, and your app data
stays as it was. Your phone doesn't need to be plugged in: an update only waits while you're using the app, so it
doesn't get closed on you. The **App Updates** menu in the menu bar or tray lets you check right away, with a notice
saying what it found, or stop. Every download is checked
against GitHub's or the source's checksum, and Sidelight never puts an older version or a different app over yours.

<a href="../docs/app-updates.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/github-dark.png" width="880" alt="Installing from a GitHub page: picking the app's file, then the install page with Updates from GitHub switched on">
</div>

### Install SideStore or LiveContainer

SideStore lets your phone sideload and refresh apps by itself, with no computer. LiveContainer runs other apps inside
itself, so a free Apple ID's limit of 3 apps doesn't count them, and it comes with SideStore inside to keep it
refreshed. Setting either up usually takes a few tools: one to download it, one to install it, and another to make its
pairing file and copy it across.

In Sidelight it's one button. Pick your phone, press **Install SideStore or LiveContainer** under the drop area and
choose which one you want. Sidelight gets it from its GitHub page, checks it against GitHub's checksum, installs it, puts
the pairing file in place and sets SideStore up to use WireGuard, the VPN it needs. The finished page then lists the
steps left on the phone, with two QR codes: one opens WireGuard in the App Store, the other gives WireGuard its settings.
App Updates keeps it up to date after that. If SideStore ever says its pairing file is missing or has stopped working,
press the button again and choose **Just send a new pairing file**.

<a href="../docs/sidestore.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/sidestore-dark.png" width="880" alt="Install SideStore: the box showing the newest stable SideStore, then the finished page with the steps left on the phone and a QR code for WireGuard">
</div>

### Updates in seconds

Most sideloaders send the whole app every single time, even if only a couple of files changed. Sidelight remembers
what's already on your phone and only sends what's different. There's nothing to switch on.

| A 7.1&nbsp;GB game on an iPad&nbsp;Air | Time |
|---|---|
| First install | 5&nbsp;min&nbsp;38&nbsp;s |
| Update after a small change | 1&nbsp;min&nbsp;39&nbsp;s |
| ...of which sending and installing | **2&nbsp;s** |

The rest of the update time is your computer unpacking and signing the app, which every install has to do anyway. If
the copy on your phone doesn't match (say you installed it another way, or from another computer), Sidelight notices
and sends the whole thing instead.

<a href="../docs/fast-update.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

### Choose an app's add-ons

Lots of apps carry little extras inside them, like widgets, share buttons and keyboards. On a free Apple ID every one
of them takes one of your 10 App IDs a week, so an app with five add-ons uses six. Under **More options**, Sidelight
lists an app's add-ons with a tick box for each. Untick the ones you don't want and they're left out completely: no App
ID used, and nothing put on your device. **Remove All** unticks the lot. Sidelight remembers your choice for each app, so
Auto Refresh and updates keep leaving them out. If the app comes with an Apple Watch version, it's in the list too, so
you can leave out the Watch app and its widgets.

<a href="../docs/add-ons.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/addons-dark.png" width="628" alt="More options with the Add-ons list: a tick box for each widget, share button and keyboard, and the Remove All button">
</div>

### Sign-in that works

Apple changed what it accepts at sign-in, and for loads of people the verification code stopped turning up, or the code
box just kept coming back. Sidelight signs in the same way a current Mac does, so codes turn up again, even on accounts
that only get them by text. Type a wrong or expired code and it asks again with Apple's reason, instead of getting
stuck. If your computer's sign-in identity goes bad, Sidelight makes a fresh one and carries on.

If Apple blocks one way of signing in, Sidelight moves on to the next one on its list and remembers the one that worked,
so a change on Apple's end doesn't mean waiting around for an update.

<a href="../docs/sign-in.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/code-dark.png" width="490" alt="The Apple ID sign-in window asking for the verification code">
</div>

### Plug in and go

Plug in a phone that doesn't trust your computer yet and Sidelight asks it to, then shows you what to tap. Once it's
trusted, Sidelight switches on the phone's own setting for being
[found over Wi-Fi](../docs/without-the-cable.md), so from then on the cable's optional. Settings shows whether each
phone's ready to go without it.

<a href="../docs/trust.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/trust-dark.png" width="880" alt="The main page asking for Trust on the phone, and Settings showing the phone ready without the cable">
</div>

### Windows without iTunes

Windows needs Apple's device service to talk to your phone, and normally that means installing iTunes. On a PC without
it, Sidelight shows a **Set up** button on the main page. It downloads Apple Mobile Device Support (about 40 MB)
straight from Apple, checks Apple's signature and installs it. If the service restarts or gets swapped out later,
Sidelight reconnects to your phone by itself, with no restart needed.

<a href="../docs/windows-device-service.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/setup-dark.png" width="628" alt="The main page on a PC without Apple's device service, with the Set up button">
</div>

### Linux too

Sidelight runs on Linux as a single AppImage, with everything the Mac and Windows versions have: Auto Refresh, App
Updates, Install SideStore or LiveContainer, Refresh from anywhere, Install from your phone, Apple TV and the rest. It sits in the tray,
starts with your computer if you want it to, follows your desktop's light or dark mode and updates itself.

On Linux, Sidelight talks to your phone through `usbmuxd`, the open-source stand-in for Apple's device service. Most
distributions come with it; if yours doesn't, install it from its packages. Plug your phone in and trust the computer
once, and from then on Sidelight finds it over Wi-Fi too, even with a firewall on.

It's tested on Ubuntu 26.04 (GNOME) and Kubuntu 26.04 (KDE Plasma), on Wayland and X11. On a GNOME desktop without the
AppIndicator extension there's no tray to sit in, so Sidelight carries on in the background with no icon, and opening
it again brings the window back.

### Your saves stay put

Some apps, games especially, keep the key to your progress in the keychain. Install over a copy another sideloader put
there and the app usually can't read that key any more, so it starts from scratch. Sidelight signs the new copy so it
still can. If the copy on your phone came from a different Apple ID, Sidelight checks with you first.

<a href="../docs/keychain.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/other-id-dark.png" width="628" alt="Sidelight asking before installing over a copy from another Apple ID">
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
Wi-Fi, and your computer stays on at home with Sidelight sitting in the menu bar or tray. Your phone needs iOS 17.4 or
later.

In testing, a renewal from another network took 16 seconds from opening Sidelight, and 11 seconds with the phone locked
the whole time.

> [!NOTE]
> Mobile data on its own won't do it: iOS only opens the connection Sidelight needs while the phone's on Wi-Fi.
> Any Wi-Fi works though, even another phone's hotspot.

<a href="../docs/refresh-from-anywhere.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/anywhere-dark.png" width="880" alt="Refresh from anywhere in Settings: the QR code to sign in to Tailscale, then signed in with two phones">
</div>

### Install from your phone

Found an app you want while you're away from your computer? Switch on Install from your phone and Sidelight puts a
small page on your own Tailscale network. Pick the app on your phone, and your computer at home signs it and installs
it, onto that phone or any of your other devices.

<a href="#install-from-your-phone"><img src="images/step-1.svg" width="24" align="absmiddle" alt="1"></a> **Switch it
on.** In Settings, under Refresh from anywhere, switch on **Install from your phone**. Then scan the QR code with your
phone's camera.

<div align="center">
<img src="images/phone-step-qr-dark.png" width="585" alt="Install from your phone switched on in Settings, with the page's QR code">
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
<img src="images/phone-install-dark.png" width="860" alt="Sidelight's page on an iPhone and an iPad: choosing an app, then installing it">
</div>

Only your own devices on your Tailscale account can open the page, and it uses the same set-up as Refresh from
anywhere, so there's nothing else to install.

<a href="../docs/install-from-your-phone.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

### Apple TV

On your Apple TV, go to Settings, then Remotes and Devices, then Remote App and Devices. In Sidelight, pick **Add an
Apple TV…** from the device menu and type in the code it shows. From then on it's in the device menu just like a
phone. Drop a tvOS app on the window to install it, and Auto Refresh keeps it renewed, even while it's asleep. Your
Apple TV and your computer need to be on the same Wi-Fi to install apps. With Refresh from anywhere and the Tailscale
app on the TV, its apps get renewed even when they're not.

<a href="../docs/apple-tv.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

### Your own certificate

Got your own signing certificate (a `.p12` and its profile), from a paid developer account or a seller? Add it in
Settings and Sidelight installs with it on your Apple devices, Macs included, with nothing to renew until it runs out,
usually after a year. It picks the right profile for each device, and if one's missing it tells you which, with the
device's ID ready to copy.

<a href="../docs/own-certificate.md"><img src="images/button-how-it-works.svg" height="28" alt="How it works"></a>

<div align="center">
<img src="images/certificate-dark.png" width="880" alt="A certificate and its two profiles in Settings, then the install page signing with it">
</div>

### Command line too

Prefer the terminal? `sidelight-cli` comes with every release for Mac, Windows and Linux. It signs and installs apps,
manages your Apple ID and pairs devices, Apple TV included, and its `check` commands catch changes on Apple's side
early. Run `sidelight-cli --help` to see everything it can do.

## Make it yours

Sidelight installs any `.ipa` or `.tipa` on your Apple devices, Apple-silicon Macs included. **More options** on the
install page lets you tweak an app before it goes on:

- Rename it, or change its bundle ID and version.
- Force File Sharing or Game Mode, and add your own entitlements.
- Inject `.deb` and `.dylib` tweaks, add `.framework`, `.bundle` and `.appex` folders, and swap Cydia Substrate for
  ElleKit.
- Install without a signature for jailbroken devices and TrollStore, or leave an app signed the way it already is.

<div align="center">
<img src="images/options-dark.png" width="628" alt="More options: name, identifier, version, entitlements, tweaks and every switch">
</div>

**Settings** is where your Apple IDs, teams and certificates live, along with Launch on Startup, the language, Refresh
from anywhere and Install from your phone, each phone's details and pairing files, and a reset for when sign-in keeps
failing. You can also export a P12 of your certificate from there for SideStore, AltStore and LiveContainer, and put
pairing files on your phone for the apps that need them.

If you'd rather not have the icon in your menu bar or tray, switch off **Show in Menu Bar** (**Show in System Tray** on
Windows and Linux) and Sidelight keeps refreshing in the background with no icon.

<div align="center">
<img src="images/settings-dark.png" width="880" alt="Settings, from the top and scrolled to the end">
</div>

### Light and dark, in 15 languages

Sidelight follows your computer's light or dark mode, and comes in Arabic, Chinese (simplified and traditional),
English, Finnish, French, German, Italian, Japanese, Polish, Russian, Spanish, Turkish, Ukrainian and Vietnamese.
Right-to-left languages are laid out properly, and Chinese and Japanese text wraps where it should.

<div align="center">
<img src="images/languages-dark.png" width="880" alt="The install page in Japanese, Arabic and German">
</div>

## How it compares

Every sideloader does things a bit differently, and they're all good at what they do. The first table looks closer at
two things, renewing apps away from home and Windows without iTunes, and the second goes feature by feature. Checked
against each one in December 2026.

| | Renews apps on a phone away from home | Works on Windows without iTunes |
|---|---|---|
| **Sidelight** | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> From the desktop app, with Tailscale built in | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> Set up installs Apple's device service |
| **SideStore** | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> On the phone itself, on any Wi-Fi, with no computer needed (it takes up one of your 3 app slots) | <a href="#how-it-compares"><img src="images/mark-not-needed.svg" width="16" align="absmiddle" alt="Not needed"></a> Not needed, it runs on the phone |
| **atvloadly** | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> Over Tailscale, as a web service run in Docker on a server, with the device's address typed in | <a href="#how-it-compares"><img src="images/mark-not-needed.svg" width="16" align="absmiddle" alt="Not needed"></a> Not needed, it runs on a server |
| **AltServer** | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> Through a remote AltServer picked in AltStore's settings, with the phone on Wi-Fi and LocalDevVPN switched on | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> It needs iTunes from the Microsoft Store |
| **Sideloadly** | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> Only over the cable or the same Wi-Fi as the computer | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> It needs iTunes and iCloud from Apple's website |
| **iLoader** | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> It installs SideStore and pairing files | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> It needs iTunes from the Microsoft Store |

### Feature by feature

Sidelight is the only desktop app on Linux that renews your apps over Wi-Fi by itself. Impactor does it on Mac and
Windows, but on Linux only while the phone's plugged in.

| &nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp; | **Sidelight** | **Sideloadly** | **AltServer** | **iLoader** | **Impactor** | **Sideloader** |
|:--|:-:|:-:|:-:|:-:|:-:|:-:|
| Runs on Linux | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> |
| Renews your apps by itself before the 7 days are up | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <sup>&#8199;</sup><a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a><sup>1</sup> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <sup>&#8199;</sup><a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a><sup>2</sup> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> |
| Keeps apps up to date from their GitHub page or a source | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <sup>&#8199;</sup><a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a><sup>1</sup> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> |
| Gets SideStore and sets it up in one go | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <sup>&#8199;</sup><a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a><sup>3</sup> | <sup>&#8199;</sup><a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a><sup>3</sup> |
| Only sends what changed when you update an app | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> |
| Tries another way of signing in by itself if Apple blocks one | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> |
| Sets up Windows for you, no iTunes needed | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> |
| Renews apps on a phone that's away from home | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <sup>&#8199;</sup><a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a><sup>4</sup> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> |
| Installs apps on an Apple TV | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> |
| Installs with your own certificate (a .p12 and its profile) | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <sup>&#8199;</sup><a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a><sup>5</sup> | <sup>&#8199;</sup><a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a><sup>6</sup> |
| Has a command line too | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> |
| Every feature free, no paid tier | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <sup>&#8199;</sup><a href="#how-it-compares"><img src="images/mark-no.svg" width="16" align="absmiddle" alt="No"></a><sup>7</sup> | <sup>&#8199;</sup><a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a><sup>8</sup> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> | <a href="#how-it-compares"><img src="images/mark-yes.svg" width="16" align="absmiddle" alt="Yes"></a> |

1. AltStore does it on the phone, with AltServer running on a computer on the same Wi-Fi.
2. On Linux, only while the phone's plugged in.
3. It installs a SideStore file you've downloaded yourself, then adds the pairing file.
4. Through a remote AltServer, as in the first table.
5. From its command line only, with the certificate as PEM files.
6. Its command line can sign an app with one, but it only installs with an Apple ID.
7. Changing an app's icon, editing its Info.plist, your own entitlements, a queue of several apps and refreshing apps
   on an Apple TV are for Patreon supporters.
8. Supporters get test versions early.

## How it's tested

Every change gets built and tested on a Mac with Apple silicon (macOS 27), a Windows 11 PC and Linux (Ubuntu) before it
goes in.

| Check | What it covers |
|---|---|
| **Over 600 automated tests** | Apple's sign-in and developer replies (recorded, so they run without an account), the file formats Sidelight reads and writes, signing, saved accounts, update planning, Auto Refresh's timing, and the connection to a phone away from home. |
| **Every screen, picture by picture** | Every screen and box in the app is drawn in dark and light, in English and German, and compared with reference screenshots whenever a change could touch it. The longest languages get checked to make sure they fit. |
| **Real devices** | Everything that touches a phone was tried on a real iPad Air on iOS 27.2.1: installs, updates, Auto Refresh over cable and over Wi-Fi, and Refresh from anywhere from another network, locked and unlocked. Install from your phone was tried from the iPad and an iPhone, to a Mac, a Windows PC and a Linux computer. Apple TV pairing, installs and Auto Refresh were tried on an Apple TV 4K, and Sidelight updating itself on all three. |

Each feature's [document](../docs/README.md) says exactly how it was tested and what was measured. Every time and size
on this page was actually measured.

## Getting started

New to sideloading? The [Quick start](../docs/quick-start.md) walks you through it with pictures.

<a href="#getting-started"><img src="images/step-1.svg" width="24" align="absmiddle" alt="1"></a> Download Sidelight
and open it. On Windows without iTunes, hit **Set up** on the main page first. On Linux, make the AppImage runnable
first (`chmod +x Sidelight-linux-x86_64.appimage`, or `Sidelight-linux-aarch64.appimage` on an Arm computer), and check `usbmuxd` is installed.

<a href="#getting-started"><img src="images/step-2.svg" width="24" align="absmiddle" alt="2"></a> Plug in your phone and
tap **Trust** on it.

<a href="#getting-started"><img src="images/step-3.svg" width="24" align="absmiddle" alt="3"></a> Drop an `.ipa` on the
window (or click it to pick one), and sign in with your Apple ID when it asks.

<a href="#getting-started"><img src="images/step-4.svg" width="24" align="absmiddle" alt="4"></a> Switch **Auto
Refresh** on, so the app keeps working past the 7 days, and hit **Install**.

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
| Linux (x86_64) | `Sidelight-linux-x86_64.appimage`: make it runnable and open it, no install needed |
| Linux (arm64) | `Sidelight-linux-aarch64.appimage`, the same for 64-bit Arm computers |
| Command line | `sidelight-cli` for each, on the same page |

Windows code signing has been applied for through SignPath Foundation. See the [Code signing policy](../docs/code-signing.md).

The Mac app, both Windows downloads and the Linux AppImages update themselves. Copies built from the source don't check
for updates.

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
just for that.

> [!IMPORTANT]
> Sidelight signs apps with your Apple ID, the same way Xcode does, and Apple decides what that Apple ID's allowed to
> do. In 2026 Apple has stopped some free Apple IDs from signing apps ("The provisioning profile is banned"), with every
> sideloader and even Xcode itself, and hasn't said why. Sidelight keeps its requests to Apple to a minimum, but it
> can't stop this happening, and nobody outside Apple can undo it. If you don't want to risk your main Apple ID, use a
> separate one just for sideloading. Too many failed sign-ins in a short time will get an account locked by Apple. If
> that happens, stop trying and unlock it at iforgot.apple.com.

> [!TIP]
> **No certificate to buy.** With a free Apple ID, Auto Refresh and Refresh from anywhere renew your apps before the 7
> days are up, so they just keep working. There's nothing to pay and no shared certificate that can get revoked. All it
> needs is your computer on with Sidelight running, Tailscale set up once, and your phone on Wi-Fi.

## Privacy

If you use the optional server setup, the desktop app contacts the HTTPS server you enter. Sending an Apple TV pairing gives the
server a copy of the computer’s access to that TV. Only do this with a server you control. The desktop app does not save the owner token or
[desktop token](../docs/users.md#add-your-own-device) you enter.

Sidelight talks to Apple, the anisette server it signs in through, and your own devices. If you switch them on, it also
talks to your own Tailscale account (Refresh from anywhere) and, on a Mac, Reminders. Install from your phone's page
can only be opened by your own devices on your Tailscale account, and nothing is opened on your home network or the
internet. If you add your own certificate, it asks Apple whether it's been revoked, the same question an iPhone asks
when an app opens. On Windows it only reaches Apple's download servers when you hit Set up.

When it starts, and once a day after that (every hour if GitHub doesn't answer), it asks GitHub if there's a newer
version, without sending anything about you or your devices (Settings, **Check for Updates**, turns this off). For apps
you install from a GitHub page or a source, it reads that page's releases or the source's list every few hours, again
with nothing about you or your devices, and a source's app icons are fetched only while its list is open. If you switch
on **Remind Me to Update My Devices**, it reads Apple's public list of iOS versions once a day at most, again with
nothing about you or your devices. No usage tracking, no crash reporting, and Sidelight's own log leaves out emails,
your home folder, certificate names and phone names. → [What Sidelight
contacts](../docs/apple-changes.md#what-sidelight-contacts)

## More

- [Documentation](../docs/README.md): how every feature works, its limits and how it was tested
- [Troubleshooting](../docs/troubleshooting.md): problems you might run into, and what to do
- [Discussions](https://github.com/second-light/Sidelight/discussions): ask questions, throw ideas around, or show off your setup
- [Code signing policy](../docs/code-signing.md): how the downloads are signed, and by whom
- [Changelog](../CHANGELOG.md): every change
- [Building](../BUILDING.md): building on macOS, Windows and Linux, the tests and the test switches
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

Thanks to [justacalico](https://github.com/justacalico) for the first Linux pull request, which got Sidelight on Linux
started.

## Licence

GNU General Public License 3.0, see [LICENSE](../LICENSE). Versions up to 1.0.2 came out under the MIT licence, and
stay that way. Libraries in `3rdparty/` keep their own licences, in their folders. Everything built
into the downloads is listed with its licences in [`THIRD_PARTY_LICENSES.txt`](../THIRD_PARTY_LICENSES.txt), which comes
with every download, and `sidelight-cli licences` prints it.
