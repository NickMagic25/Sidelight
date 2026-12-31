# App Updates

Many sideloaded apps put their new versions on GitHub, or list them in an AltStore, SideStore or Feather source. Paste
the app's GitHub page or the source's link into Sidelight once: it installs the newest version, then keeps that app up
to date on your device by itself, with your data kept.

## Installing from a GitHub page

1. Pick the device at the top of the window.
2. Press **Paste a link** under the drop area, or press Cmd+V (Ctrl+V on Windows and Linux) on the window with
   the link copied. A link to the page, its releases or one release all work, and so does just `owner/app`.
3. Press **Next**. Sidelight reads the page's releases and shows the newest one.
4. If the release has more than one app file, pick the one you want. Sidelight picks the same kind of file for every
   update after that, even when its name gets a new random code each release. If a later release has only one app
   file for your device under a new name, that one is taken. For an Apple TV, the Apple TV file is picked first.
5. The file downloads, then the install page opens as it does for a file you drop. Its **Updates from GitHub** row is
   on. Press **Install**.

Only `.ipa` and `.tipa` files are installed. Every file is checked against the checksum GitHub keeps for it before
it's used. A release without one is refused, and you can download it yourself from the page and drop it on the window
instead.

## Installing from a source

A source is a list of apps that a developer or a group keeps on their own website, made for AltStore, SideStore or
Feather. Sidelight reads the same lists.

1. Pick the device at the top of the window.
2. Press **Paste a link**, or press Cmd+V (Ctrl+V on Windows and Linux) on the window with the source's link copied.
   The link has to start with `https://`.
3. Press **Next**. The box lists the source's apps, each with its icon, developer, version and size. An app that
   can't go on the device you picked is greyed out, with the reason (for example "Needs iOS 17 or later", or "Only
   for Apple TV"). A long list has a search field.
4. Pick one app and press **Next**. It downloads, then the install page opens with an **Updates from** row named
   after the source, already on. Press **Install**.

Sidelight takes the newest version that fits the device. An app that only ever puts out test versions gets those;
otherwise test versions are left out.

### Which device an app is for

Most sources don't say, not even those made for Apple TV. When yours doesn't, Sidelight goes by the file's name and
address, the app's name and ID, and the source's own name. So with an Apple TV picked, an app is greyed out as "Only for
iPhone and iPad" if nothing there mentions Apple TV. You can still download its file and drop it on the window. Now and
then an iPhone app with TV in its name is offered. If an app has several files and none is marked, an iPhone or iPad gets
the one that sounds least like an Apple TV's.

The app itself has the last word. When you press **Install**, Sidelight looks inside the file, wherever it came from,
and refuses one made for another kind of device before anything is sent to Apple.

### Checksums

Most sources give a checksum for each file, and Sidelight checks every download against it. Some sources don't. For
an app without one, the box says so once, and you can press **Install Anyway**. Every download, with a checksum or
without, is still checked to be the app the source lists (the same bundle ID), and never an older version.

If a source gave a checksum for an app before and its newest version comes without one, Sidelight doesn't download
that version. It shows a notice, and the menu line says the update is held. Install the app again from the source's
link to take it anyway.

### Test versions on GitHub

Some apps put out test versions (GitHub calls them pre-releases). They're left out unless you tick **Use test
versions**. If an app only ever puts out test versions, the box says so and ticks it for you. If a newer test version
is out than the version you're getting, the box says that too.

## Keeping it up to date

Once installed, the app is followed. About a minute after Sidelight starts, and every 6 hours after that, Sidelight
looks at the app's GitHub page or source. When a newer version is out, it downloads it and installs it over the one on
your device, with the same choices you made on the install page. Your data stays.

Sidelight has to be running for this, so the first app you follow switches on **Launch on Startup** in Settings, once.
Switch it off there if you'd rather open Sidelight yourself.

If you install an older copy by hand and leave its **Updates from** row on, Sidelight brings it back up to date.

- **On an iPhone or iPad,** an update installs as soon as the device is in reach, plugged in or not, but never while
  you're using the app, because installing an app closes it. To tell, Sidelight reads the device's activity log for a
  few seconds: an app in use writes to it all the time, and one that's closed or paused in the background doesn't. If
  the app is in use, Sidelight looks again 10 minutes later. An app found in use every time for a whole day is updated
  anyway, so an update never waits for ever. An app that's open but doing nothing at all may not show up as in use.
- **On an Apple TV,** an update installs the next time it's in reach. **On This Mac,** it installs straight away.
- **Away from home,** with Refresh from anywhere on, updates reach the device through Tailscale too.

Sidelight shows a notice when it updates an app, and when it can't. The app's line always says where it stands too, in
the menu and in Settings' **Apps and Profiles**, on the **Apps** tab.

It never asks you anything during an update, and never installs:

- an older version, or the same one again, even if the app was updated some other way meanwhile;
- a version its developers have taken down since;
- a file that's a different app (another bundle ID) or made for another kind of device;
- an update signed with a different account than the one that installed the app. Install it again from its link to
  switch.

If an update fails, a notice and the app's line say so, and Sidelight tries again after 30 minutes, then after longer
and longer waits, up to 6 hours. A page or source that can't be reached is asked again after 10 minutes, and so is a
download that fails or has no room here, then after longer and longer waits, up to 6 hours, with a notice at the third
try. Free some space and press Check Now to have it tried at once. An install that stops making progress for 15 minutes
is given up and tried again later, so it never holds up your other apps.

