# Quick start

Sidelight puts apps on your iPhone or iPad from your computer, and keeps them working. This page takes you from nothing to your first app, then answers the questions people ask most.

<div align="center">

**Stuck? Jump straight to it**

<a href="#auto-refresh"><img src="../.github/images/jump-auto-refresh.svg" height="28" alt="Auto Refresh"></a>
<a href="#my-phone-isnt-found"><img src="../.github/images/jump-phone-not-found.svg" height="28" alt="Phone not found"></a>
<a href="#sign-in-trouble"><img src="../.github/images/jump-sign-in.svg" height="28" alt="Sign-in trouble"></a>
<a href="#6-turn-on-developer-mode"><img src="../.github/images/jump-developer-mode.svg" height="28" alt="Developer Mode"></a>
<a href="#the-app-wont-open"><img src="../.github/images/jump-app-wont-open.svg" height="28" alt="App won't open"></a>
<a href="#the-install-failed"><img src="../.github/images/jump-install-failed.svg" height="28" alt="Install failed"></a>
<a href="#where-do-i-get-an-app-file"><img src="../.github/images/jump-get-an-app.svg" height="28" alt="Get an app file"></a>
<a href="#windows-and-linux-help"><img src="../.github/images/jump-windows-linux.svg" height="28" alt="Windows or Linux help"></a>

</div>

## Put your first app on your phone

You need:

