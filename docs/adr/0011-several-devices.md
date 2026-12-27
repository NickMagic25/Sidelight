# 0011: Several devices on one server, including Apple TV

- Status: Accepted. Not yet proved with real devices
- Date: 2026-12-24
- Changes [0005](0005-headless-device-worker.md), which allowed one iPhone or iPad per server
- Changed by [0013](0013-deployment-managed-tailscale.md), where one deployment-managed connection can serve every device, and
  [0014](0014-pair-apple-tv-on-the-web-page.md), which also pairs an Apple TV from the web page. [0015](0015-copy-an-apple-tv-pairing-from-the-desktop.md) allows an alternative this record ruled out.
  [0016](0016-sign-in-through-an-identity-provider.md) lets each device have its own owner

## Context

A household has more than one device, and one server for each means several copies of the same library and Apple sign-in. The
desktop app also supports [Apple TV](../apple-tv.md), which has no cable to pair over.

## Decision

**A server looks after several devices, each on its own.** Every device has its own pairing, address, installed apps, install records and
refresh schedule. A device that is switched off or needs attention doesn't stop the others.

**The library and Apple sign-ins are shared.** An app is imported once and can be installed on any device it was made for.

**Every action names its device.** The server never guesses which one was meant. Refreshing by itself and updating by itself are chosen
for each app on each device.

**iPhone and iPad are paired over USB,** from the desktop app, as in 0005.

**Apple TV is paired on its own network, then handed to the server.** The TV shows a code to a Mac or Linux computer on the same network.
That computer runs `sidelight-cli apple-tv pair --for-server TV.sltv`, which makes a new pairing for the server alone and saves it to a
private file. It doesn't read or change the desktop app's own pairings. The owner uploads the file and then deletes the local copy. The
command is in `sidelight-cli` because releases already include that tool.

> **Corrected on 2026-12-25.** This record said the server can't pair a TV itself. That holds only when the server can't hear the TV's
> announcement on its network. When it can, [the web page does it](0014-pair-apple-tv-on-the-web-page.md), and the file is the fallback.

**A device can be removed, but only from the server** (added on 2026-12-25). The owner confirms it by name, and the server deletes its pairing, install
records, schedules, history and exports. It never contacts the device or uninstalls anything, and shared files and accounts stay. Any
device can go, including the first and the last. The server must be idle, so that no running job loses its records halfway.

**A saved pairing is never replaced.** If a TV stops accepting its pairing, the owner stops managing its apps under the old entry, then
adds the TV again as a new device with a new pairing file. They link and check the new entry before turning on automatic refresh there.

**One job runs at a time across all devices.** The devices share an Apple sign-in and signing key, and two jobs could change them at
once.

**A device holds one copy of each app from the library.** The same app can be on several devices. A second copy on one device, under
another identifier, isn't supported.

**`SIDELIGHT_DEVICE_ADDRESS` applies only to the first device.** The others use the address saved during their setup.

**With the built-in connection, each device gets its own Tailscale node on the server,** with its own sign-in link and expiry. That node and the device must belong to
the same Tailscale user, because the check that the right device answered depends on it. Different devices can have different users.

**The server still has one owner.** Whoever holds the owner token controls every device, and all of them share the Apple sign-ins and
signing keys.

> **Changed on 2026-12-26.** This is still the default. With [an identity provider](0016-sign-in-through-an-identity-provider.md), everyone, admins
> included, sees and controls only their own devices. The Apple sign-ins and signing keys stay shared.

## Alternatives considered

- **One server for each device.** Complete separation, but the library, sign-in and upgrades are repeated for each.
- **Uploading the pairing the desktop already uses for a TV.** Nothing new to pair, but two computers would share one identity, and
  forgetting one would cut off both. **Now allowed as a choice** by [0015](0015-copy-an-apple-tv-pairing-from-the-desktop.md).
- **One Tailscale node shared by all devices.** One sign-in to renew, but every device would need the same Tailscale user, and one
  expired sign-in would stop them all.

## Tradeoffs

- **The owner token now reaches every device.** One leaked token affects the whole household.
- **An Apple TV's pairing file is a key to that TV.** Until it is uploaded and deleted, a copy exists on the computer. For iPhone and iPad,
  the key never leaves the server.
- Apple's limits are shared. A free Apple ID allows 10 App IDs a week across all devices, and 3 apps on each device.
- Whether an app is in use can't be read from an Apple TV, so an automatic update there may close it.
- A long install on one device makes the others wait.
- **Removing a device also removes the proof of what the server installed there.** If it's added again, its apps have to be replaced or
  installed again. A device can't be renamed.
- With the built-in connection, each device adds a server node to Tailscale, and each sign-in has to be renewed separately.
- Someone whose device is on the server has to trust its owner, who can install apps on it.

## Revisit when

- Waiting for other devices becomes a problem.
