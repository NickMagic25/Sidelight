# Updates from GitHub

Many sideloaded apps put their new versions on GitHub. Paste an app's GitHub page into Sidelight once: it installs
the newest version, then keeps that app up to date on your device by itself, with your data kept.

## Installing from a GitHub page

1. Pick the device at the top of the window.
2. Press **Paste a GitHub link** under the drop area, or press Cmd+V (Ctrl+V on Windows and Linux) on the window with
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

### Test versions

Some apps put out test versions (GitHub calls them pre-releases). They're left out unless you tick **Use test
versions**. If an app only ever puts out test versions, the box says so and ticks it for you. If a newer test version
is out than the version you're getting, the box says that too.

## Keeping it up to date

Once installed, the app is followed. About a minute after Sidelight starts, and every 6 hours after that, Sidelight
looks at the app's page. When a newer version is out, it downloads it and installs it over the one on your device, with
the same choices you made on the install page. Your data stays.

- **On an iPhone or iPad,** an update installs only while the device is plugged in to charge (a full battery still on
  its charger counts), so an app you're using isn't closed under you. Most updates go in overnight.
- **On an Apple TV,** an update installs the next time it's in reach. **On This Mac,** it installs straight away.
- **Away from home,** with Refresh from anywhere on, updates reach the device through Tailscale too.

Sidelight shows a notice when it updates an app, and when it can't.

It never asks you anything during an update, and never installs:

- an older version, or the same one again, even if the app was updated some other way meanwhile;
- a version its developers have taken down since;
- a file that's a different app (another bundle ID) or made for another kind of device;
- an update signed with a different account than the one that installed the app. Install it again from its link to
  switch.

If an update fails, Sidelight tries again after 30 minutes, then after longer and longer waits, up to 6 hours.

## The menu

In the menu bar (Mac) or the system tray (Windows and Linux), **App Updates** lists each followed app under its
device, with a line saying where it stands, for example "LiveContainer: 3.9.0 next time iPhone is charging". Each app
has:

- **Check Now:** looks at the page at once and installs a waiting update now, plugged in or not.
- **Open GitHub Page:** opens the app's page in your browser.
- **Stop Updating:** the app stays on your device; Sidelight just stops following it.

Turning the **Updates from GitHub** row off on the install page also stops following that app on that device.

## What it says

| Where | What it says | What it means |
|---|---|---|
| The box | That isn't a GitHub page | The link isn't to a GitHub repository. |
| The box | There's no GitHub page there, or it's private | Sidelight can only read public pages. |
| The box | This page's releases have no .ipa or .tipa file to install | Nothing to install. Some apps only offer their source code. |
| The box | GitHub has no checksum for this release's file | Older releases often have none. Download the file yourself and drop it on the window. |
| The box | GitHub asks Sidelight to wait before reading more pages | GitHub allows 60 page reads an hour from each computer. Try again after the time shown. |
| The menu | next time (device) is charging | The update is downloaded and goes in when the iPhone or iPad is next plugged in. |
| The menu | next time (device) is in reach | The device isn't connected or on the same Wi-Fi right now. |
| The menu | (device) signs with another account | The device now installs with a different Apple ID or certificate. Install the app again from its link. |
| The menu | sign in again in Settings | The Apple ID that installed it needs signing in again. |
| A notice | it's another app / it's made for another kind of device | The newest release's file isn't the same app, or isn't for this device. Nothing was installed. |
| A notice | it isn't an app Sidelight can open | The file downloaded whole, but it isn't a working app. Nothing was installed, and it isn't downloaded again. |

## Privacy

Sidelight reads each followed app's page from GitHub (`api.github.com`), with nothing about you or your devices, and
downloads app files from GitHub's download servers. Downloads are kept in Sidelight's data folder only until they're
installed, and any left over are cleared when Sidelight starts. GitHub sees your computer's IP address, as any website does.