- a computer (Mac, Windows or Linux)
- a USB cable
- an Apple ID. A free one is fine, and a separate one just for sideloading keeps your main one out of any trouble
- the app's `.ipa` file (don't have one? [Click&nbsp;here](#where-do-i-get-an-app-file))

### 1. Download Sidelight and open it

Grab the download for your computer from the [latest release](https://github.com/second-light/sidelight/releases/latest).

- **Mac:** open the `.dmg` and drag Sidelight into Applications.
- **Windows:** run the installer. If Windows says it "protected your PC", click **More info**, then **Run anyway**. The Windows downloads aren't code-signed yet, so it does this. If the main page asks for Apple's device service, press **Set up** once. That's how Windows works without iTunes.
- **Linux:** take `Sidelight-linux-x86_64.appimage` for most computers, or `Sidelight-linux-aarch64.appimage` for Arm ones (a 64-bit Raspberry Pi, for example). Make it runnable (`chmod +x` followed by the file's name, or Properties in your file manager), make sure `usbmuxd` is installed, then open it. If you have trouble, [click&nbsp;here](#windows-and-linux-help).

### 2. Plug in your phone and tap Trust

Unlock your phone and plug it in. It asks **Trust This Computer?** Tap **Trust** and type your passcode. Until you do, Sidelight's main page says "Trust this computer on" and your phone's name.

If the phone doesn't ask, unplug it and plug it in again.

<div align="center">
<img src="../.github/images/quick-start-trust.png" width="560" alt="Sidelight's main page asking you to trust the computer on the phone">
</div>

<div align="center">
<img src="../.github/images/quick-start-phone-trust.png" width="240" alt="The phone asking Trust This Computer, with Trust and Don't Trust buttons">
</div>

You only do this once per computer. After that your phone can work over Wi-Fi too. If your phone isn't found, [click&nbsp;here](#my-phone-isnt-found).

### 3. Drop in the app

Drag the `.ipa` file onto Sidelight's window. Or click the window and pick the file. It takes `.tipa` files too.

<div align="center">
<img src="../.github/images/quick-start-drop.png" width="560" alt="Sidelight's main page with Drop an app here in the middle">
</div>

### 4. Sign in with your Apple ID

On the next page, press **Sign in** next to Sign with. Type your Apple ID's email and password, then press **Next**. If Apple sends a code to your other devices, type it in and press **Verify**. Sidelight sends your details only to Apple.

<div align="center">
<img src="../.github/images/quick-start-sign-in.png" width="380" alt="The sign-in window with email and password boxes">
</div>

<div align="center">

You only sign in once.

</div>

### 5. Switch on Auto Refresh and press Install

A new app starts with **Auto Refresh** off. Switch it on, then press **Install**. Not sure why you'd want it? [Click&nbsp;here](#auto-refresh).

<div align="center">
<img src="../.github/images/install-dark.png" width="560" alt="The install page with the Auto Refresh switch on">
</div>

<div align="center">

Keep your phone connected until Sidelight says **Finished!**

</div>

<div align="center">
<img src="../.github/images/quick-start-finished.png" width="560" alt="Sidelight saying Finished, with the app now on the phone">
</div>

### 6. Turn on Developer Mode

Phones on iOS 16 or later won't open a sideloaded app until you do this. The switch only shows up once the first app is on your phone, and you only do it once.

1. On your phone, open Settings, then Privacy & Security.
2. Scroll down to Security and turn on **Developer Mode**.
3. Tap **Restart**.
4. When the phone starts up again it asks once more. Tap **Enable** (iOS may ask you to swipe up first) and type your passcode.

<div align="center">
<img src="../.github/images/quick-start-phone-developer-mode.png" width="240" alt="Developer Mode switched on under Security in Privacy and Security">
</div>

### 7. Trust the app and open it

The first time you open the app, your phone may say **Untrusted Developer**. To fix that, open Settings, then General, then VPN & Device Management. Under Developer App, tap your Apple ID, then tap **Trust**. The phone needs an internet connection for this. Then open the app.

<div align="center">
<img src="../.github/images/quick-start-phone-device-management.png" width="240" alt="VPN and Device Management showing your Apple ID under Developer App">
</div>

<div align="center">

That's it. The app is on your phone. Keep reading to make sure it stays there.

</div>

## Auto Refresh

Apps you sideload with a free Apple ID stop opening after 7 days. Auto Refresh renews each one before that, by itself, so you can forget about the 7 days.

### Do I need to tick Auto Refresh?

Yes, if you use a free Apple ID and want the app to keep working. Without it the app stops opening after 7 days and you have to install it again. If you pay for an Apple developer account, apps last a year and you can leave it off.

### Turn it on

Switch **Auto Refresh** on, on the install page, before you press **Install**. A new app starts with it off. When you install a new version of an app that's already on Auto Refresh, it starts on by itself.

<div align="center">
<img src="../.github/images/quick-start-auto-refresh-off.png" width="560" alt="The install page with the Auto Refresh switch off">
</div>

It works with an Apple ID only, so it isn't offered when you install with your own certificate. Want to know more? [Click&nbsp;here](own-certificate.md).

### What to leave running

- **Sidelight.** You can close its window: it keeps going in the menu bar on a Mac, or the system tray on Windows and Linux. On GNOME without a tray icon (Fedora, for example), Sidelight still runs after you close the window. Open it again from your apps. Once your first app is on Auto Refresh, Sidelight also starts with your computer.
- **Your computer,** switched on and awake.
- **Your phone,** plugged in, or unlocked on the same Wi-Fi as your computer, now and then. Sidelight renews each app when it has about 3 days left. Away from home, Refresh from anywhere does it over the internet. Want to know more? [Click&nbsp;here](refresh-from-anywhere.md).

### Check it's working

Click Sidelight's icon in the menu bar (Mac) or system tray, then **Auto-Refresh Apps**. Each app on your phone says how long it has left.

<div align="center">
<img src="../.github/images/quick-start-menu.png" width="640" alt="Sidelight's menu bar menu showing Pixel Arcade runs out in 6 days">
</div>

Seeing "runs out in 2 days" or less means Sidelight hasn't been able to reach your phone. Plug it in, or unlock it on the same Wi-Fi as your computer. **Refresh Now** renews an app straight away. You also get a notification 2 days before an app would stop opening.

### I forgot to tick it

Install the app again with Auto Refresh on. Use the same Apple ID and the app's data stays.

<div align="center">

Want the full details? [Click&nbsp;here](auto-refresh.md).

</div>

## Questions

### My phone isn't found

Sidelight's device menu, top left, says "No device".

- **Cable first.** Try another cable, plugged straight into the computer and not a hub. Unlock the phone and tap **Trust** when it asks.
- **Over Wi-Fi.** Plug the phone in once and tap **Trust**. Sidelight then switches on the phone's own Wi-Fi setting, and Settings shows **Ready without the cable**. After that, the phone shows up when it's on the same Wi-Fi as your computer. The menu marks each phone **USB** or **Wi-Fi**.
- **Same network.** A guest network, or a router that keeps its devices apart (AP isolation, client isolation), hides the phone from your computer. Use your home network.
- **Locked phones doze.** A phone on Wi-Fi can go quiet when it's locked. Unlock it, or use the cable.
- **Windows with no device at all?** Press **Set up** on the main page.

<div align="center">
<img src="../.github/images/quick-start-devices.png" width="560" alt="The device menu listing an iPhone marked USB and an iPad marked Wi-Fi">
</div>

<div align="center">

More: [Without the cable](without-the-cable.md) and [Troubleshooting](troubleshooting.md#finding-the-phone).

</div>

### Sign-in trouble

- **The code never arrives, or the code box keeps coming back.** On a device where you're signed in to the same Apple Account, open Settings, your name, Sign-In & Security, then **Get Verification Code**, and type that in. Or press **Send via SMS** under "Didn't get a code?". Stop after two or three tries, because Apple pauses codes for a while.
- **"Your session has expired" or "Sign in to your Apple ID again".** Apple ended the sign-in. Press **Sign in again**, or go to Settings and **Add Account**, and sign in with the same Apple ID. Your apps and settings are kept.
- **"Apple has locked this Apple ID".** Too many sign-in tries. Stop trying, unlock it at iforgot.apple.com, then sign in once.

<div align="center">
<img src="../.github/images/code-dark.png" width="490" alt="The Apple ID sign-in window asking for the verification code">
</div>

<div align="center">

More: [Sign-in](sign-in.md) and [Troubleshooting](troubleshooting.md#signing-in-to-apple).

</div>

### The app won't open

- **"Untrusted Developer".** That's step 7 above. [Click&nbsp;here](#7-trust-the-app-and-open-it) to jump to it.
- **"Developer Mode Required".** That's step 6 above. [Click&nbsp;here](#6-turn-on-developer-mode) to jump to it.
- **It opened before and now closes straight away.** Its 7 days ran out. Install it again with the same Apple ID, and switch Auto Refresh on so it doesn't happen again. Your app's data stays.

### The install failed

- **"This device already has 3 apps from a free Apple ID."** Apple only allows 3 apps at once per phone with a free Apple ID. Delete one of the apps it lists, then try again.
- **"Apple has stopped this Apple ID from signing apps."** Apple has blocked that Apple ID from signing, and it's nothing to do with the app or Sidelight. Sign in with a different Apple ID.
- **"This device doesn't trust this computer yet."** Plug the phone in, unlock it and tap **Trust**, then try again.
- **"The connection to this device was lost."** Check the phone is still plugged in, or on the same Wi-Fi, then try again. A big app can drop part way over Wi-Fi, so use the cable for those.

<div align="center">
<img src="../.github/images/quick-start-three-apps.png" width="560" alt="Installation Failed, saying the device already has 3 apps from a free Apple ID">
</div>

<div align="center">

More: [Troubleshooting](troubleshooting.md#installing).

</div>

### Where do I get an app file?

Sidelight doesn't come with apps. An app file ends in `.ipa` or `.tipa`. Developers usually share theirs on the app's GitHub page, under Releases, or on their own website. Download it to your computer and drop it on Sidelight, as in step 3.

If the app is on GitHub, there's an easier way. Press **Paste a link** under the drop area and paste the app's GitHub page. Sidelight installs the newest version and keeps it up to date for you. Want to know more? [Click&nbsp;here](app-updates.md).

Only install apps from people you trust.

### Windows and Linux help

- **Windows says "Windows protected your PC".** The Windows downloads aren't code-signed yet. Click **More info**, then **Run anyway**. [Code signing policy](code-signing.md).
- **Linux: nothing happens, or it closes straight away.** Make the file runnable with `chmod +x` followed by its name (`Sidelight-linux-x86_64.appimage` or `Sidelight-linux-aarch64.appimage`), then open it. Install `usbmuxd` from your distribution too, or Sidelight can't see any phone. If it closes at once on an X11 desktop, download the newest AppImage or install `libxkbcommon-x11` (`libxkbcommon-x11-0` on Ubuntu and Debian).
- **Linux: it says it can't mount the AppImage.** Install `fuse3` from your distribution (it's called the same on Ubuntu, Debian, Fedora and Arch), or start it with `--appimage-extract-and-run`. You don't need `libfuse2`.

<div align="center">

More: [Troubleshooting](troubleshooting.md).

</div>

## Still stuck?

[Troubleshooting](troubleshooting.md) covers more problems, and you can ask in [Discussions](https://github.com/second-light/Sidelight/discussions).
