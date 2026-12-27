# 0008: Import and follow apps from public links

- Status: Accepted. Not yet proved on a physical device
- Date: 2026-12-24

## Context

At first, every new version had to be downloaded on a computer and imported by hand. The desktop app can install from a GitHub
page or an app source and [keep the app up to date](../app-updates.md). The server needs the same to be useful with every
computer off.

This makes the API fetch addresses that people type and that sources list. Such an address could point at something private on
the owner's network.

## Decision

**The API can import from a public link.** It accepts an IPA file, a GitHub repository's latest release, or an AltStore-style
source. A preview comes first, and importing only adds the app to the library.

**Only public HTTPS addresses are contacted.** The [code](../../apps/sidelight-server/src/sources/network.rs) allows port 443 and public
IP addresses only, and connects to the same address it checked. It checks every redirect and listed download the same way. It
never sends the owner token, and never logs or shows the address a download was redirected to.

**Following an app is one choice, and changing the device is another.**

1. Following checks every 6 hours and imports newer versions into the library.
2. Device updates are off until the owner turns them on for that app on each device, after installing the followed version there.

**A device update needs all of this:**

- a SHA-256 checksum published by the source, matching the file
- a plain numeric version that is higher than the installed one and every other copy in the library
- the same app, installed by this server on that device and unchanged since
- an app that doesn't contain the signing key, because [each copy of the key needs a person's yes](0012-full-signing-features.md)

**When in doubt, device updates turn off.** This happens if a release changes, doesn't match or can't be compared. The owner
checks it and turns them on again, and the page gives the reason until then. A source that can't be reached is tried again within
minutes, then ever later. One with nothing to use yet, such as a release whose files are still uploading, is waited for. A download that failed is
tried again after six hours, and a file that isn't an IPA after a day. A release refused for what it is isn't downloaded again unless the owner
checks for updates.

**Followed apps are listed in the API's data folder,** like the managed apps in [0005](0005-headless-device-worker.md#decision), and
for the same reason.

## Alternatives considered

- **Importing only by hand.** Safest, but the server couldn't keep apps current by itself.
- **Updating the device whenever a new version appears.** One less choice, but following an app would then let its publisher put
  code on the device without the owner having agreed to it.
- **Fetching in the browser.** Most sites don't allow another page to read their files, and it needs a browser open.
- **Private repositories and links with access tokens.** The server would have to store more secrets.

## Tradeoffs

- **A checksum doesn't make an app safe.** It shows that the file is the one the source listed. The publisher still controls what
  the app does, so device updates are for publishers the owner trusts.
- Versions such as `1.2-beta` can't be compared, so they are never installed automatically. GitHub pre-releases require explicit opt-in for each subscription. Drafts are always excluded.
- At a [configured storage limit](../server-worker.md#limit-what-followed-apps-keep), an incoming release
  can replace the oldest eligible automatic imports of its own bundle. Manual imports, defaults and versions in use
  stay protected. Imports pause when these protections leave too little room.
- GitHub limits how often one address can ask without signing in. Following many GitHub apps can reach that limit.
- An automatic update waits while the app is in use, or if the device doesn't say. There is no time limit, so an app that is always in
  use stays on its old version. The check reads the device's activity log and can miss an app that is open but idle.
- The API now needs outbound internet access.

## Revisit when

- People need private sources.
