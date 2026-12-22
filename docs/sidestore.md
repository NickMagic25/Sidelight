# Install SideStore

[SideStore](https://sidestore.io) is an app that sideloads and refreshes apps on an iPhone or iPad by itself, with no
computer. Sidelight can put it on your device in one go: the newest stable version, installed and given its pairing
file, the file SideStore needs to talk to your device.

## Installing it

1. Pick your iPhone or iPad at the top of the window. The button is only there for an iPhone or iPad.
2. Press **Install SideStore** under the drop area. The box reads SideStore's GitHub page and shows the newest stable
   version, its date and size, and the version already on your device, if there is one.
3. Press **Install**. Sidelight downloads SideStore, checks it against GitHub's checksum, and installs it with your
   Apple ID, as it does any app. Then it puts the pairing file into SideStore.
4. The finished page lists what's left to do on the device:
   1. Trust your Apple ID in Settings › General › VPN & Device Management.
   2. Turn on Developer Mode in Settings › Privacy & Security (this step is left out when it's already on). The device
      restarts.
   3. Get WireGuard from the App Store: scan the QR code with the device's camera.
   4. In SideStore, Settings › User Customizations: tap Export WireGuard Config, add it in WireGuard and switch it on.
      Then switch on EMProxy (WireGuard) Server, open SideStore again and tap Settings › Developer Options › Start
      EMProxy.
   5. Sign in to SideStore with the same Apple ID, then in My Apps tap the days button beside SideStore: 7 DAYS, or
      365 DAYS with a paid Apple ID.

   **SideStore's guide** on that page opens SideStore's own instructions.

The steps are in your language; the names of SideStore's own buttons stay in English, as SideStore shows them.

## When SideStore is already on the device

The box says which version is there.
- **An older version:** the main button updates it. Your SideStore data is kept.
- **The same or a newer version:** the main button installs it again.
- **Just send a new pairing file:** for when SideStore says its pairing file is missing or has stopped working.
  Sidelight makes a new one and puts it into SideStore, without installing anything. Unlock the device and keep it
  close while it does.

## Keeping it up to date

SideStore installed this way is followed by [App Updates](app-updates.md), like an app installed from its GitHub page:
a new stable version goes on by itself once your iPhone or iPad is in reach, but not while SideStore is in use. Auto Refresh renews it
before it runs out, as it does every app.

## Which SideStore

Only the stable version is offered. SideStore's Nightly builds don't read a pairing file put in by a computer today,
so they'd install but not work. To try a Nightly anyway, paste SideStore's GitHub page with **Paste a
link**.

## If it doesn't work

- **"There isn't room":** the download needs twice its size free on the computer: once for the file, once to sign it (each on its own drive, if
  your temp folder is on another).
- **The file isn't SideStore:** Sidelight checks the downloaded app really is SideStore before installing it, and
  stops if it isn't.
- **The pairing file didn't go in:** unlock the device, keep it close, and press Just send a new pairing file.
- **SideStore can't refresh on the device:** check WireGuard is on and EMProxy was started (step 4).
