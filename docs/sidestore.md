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
   1. Trust your Apple ID in Settings › General › VPN & Device Management.
   2. Turn on Developer Mode in Settings › Privacy & Security (this step is left out when it's already on). The device
      restarts.
   3. Get WireGuard from the App Store: scan the QR code with the device's camera.

The steps are in your language; the names of SideStore's own buttons stay in English, as SideStore shows them. The guide
button on that page opens the app's own instructions.

### Then, for SideStore

1. In SideStore, Settings › User Customizations: tap Export WireGuard Config, add it in WireGuard and switch it on. Then
   switch on EMProxy (WireGuard) Server, open SideStore again and tap Settings › Developer Options › Start EMProxy.
2. Sign in to SideStore with the same Apple ID, then in My Apps tap the days button beside SideStore: 7 DAYS, or
   365 DAYS with a paid Apple ID.

### Then, for LiveContainer

1. Open LiveContainer, then SideStore with the button at the top left of its Apps page.
2. In SideStore, set up WireGuard and EMProxy as above.
3. Sign in to SideStore with the same Apple ID, then in My Apps tap Refresh All.
4. Close SideStore and open LiveContainer again. In Settings, tap Import Certificate From SideStore. LiveContainer
   needs the certificate to run apps.

## When it's already on the device

The box says which version is there.
- **An older version:** the main button updates it. Your data is kept.
- **The same or a newer version:** the main button installs it again.
- **LiveContainer without SideStore:** installing puts the version with SideStore over it. Your apps and data are kept.
- **Just send a new pairing file:** for when SideStore says its pairing file is missing or has stopped working.
  Sidelight makes a new one and puts it into the one you chose, without installing anything. Unlock the device and keep
  it close while it does.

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
- **SideStore can't refresh on the device:** check WireGuard is on and EMProxy was started.
- **LiveContainer asks for a certificate:** sign in to the SideStore inside it and refresh there first, then import the
  certificate in LiveContainer's Settings.
