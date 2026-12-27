# Install SideStore or LiveContainer

One button puts either of these on an iPhone or iPad in one go, installed and given its pairing file (the file SideStore
needs to talk to your device):

- **[SideStore](https://sidestore.io)** sideloads and refreshes apps on the device by itself, with no computer.
- **[LiveContainer](https://github.com/LiveContainer/LiveContainer)** runs other apps inside itself. A free Apple ID can
  have 3 sideloaded apps on a device, and the ones inside LiveContainer don't count. Sidelight installs the version with
  SideStore inside, so the two together take one of the 3 places.

## Installing it

1. Pick your iPhone or iPad at the top of the window. The button is only there for an iPhone or iPad.
2. Press **Install SideStore or LiveContainer** under the drop area. The box reads both GitHub pages and shows each one's
   version, date and size, and the version already on your device, if there is one.
3. Choose one and press **Install**. Sidelight downloads it, checks it against GitHub's checksum, and installs it with
   your Apple ID, as it does any app. Then it puts the pairing file in.
4. The finished page lists what's left to do on the device. For both:
   1. Unlock the device and, if it asks whether to trust this computer, tap Trust. It asks the first time only, so this
      step is left out after that.
   2. Trust your Apple ID in Settings › General › VPN & Device Management.
   3. Turn on Developer Mode in Settings › Privacy & Security (this step is left out when it's already on). The device
      restarts.
   4. Get WireGuard from the App Store: scan the first QR code with the device's camera.
   5. In WireGuard, tap +, then Create from QR code, and scan the second one. Name it SideStore and turn it on.

The steps are in your language; the names of SideStore's own buttons stay in English, as SideStore shows them. The guide
button on that page opens the app's own instructions.

### Then, for SideStore

Sign in to SideStore with the same Apple ID, then in My Apps tap the days button beside SideStore: 7 DAYS, or 365 DAYS
with a paid Apple ID.

### Then, for LiveContainer

1. Open LiveContainer and tap the small SideStore icon at the top left of its Apps page, beside +. SideStore opens inside
   LiveContainer, with a few first screens: the pairing file is already in, and where it asks for LocalDevVPN, tap Set Up
   Later, as WireGuard does that job.
2. Sign in to SideStore with the same Apple ID, then in My Apps tap Refresh All.
3. Close SideStore and open LiveContainer again. In Settings, tap Import Certificate From SideStore. LiveContainer
   needs the certificate to run apps.

## What Sidelight sets up for you

A new SideStore, on its own or inside LiveContainer, gets these before it first opens. SideStore itself isn't changed, and
one that already has settings keeps them.

- **The pairing file**, of the kind SideStore can use on that iOS version ([without-the-cable.md](without-the-cable.md#the-pairing-file-switch)).
- **WireGuard as its VPN.** "EMProxy (WireGuard) Server" is on in SideStore's Settings › User Customizations, so SideStore
  starts it by itself each time it opens. The second QR code holds the WireGuard file that comes inside SideStore.
- **A sign-in Apple accepts.** To sign in, SideStore has to describe itself to Apple as a Mac. Its own way of doing that on
  the device is refused by Apple at the moment, with error -45063 among others
  ([SideStore #1745](https://github.com/SideStore/SideStore/issues/1745)). So On-Device Anisette is off, and SideStore uses
  `mac-ani.jkcoxson.com`, a server from SideStore's own list, run by one of its developers. It also says it is the same Mac as
  Sidelight does, as Apple has refused the version SideStore uses, with error -20970. You can change both in SideStore's Settings. Apple
  still refuses most new devices, with -29004: see [If it doesn't work](#if-it-doesnt-work).

## When it's already on the device

The box says which version is there.
- **An older version:** the main button updates it. Your data is kept.
- **The same or a newer version:** the main button installs it again.
- **LiveContainer without SideStore:** installing puts the version with SideStore over it. Your apps and data are kept.
- **Just send a new pairing file:** for when SideStore says its pairing file is missing or has stopped working.
  Sidelight makes a new one and puts it into the one you chose, without installing anything. Unlock the device and keep
  it close while it does. LiveContainer without SideStore has no use for one, so the button isn't there for it.

## Keeping it up to date

Installed this way, it's followed by [App Updates](app-updates.md), like an app installed from its GitHub page: a new
version goes on by itself once your iPhone or iPad is in reach, but not while the app is in use. Auto Refresh renews it
before it runs out, as it does every app.

## Which version

- **SideStore:** only the stable version. SideStore's Nightly builds don't read a pairing file put in by a computer today,
  so they'd install but not work. To try a Nightly anyway, paste SideStore's GitHub page with **Paste a link**.
- **LiveContainer:** whichever is newest, its nightly build or a stable version. Its makers put fixes for new iOS versions
  in the nightly first, and the SideStore inside it does read the pairing file.

## If it doesn't work

- **"There isn't room":** the download needs twice its size free on the computer: once for the file, once to sign it (each on its own drive, if
  your temp folder is on another).
- **The file isn't the right app:** Sidelight checks the downloaded app really is the one you chose before installing it,
  and stops if it isn't.
- **The pairing file didn't go in:** unlock the device, keep it close, and press Just send a new pairing file.
- **SideStore can't refresh on the device:** check WireGuard is on, and that EMProxy (WireGuard) Server is on in SideStore's
  Settings › User Customizations. If SideStore was put on by an older Sidelight, press Just send a new pairing file: from
  iOS 26.4 it needs a newer kind.
- **SideStore won't sign in, with error -29004** ("possible environment mismatch"): Apple refuses most newly set-up devices,
  since 25 December 2026 about 19 of every 20 ([apple-changes.md](apple-changes.md#a-refused-machine-identity--29004)), and
  SideStore keeps trying with the refused one. In its Settings › User Customizations tap Reset adi.pb, leave Keep header
  customizations ticked, and sign in again. Each try is a new chance, but it can take many. A SideStore that is already
  signed in isn't affected, and Sidelight can refresh your apps meanwhile.
- **SideStore won't sign in, with error -45063:** a SideStore that has been opened before keeps its old settings. In its
  Settings › User Customizations, turn On-Device Anisette off, then use Reset adi.pb, close it, open it again and sign in.
  If it then says 503, or -20970 as below, change the Mac it says it is.
- **SideStore won't sign in, with error -20970** ("Your account information was entered incorrectly"), though the email and
  password are right: since the evening of 26 December 2026 Apple gives this answer to every sign-in that doesn't name an app
  ([apple-changes.md](apple-changes.md#a-request-that-names-no-app--20970-for-everyone)), and SideStore 0.7.0 doesn't. Nothing in
  its settings puts that right: it needs a newer SideStore. Sidelight can refresh your apps meanwhile. If a newer one still
  says it, Apple may be turning away the Mac it says it is, version 26.6 unless told otherwise. In its Settings › User
  Customizations, open Anisette Client Configuration, put this line in Client Info, tap Save Overrides and sign in again:
  `<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>`
- **Refresh All in LiveContainer's SideStore works for LiveContainer but not for SideStore:** you also have SideStore as an app of its
  own, signed with another certificate. The two share one list, so it shows in both. Nothing is lost: refresh that one in Sidelight.
- **SideStore wants you to sign in again after you opened another one:** you have SideStore as an app of its own and inside
  LiveContainer. The two share one list, with its account in it, and SideStore signs that account out the first time it's
  opened. Sign in again in the one you use.
- **LiveContainer asks for a certificate:** sign in to the SideStore inside it and refresh there first, then import the
  certificate in LiveContainer's Settings.