If an update needs something from you first (signing in again, pairing the Apple TV again, a newer iOS, or the app put
back on), the app's line says what, and Sidelight looks again every 30 minutes, or straight away once you've signed in
or paired it.

## The menu and the window

In the menu bar (Mac) or the system tray (Windows and Linux), **App Updates** lists each followed app under its
device, with a line saying where it stands, for example "LiveContainer: 3.9.0 next time iPhone is in reach". Each app
has the choices below. **Apps and Profiles** shows the chosen device's apps with the same lines and a **Check Now**
button each.

- **Check Now:** asks the page or source straight away, every time, and a notice says what it found: up to date, the
  new version going on, or why it waits. A file refused before is tried again. A waiting update goes on as soon as the
  device is in reach, even if the app is in use. GitHub allows 60 page reads an hour from each computer; if they're used
  up, the notice says when it can be asked again.
- **Open GitHub Page**, or **Open Source's Website** for an app from a source: opens it in your browser.
- **Stop Updating:** the app stays on your device; Sidelight just stops following it.

Turning the **Updates from** row off on the install page also stops following that app on that device.

## What it says

| Where | What it says | What it means |
|---|---|---|
| The box | That isn't a GitHub page | The link isn't to a GitHub repository. |
| The box | There's no GitHub page there, or it's private | Sidelight can only read public pages. |
| The box | This page's releases have no .ipa or .tipa file to install | Nothing to install. Some apps only offer their source code. |
| The box | GitHub has no checksum for this release's file | Older releases often have none. Download the file yourself and drop it on the window. |
| The box | GitHub asks Sidelight to wait before reading more pages | GitHub allows 60 page reads an hour from each computer. Try again after the time shown. |
| The box | That link starts with http:// | Anyone along the way could change the apps in it. Use the source's https:// link. |
| The box | There's no source at that link / This source lists no apps | The link is wrong, or the source is empty. |
| The box | (source) gives no checksum for (app) | See Checksums above. Press Install Anyway to go ahead. |
| The box | The file downloaded isn't the app (source) lists | The source points to a different app's file. Nothing was installed. |
| The install | This app is made for Apple TV / made for iPhone and iPad | The file is for another kind of device. Nothing was sent to Apple or installed. |
| The menu | waiting, it's in use on (device) | The update is downloaded and goes in once you stop using the app. |
| The menu | waiting, can't tell if it's in use on (device) | The device didn't let Sidelight read its activity log. The update goes in a day later, or straight away with Check Now. |
| The menu | next time (device) is in reach | The device isn't connected or on the same Wi-Fi right now. |
| The menu | checking for updates | Sidelight is looking now, or hasn't looked yet since it started. |
| The menu | updating to (version) | It's going on the device now. |
| The menu | not installed, (reason) | The newest version can't be used, and why: it's another app, it's made for another kind of device, it isn't an app Sidelight can open, the release has no file like yours, or GitHub has no checksum for it. The next release is tried by itself; Check Now tries this one again. |
| The menu | didn't install, trying again at (time) | The install failed. The notice said why. |
| The menu | didn't download, Sidelight keeps trying | The download was cut off. |
| The menu | pair (device) with Sidelight again | The Apple TV no longer accepts this computer. Pair it again from the device menu. |
| The menu | the app isn't on (device) | You took the app off, or another app was installed under its ID. Install it again, or press Stop Updating. |
| The menu | needs a newer system than (device) has | Update the device's iOS, iPadOS or tvOS first. |
| The menu | couldn't check | GitHub or the source couldn't be read. A notice comes if the page itself seems to be gone. |
| The menu | (device) signs with another account | The device now installs with a different Apple ID or certificate. Install the app again from its link. |
| The menu | sign in again in Settings | The Apple ID that installed it needs signing in again. |
| The menu | held, its source no longer gives a checksum | See Checksums above. Nothing was downloaded. |
| A notice | it's another app / it's made for another kind of device | The newest release's file isn't the same app, or isn't for this device. Nothing was installed. |
| A notice | (device): checked just now | Check Now's answer, with the app's line from the menu. |
| A notice | it isn't an app Sidelight can open | The file downloaded whole, but it isn't a working app. Nothing was installed. Check Now tries it again. |

If something still isn't right, Sidelight's log says what it did: `sidelight.log` in its data folder
([where that is](troubleshooting.md)). Device names, emails and device numbers are hidden in it, so you can attach it to
a report.

## Privacy

Sidelight reads each followed app's page from GitHub (`api.github.com`), or its source from the source's own website,
with nothing about you or your devices, and downloads app files from GitHub's download servers or from wherever the
source says the file is. While a source's list is open in the box, each app's icon is fetched from the address the
source gives; icons are never saved. Downloads are kept in Sidelight's data folder only until they're
installed, and any left over are cleared when Sidelight starts. GitHub and each source's website see your computer's
IP address, as any website does. To tell whether an app is in use, Sidelight reads the device's activity log for up to
8 seconds, over the same connection it installs with, looking only for the app's own program; nothing from the log is
kept or sent anywhere.
