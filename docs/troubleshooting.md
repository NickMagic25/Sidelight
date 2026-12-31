# Troubleshooting

Problems that can come up, grouped by area. Each entry gives what appears on screen (the exact message where there is
one), the cause and what to do; the linked documents explain the design behind each.

## Apple ID and Apple's limits
Sidelight signs apps with your Apple ID, the same way Xcode does. Apple decides what that Apple ID may do. In 2026
Apple has stopped some free Apple IDs from signing apps ("The provisioning profile is banned"), with every sideloading
tool and with Xcode itself, without explaining why. Sidelight keeps its requests to Apple to a minimum, but it can't
prevent this, and nobody outside Apple can undo it. If you'd rather not risk your main Apple ID, use a separate Apple
ID just for sideloading. Too many failed sign-ins in a short time make Apple lock an account; if that happens, stop
trying and unlock it at iforgot.apple.com. The two messages are below: "Apple has locked this Apple ID" (signing in)
and "Apple has stopped this Apple ID from signing apps" (installing).

## Getting more detail
- Sidelight writes its log to standard error, at the level set by `RUST_LOG`. Quit Sidelight from the menu bar or tray
  (or with the Quit Sidelight button in Settings, when the icon is hidden) first (only one copy runs at a time), then
  start it from a terminal:

  ```sh
  # macOS
  RUST_LOG=info /Applications/Sidelight.app/Contents/MacOS/Sidelight
  ```

  ```bat
  :: Windows (cmd). Release builds have no console window, so send the log to a file.
  set RUST_LOG=info
  "C:\Program Files\Sidelight\Sidelight.exe" 2> "%USERPROFILE%\Desktop\sidelight.log"
  ```

  `RUST_LOG=sidelight_utils=debug` also logs each phone connecting to and disconnecting from Apple's device service.
- Sidelight's data folder is `%APPDATA%\Sidelight` on Windows, and `~/.config/Sidelight` on macOS and Linux
  (`$XDG_CONFIG_HOME/Sidelight` when that is set). A data folder left by Impactor (`PlumeImpactor`, in the same place)
  is moved into Sidelight's on its first launch, unless Sidelight already has one. Quit Impactor first: while it runs,
  Sidelight says so and closes.
  `sidelight.log` there keeps what went wrong and every step of [app updates](app-updates.md), with device names,
  emails and device numbers hidden: attach it to a report. Past 1 MB it starts afresh, the last one kept as
  `sidelight.log.old`. `results.log` there records Apple's answer to every sign-in and developer-service call, as
  codes only, never an email, password or token ([apple-changes.md](apple-changes.md)).

## Finding the phone

### The device list says "No Device" on Windows, whatever is plugged in
- Cause: Windows has no Apple device service. It comes only with Apple's software: iTunes from Apple's website
  installs Apple Mobile Device Support; the Microsoft Store iTunes runs its own copy, but only once iTunes has been opened.
- What to do: press "Set up" on the line "This PC needs Apple's device service." on the main page, and choose Yes when
  Windows asks. To check the service by hand, in PowerShell: `Get-Service -Name "Apple Mobile Device Service"`.
- Set up downloads Apple Mobile Device Support from Apple, checks Apple's signature and installs it, with no iTunes
  ([windows-device-service.md](windows-device-service.md)).

### "Apple's device service hasn't started."
- Cause: Apple Mobile Device Support is installed but its service hasn't answered for 30 seconds. After Set up, Windows
  Installer sometimes wants a restart before the service runs; later, the service may have stopped or been switched off.
- What to do: restart the PC, then plug in the phone. If the line comes back, open Windows' Services, find "Apple Mobile
  Device Service", set its Startup type to Automatic and press Start.

### "Apple's device service couldn't be set up."
The line under it says why:

| Line | What to do |
|---|---|
| Apple's list of downloads didn't include it. Try again later. | Try again later. If it persists, install iTunes from Apple's website, which includes Apple Mobile Device Support. |
| The download from Apple didn't finish. Check your internet. | Check the connection, then press "Try again". |
| Sidelight couldn't save the download. Check there's free space. | Free some space on the drive that holds the temp folder, then "Try again". |
| The download wasn't signed by Apple, so it wasn't used. | Something changed the file on the way (a proxy or security software). The file is never installed. Try again on another network. |
| Windows wasn't allowed to make the change. | Press "Try again" and choose Yes when Windows asks. On a managed PC, an administrator has to allow it. |
| Another installation is under way. Try again once it ends. | Wait for the other installer (often Windows Update) to finish. |
| Apple's installer stopped with code *N*. | Windows Installer's own log is kept at `%TEMP%\Sidelight device service install.log`. |

### Set up isn't offered on Windows on ARM or 32-bit Windows
- Cause: Apple's package carries an x64 USB driver only, and Apple's catalogue lists no ARM package.
- What to do: Sidelight can't set the service up on these PCs; it has to come from Apple's own software. Installing
  Apple's software on these PCs hasn't been tested.

### No phone on Linux
- Cause: Linux has no Apple service; Sidelight talks to the open-source `usbmuxd` daemon instead.
- What to do: install `usbmuxd` from the distribution's packages and make sure it is running.

### No phone over Wi-Fi on Linux
- Cause: on Linux, Sidelight finds a phone on Wi-Fi only once the phone has trusted the computer on the cable with
  Sidelight running ([without the cable](without-the-cable.md)).
- What to do: plug the phone in once and tap Trust if it asks, then unplug it. On the same network it shows in the
  device menu marked Wi-Fi within about 15 seconds. Do the same after the phone has forgotten the computer (Reset
  Location & Privacy, or erased): until then it doesn't show over Wi-Fi. A desktop firewall (ufw, firewalld) needs
  no change; one set to block Bonjour (mDNS, UDP port 5353) stops it. Adding a phone with no cable does need a change:
  [let it in on TCP port 27627](without-the-cable.md#adding-a-phone-with-no-cable-at-all).

### Sidelight closes as soon as it opens on Linux
- Cause: on an X11 desktop, the window needs `libxkbcommon-x11`. The AppImage carries it from 1.2.1; 1.2.0's
  didn't, nor does a copy built without the AppImage, and minimal installs (Xfce, MATE, a bare Ubuntu 22.04) may lack
  it. The log ends with "Library libxkbcommon-x11.so could not be loaded".
- What to do: download the newest AppImage, or install it from the distribution's packages (`libxkbcommon-x11-0` on
  Ubuntu and Debian, `libxkbcommon-x11` on Fedora and Arch).

### The phone flashes on the cable and never appears
- Cause: the cable or port. A phone that keeps connecting and disconnecting is on a cable that doesn't carry power or
  data properly.
- What to do: try another cable, ideally Apple's, plugged straight into the computer rather than through a hub.

### The phone shows on the cable but never over Wi-Fi
- Cause: a phone is listed over Wi-Fi only when Wi-Fi syncing is on for it, it trusts this computer (it was plugged in
  here once and Trust tapped), and it is on the same network as the computer. On the Mac, Apple's device service finds
  it; on Windows, Sidelight finds it itself, with no Bonjour and no firewall change.
- What to do: plug it in by cable once and let it trust the computer: Sidelight then switches the setting on (Finder's
  "Show this iPhone when on Wi-Fi", iTunes' "Sync with this iPhone over Wi-Fi"), and Settings' This device says
  "Ready without the cable". The phone keeps the setting. Then check both are on the same Wi-Fi. In the device menu, a
  phone on Wi-Fi is marked Wi-Fi and a phone on the cable is marked USB; a phone connected both ways is listed twice.
  A guest network, or a router set to keep its devices apart ("AP isolation", "client isolation"), hides the phone from
  the computer: use the home network. ([without-the-cable.md](without-the-cable.md))

### A phone is listed with no name
- Cause: the phone didn't report its name within 10 seconds of connecting.
- What to do: unplug it and plug it in again, unlocked.

## Trust and pairing

### "Trust this computer on *phone*" on the main page
- Cause: the phone on the cable doesn't trust this computer yet: it was never paired with this computer's device
  service (Windows keeps the records in `C:\ProgramData\Apple\Lockdown`, so a reinstalled or replaced device service
  starts with none), or its trust settings were reset (Settings, General, Transfer or Reset iPhone, Reset, Reset
  Location & Privacy). Installs and refresh from anywhere need the pairing.
- What to do: unlock the phone, tap Trust and enter the passcode; the line disappears once the phone trusts the
  computer. If no box appears, unplug the phone and plug it in again. Over Wi-Fi a phone can't be asked: use the cable.
- Sidelight raises the box itself on Windows, and on macOS and Linux shows the line until the system's box is answered
  ([trust.md](trust.md)); there is no Trust Device button.

### "*phone* didn't trust this computer"
- Cause: "Don't Trust" was tapped, or the box was dismissed. iOS doesn't ask again on the same cable connection.
- What to do: unplug the phone, plug it in again, unlock it and tap Trust.

### "This device doesn't trust this computer yet." when an install fails
- Seen as: an install ends with "This device doesn't trust this computer yet. Plug it in by cable, unlock it and tap
  Trust, then try again." The phone's own words behind it are "missing PairRecordData in pair record response" (no
  pairing record here), "user denied pairing trust" (Don't Trust tapped on this cable connection) or "device does not
  have pairing file" (the phone no longer accepts the record).
- What to do: as it says. The main page's Trust line shows until the phone trusts the computer.

## Signing in to Apple

### The verification code never arrives, or the code box keeps coming back
- Cause: Apple refuses the old Mac (macOS 10.12.6) that the default anisette server reports, on the calls that send
  and check codes. Sidelight presents a current Mac instead, and moves to another anisette server if one is refused
  ([sign-in.md](sign-in.md), [apple-changes.md](apple-changes.md)).
- If a code still doesn't appear: on an iPhone, iPad or Mac signed in to the same Apple Account, open Settings, your
  name, Sign-In & Security, and choose Get Verification Code, then type that code into Sidelight's code box. "Send via
  SMS" under "Didn't get a code?" asks for a text instead. Stop after two or three failed rounds: Apple then limits the
  account for a few hours.

### "Apple accepted the code but keeps asking for a new one, so it isn't recognising this computer, even with new Anisette data."
- Cause: Apple takes the code but doesn't recognise the computer's identity (its anisette data). After the second
  accepted code Sidelight gives the computer new anisette data and asks for one more code ("Apple didn't
  recognise this computer, so Sidelight gave it new Anisette data."); this message means Apple still didn't recognise it.
- What to do: try again later. "Reset Anisette Data" in Settings, under Troubleshooting, resets every route's identity
  as a last resort.
- Sidelight makes that reset at most once in a sign-in ([sign-in.md](sign-in.md), "Automatic anisette reset").

### "Apple can't sign you in right now (-36607). Try again later."
- Up to 1.5.0: "Authentication SRP error -36607: Unable to sign you in to your Apple Account. Try again later."
- Cause: Apple refused the sign-in for now and gave no reason. The number is Apple's own, and may be another one.
- What to do: wait, then sign in once. Sidelight doesn't try again by itself, as repeated tries can lock an Apple ID.

### "Apple wants something done on this Apple ID first (...)."
- Up to 1.5.0: "Authentication extra step required", with the name of the step.
- What to do: sign in at account.apple.com, finish what it asks for, such as new terms or a missing detail, then sign in
  to Sidelight again.

### "The Anisette servers aren't working properly just now, and signing in needs one."
- Up to 1.5.0: wording such as "Anisette server, headers: answered 502".
- Cause: the servers were reached, but none gave a usable answer. Your internet connection is fine.
- What to do: try again in a few minutes.

### "Sidelight couldn't read or save its own files (...)."
- Cause: the disk is full, or this computer's user account may not write in Sidelight's data folder. The words in the
  brackets say which.
- What to do: if it says "no storage space", free some. If it says "permission denied", check that your user account on
  this computer may change files in Sidelight's data folder. Then sign in again.

### "Apple says this email or password is wrong (-20970)."
- The number is -22406 or -20101 when Apple knows the email and the password isn't the right one.
- Up to 1.4.3, and in sidelight-cli up to 1.5.0: "Authentication SRP error -20970: Your account information was entered incorrectly."
- Cause: the email or password is wrong. In 1.4.2 and earlier, everyone gets this since 26 December 2026, a right password
  included: Apple began to turn away sign-ins that don't name an app.
- What to do: update to 1.4.3 or later and sign in again. If it still shows, check the email and password at
  account.apple.com ([apple-changes.md](apple-changes.md), "A request that names no app").

### "This action could not be completed. Try again. (Apple error -22410) Sidelight has already reset this computer's Anisette data; try again later."
- Up to 1.5.0: "Authentication SRP error -22410: This action could not be completed. Try again."
- Cause: Apple refused the computer's anisette data at the password step. Sidelight resets that route's anisette data
  and signs in again (Apple may ask for a code); the message shows only when Apple refuses after the reset too. The same
  goes for -45061.
  Anisette data that saved sign-ins use isn't reset: the sign-in moves to another server, or ends with "Sidelight didn't
  reset it, as saved sign-ins use it". Then wait, or press "Reset Anisette Data", which ends every saved sign-in.
- "This action could not be completed due to possible environment mismatch" (-29004) says nothing about the account or
  password: since 22 December 2026 Apple refuses many newly set-up computers. Sidelight sets the computer up again,
  several times at once and up to 90 in all, which can take a minute or two, before it shows this: signing in again
  starts another 90. In 1.4.1 and earlier: press "Reset Anisette Data" and sign in again, a few times if needed
  ([apple-changes.md](apple-changes.md), "A refused machine identity").
- What to do: try again later; "Reset Anisette Data" in Settings is the last resort.

### "This version of Sidelight can't sign in any more", or "Apple is turning this version of Sidelight away"
- Cause: Apple changed what it wants from a sign-in, so it refuses this version, whatever email and password you type.
  Sidelight checks that before it says so ([apple-changes.md](apple-changes.md#moving-on), step 3).
- What to do: press Update if the button is there. If not, there's no newer version yet, or Check for Updates is off:
  try again later, or look on [GitHub](https://github.com/second-light/sidelight/releases).

### "The sign-in has expired. Sign in again for a new code."
- Cause: the sign-in waited too long on the code screen, and Apple's session for it ran out (Apple answered the code
  check with 401 or 403).
- What to do: start the sign-in again from the email screen; a new code is sent.

### "Apple refused the sign-in at its first step (...), through every Anisette server and Mac identity tried."
- Cause: Apple turned the computer away before the password step on every route Sidelight knows. This usually means
  Apple changed something, or every anisette server is down at once. With -20970 in the brackets (up to 1.4.3, and in sidelight-cli),
  Apple no longer takes the Mac version Sidelight signs in as, or wants something new in the request: only a newer Sidelight puts that right.
  It doesn't mean the email or password is wrong.
- What to do: try again later, and check for a newer Sidelight ([apple-changes.md](apple-changes.md)).

### "Apple's sign-in service failed (...). Try again in a few minutes."
- Cause: Apple's server failed while it checked the password (HTTP 503, or an answer that is "not readable", such as a
  web page), at every try and through one other Anisette server if one answers; or Apple answered with another HTTP
  error, such as 429 (too many requests). It doesn't mean the password is wrong.
- What to do: wait a few minutes before trying again, as many attempts close together can lock an Apple ID
  ([sign-in.md](sign-in.md)).

### "Apple's sign-in service couldn't be reached. Check the internet connection and try again."
- Cause: the connection to Apple dropped, or never opened, while Sidelight sent the password, asked for a code or checked
  one. A firewall or VPN that blocks `gsa.apple.com` does the same.
- What to do: check the internet connection. On the code screen, type the code again, or press "Send via SMS" if none has
  come; on the email screen, type the password and press Next again.

### "Sidelight couldn't reach an Anisette server, which signing in needs. Check the internet connection and try again."
- Cause: the computer is offline, or a firewall or VPN blocks the Anisette servers. A sign-in starts by trying each
  server on its list, and the message is about the last one; later it is about the one the sign-in uses.
  ([apple-changes.md](apple-changes.md))
- What to do: check the internet connection. On the code screen, type the code again, or press "Send via SMS" if none has
  come; on the email screen, type the password and press Next again. If other websites open, the servers may be down: try
  again later.
- Any other fault of a server keeps its technical words ("Anisette error: ..."), such as "answered 502 Bad Gateway".

### "Sidelight couldn't reach an Anisette server, which this sign-in needs." or "The older server this sign-in uses isn't answering."
- Cause: an install or refresh needs an Anisette server. The first message means that none of those that can stand in
  for each other answered, usually because the computer is offline. The second is an Apple ID signed in through the
  first server Sidelight used, which no other can stand in for.
  ([apple-changes.md](apple-changes.md#when-a-server-is-down))
- What to do: the sign-in is kept, so try again later. For the second, or to avoid it, press "Sign in again" beside the
  Apple ID in Settings: that moves it to the servers that can stand in for each other.

### "Apple accepted the code, then refused the sign-in (...)."
- Cause: Apple's sign-in service failed just after the code, three times in a row, or turned the sign-in away (HTTP
  429: too many requests). Other servers aren't tried, as the code belongs to this one.
- What to do: try again in a few minutes. Apple may not ask for another code.

### "Apple accepted the sign-in, but the next step failed (...), so the account wasn't added."
- Cause: Apple took the password and code, then didn't give the token or the team list Sidelight needs. The
  reason is in the brackets, and in `results.log` (`app token`, `listTeams`).
- What to do: if Apple's words in the brackets ask for something, such as accepting an agreement, do that first. Then
  try again in a few minutes. If it keeps failing, report it with the last lines of `results.log`
  ([apple-changes.md](apple-changes.md), "The result log"); it holds no email, password or token.

### "Apple accepted the sign-in, but Sidelight couldn't save the account (...)."
- Cause: `accounts.json` in the data folder can't be read or written; the reason is in the brackets.
- What to do: check that the folder can be written to and the disk isn't full, then sign in again. If the brackets say
  the settings file is damaged, quit Sidelight and open it again first: it renames the damaged file to
  `accounts.unreadable.json` (`accounts.unreadable-2.json` and so on if there is one already) and starts a new one, so
  sign in again and set up Auto Refresh again. `sidelight-cli account login` does the same before it asks for the
  password, and says where the damaged file is.

### "Apple has locked this Apple ID after too many sign-in attempts." (Apple's -20209)
- Cause: Apple locks an account after too many sign-in attempts in a short time (for example, a dozen within an hour).
  The lock covers the whole Apple ID (iCloud and purchases too) until it is unlocked. Sidelight ends the sign-in at
  Apple's answer, without trying another route; sidelight-cli shows the same words above Apple's own ("This Apple
  Account has been locked for security reasons").
- What to do: stop trying for now. Unlock the account through Apple at iforgot.apple.com (it needs a trusted phone or
  number), then sign in once.

## Installing

### "Developer API error 1100 ... Your session has expired. Please log in."
- Cause: the sign-in Sidelight keeps for the Apple ID has run out at Apple. Sidelight keeps a token, not the password,
  so it can't sign in again automatically. Auto Refresh uses the same token and fails the same way until it is renewed.
- It can also end for everyone at once: Apple ties the sign-in to the computer identity the sign-in server (the
  Anisette server) gave, so when that server is reset, every sign-in made through it ends. That happened on
  19 December 2026. Apps already on the phone keep working until their own 7 days are up.
- What to do: in Settings, press "Add Account" and sign in with the same Apple ID. The new sign-in replaces the old
  one. If the Apple ID belongs to more than one team, choose the team again. Then install again.

### "Certificate reset required": "Sidelight needs to reset your certificate. This breaks existing SideStore and AltStore installs."
- Cause: Sidelight needs a new development certificate (for example on a new computer), and the team already has as
  many as Apple allows.
- What to do: Continue lets Sidelight revoke one of the team's existing certificates. Apps another tool, such as
  SideStore or AltStore, signed with that certificate stop working; Cancel stops the install.
- After a new certificate, Auto Refresh signs every app of that team again in full, as new profiles alone wouldn't
  make apps signed with the old certificate open ([auto-refresh.md](auto-refresh.md)). Refreshes wait while the
  question is open.

### "Too many certificates": a list of certificates to choose from
- Cause: Sidelight needs a new development certificate, the team already has as many as Apple allows, and none of
  Sidelight's own can be revoked: every one left was made by another tool or computer (iLoader, Sideloadly, Xcode on
  another Mac). Sidelight never revokes those unasked.
- What to do: pick one and press Revoke. Each row shows the name Apple keeps for the tool or computer that made it,
  and the day it was made. Sidelight revokes it, makes its own and carries on. Apps signed with the revoked
  certificate stop opening until they are installed again. Cancel stops the install and revokes nothing.
- Auto Refresh and Export P12 ask the same way: the window opens with the list, and refreshes wait while it is open.
  After Cancel in Auto Refresh, that Apple ID's apps wait 6 hours before it asks again.
- sidelight-cli `sign` shows the same list in a terminal. In a script, name the certificate with
  `--revoke-certificate <serial number>`; without it, the error lists each certificate with its serial number.

### "Apple has stopped this Apple ID from signing apps for this device." (0xe8008024 or 0xe8008018)
- What iOS says: "The provisioning profile is banned" (`0xe8008024`) or "The identity used to sign the executable is
  no longer valid" (`0xe8008018`), when installing or refreshing. Apps already on the device may also say they are no
  longer available.
- Cause: Apple has stopped the Apple ID's team from signing apps that devices will accept. It follows the Apple ID,
  not the app, the certificate, the computer or the sideloading tool: it has affected Xcode too. Apple hasn't said
  why, and no way to lift it is known. Reports so far are all of free Apple IDs. The Apple ID itself still works for everything else.
- What Sidelight does: shows a plain explanation instead of the error code, and stops Auto Refresh for every app of
  that Apple ID (Settings shows "Auto Refresh stopped" under it, and the tray menu beside each app), so Apple isn't
  asked again every few hours for profiles the device will refuse. A successful install from the window with that
  Apple ID starts Auto Refresh again; an install with a different Apple ID moves that phone's apps to the new one.
  "Refresh Now" in the tray menu still tries when asked. An install that sends only what changed doesn't fall back to
  sending the whole app after this refusal.
- What to do: to keep sideloading, sign in with a different Apple ID and install again. Revoking certificates, making
  a new one or a new App ID doesn't help.

### Limits of a free Apple ID
Apple doesn't publish these numbers; they are what sideloading tools consistently report:
- An app signed with a free Apple ID stops opening 7 days after it was signed. A paid developer team's apps last a
  year. Auto Refresh renews them before then ([auto-refresh.md](auto-refresh.md)).
- At most 3 sideloaded apps at once on each device. The phone refuses a fourth.
- At most 10 App IDs in 7 days. Every new app takes one, and every app extension inside it (widgets, share
  extensions) another. To save App IDs, untick the add-ons you don't need under More options
  ([add-ons.md](add-ons.md)). Ticking "Use one App ID" registers only the app itself; its extensions may then
  not work. Installing the same app again reuses its App ID.

### An extension "has an ID that doesn't start with its app's ID"
- Cause: the phone only accepts an extension (a widget, a share button) whose bundle ID starts with its app's ID, and a Watch
  app's widgets must start with the Watch app's. Sidelight gives every app and extension inside the app, the Watch app's
  widgets too, the new ID in place of the old at its start. An extension that never started with its app's ID (an odd app, or
  one added with Add Bundle) keeps its own ID, and the phone refuses it.
- What to do: the failed screen names the extension. Untick it in the Add-ons list under More options (or untick the Apple Watch
  app that holds it), or take it out of the Tweaks list if you added it there, and install again ([add-ons.md](add-ons.md)).

### "Installed with another Apple ID"
- Cause: the copy already on the phone was signed with a different Apple ID (another team). Installing over it keeps
  its files, but the new copy can't read what the old one kept in the keychain, so some apps start from scratch, and a
  game may overwrite the old progress with a new save.
- What to do: to keep the data, choose Cancel and install with the Apple ID used before.
- With the same Apple ID, Sidelight signs the new copy with the old copy's keychain groups, so an app first installed
  by another tool keeps its keychain items ([keychain.md](keychain.md)).

### An app appears twice, or starts from scratch, after switching sideloading tool or Apple ID
- Cause: Sidelight gives each app a bundle ID of its own: the app's own plus `.` and the signing team's ID (for example
  `com.example.app.ABCDE12345`). iOS keeps each app's data under its bundle ID, so a different Apple ID, or a tool that
  picks IDs differently, makes a second app with empty data beside the first.
- What to do: the old app still has its data unless it was deleted. To keep using it, sign it again with the same tool
  and Apple ID as before. Stick to one tool and one Apple ID per app.

### An install over Wi-Fi waits at the start, or says the device stayed asleep (Windows)
- Cause: locked and left alone, a phone on Wi-Fi dozes between short wakes, an iPad for up to 9 minutes at a time.
  Sidelight waits for it to wake, up to 10 minutes, then keeps it awake until the install or refresh is done.
- What to do: unlock the phone, or plug it in. "Device stayed asleep on Wi-Fi for 10 minutes" means it didn't wake in
  that time. ([without-the-cable.md](without-the-cable.md))

### A large app fails part way over Wi-Fi ("AFC_E_MUX_ERROR")
- Cause: a transfer of several gigabytes over Wi-Fi can drop.
- What to do: install large apps over the cable, choosing the `[USB]` entry in the device list. A refresh sends a few
  kilobytes (a new profile), or, when the app has to be signed again, its changed files (the program, `Info.plist`,
  the signature and the profile), so Wi-Fi is usually fine for that.

### An install over an app already on the phone fails for lack of space
- Cause: a full install over an installed app needs about twice the app's size free on the phone while it runs.
- What to do: free space on the phone. When the app was last installed from this computer, Sidelight sends only the
  files that changed and the phone builds the new copy from the installed one ([fast-update.md](fast-update.md)).

### An update sent the whole app
- Cause: expected the first time, and whenever the copy on the phone doesn't match what this computer last sent
  (installed another way or from another computer, or reinstalled). Sidelight then falls back to a full install
  and remembers it for next time ([fast-update.md](fast-update.md)).

### sidelight-cli: the device service "isn't answering"
- Cause: the service that finds devices on the cable isn't running, or gave no answer for 10 seconds. A
  paired Apple TV can still be chosen, and on Windows and Linux a device on Wi-Fi.
- What to do: restart the computer. On Windows, if the service was never set up, open Sidelight and press "Set up". On
  Linux, check usbmuxd is installed and the device is plugged in.

### sidelight-cli: "Device ... not found" with `--udid`
- Cause: no phone with that UDID is connected. (Up to 1.4.2 `--udid` took only the device service's number for the
  phone, not its UDID.)
- What to do: check the phone is unlocked, on the cable or on this Wi-Fi, or leave `--udid` out and choose it from the
  list sidelight-cli shows.

## Opening the app on the phone

### "Untrusted Developer"
- Cause: the phone hasn't yet been told to trust apps signed by this Apple ID.
- What to do: on the phone, open Settings, General, VPN & Device Management, choose the Apple ID under Developer App,
  and tap Trust. The phone needs an internet connection for this.

### "Developer Mode Required"
- Cause: iOS 16 and later open apps signed for development only with Developer Mode on.
- What to do: Settings, Privacy & Security, Developer Mode (it appears once such an app is installed): turn it on,
  let the phone restart, and confirm.

### The app opened before but now closes at once
- Cause: its profile has run out (7 days with a free Apple ID, a year with a paid team).
- What to do: install it again with the same Apple ID; its data is kept. To stop it happening, tick "Auto Refresh"
  when installing ([auto-refresh.md](auto-refresh.md)).

## Auto Refresh
Auto Refresh needs Sidelight running, the computer on and awake, and the phone reachable: plugged in, unlocked on the
same Wi-Fi, or, with refresh from anywhere, on any Wi-Fi with Tailscale on. Closing the window leaves Sidelight in the
menu bar or tray (or running with no icon, when Show in Menu Bar or Show in System Tray is off in Settings), and
"Launch on Startup" in Settings, switched on by the first app kept for Auto Refresh, starts it with the computer. An
app is due 3 days before its profile ends, and Sidelight checks every 3 minutes ([auto-refresh.md](auto-refresh.md)).

### "*App* on *device* stops opening in *N* days." or "... has run out and won't open until it's refreshed."
- Cause: the app is due and its phone hasn't been reachable. The notification comes from 2 days before the app stops
  opening, at most every 12 hours; the tray menu shows "*app*: runs out in *N* days".
- What to do: as the notification says: unlock the phone on the same Wi-Fi as the computer, or plug it in. With
  refresh from anywhere on: join any Wi-Fi with Tailscale on, or plug it in. An Apple TV has to be plugged in to power
  (asleep is fine) and on the computer's Wi-Fi, or with refresh from anywhere on, have Tailscale on.

### "Couldn't refresh *app* on *device*: *reason*. Trying again in 30 minutes."
- Cause: the refresh failed for the reason given. Sidelight tries again after 30 minutes, then waits twice as long each
  time, up to 6 hours, notifying at most once every 12 hours for each app.
- What to do: deal with the reason if it is one of the messages in this document (an expired sign-in, for example);
  otherwise the retries usually get through.

### "the device has *version*, but the copy kept for refreshing is *version*. Install it again with Auto Refresh ticked"
- Cause: the app on the phone has been updated since Sidelight kept its copy for refreshing. Sidelight never installs
  its kept copy over a different version on the phone.
- What to do: install the new version with "Auto Refresh" ticked.

### "Launch on Startup" doesn't start Sidelight, or is refused
- Cause: macOS runs a downloaded app from a temporary place until it is moved, and an entry made from there starts
  nothing.
- What to do: on macOS, if Sidelight says "Move Sidelight into the Applications folder first, then tick Launch on
  Startup again.", do that. At each launch Sidelight points the entry at the running copy (in Applications on macOS,
  anywhere on Windows), and on Windows writes it in quotes, so a path with spaces is read as one
  ([auto-refresh.md](auto-refresh.md)).
- On Linux the entry is `Sidelight.desktop` in `$XDG_CONFIG_HOME/autostart` (`~/.config/autostart` when that isn't
  set to a full path). A Sidelight started from a terminal that sets its own `XDG_CONFIG_HOME` writes it where the desktop doesn't
  look: open Sidelight from the app menu and tick Launch on Startup again.

## Refresh from anywhere
Refresh from anywhere renews apps on a phone away from home through Tailscale ([refresh-from-anywhere.md](refresh-from-anywhere.md)).
The phone needs the Tailscale app, switched on, and any Wi-Fi network: iOS opens the ports Sidelight uses only on
Wi-Fi, never on mobile data alone. Another phone's Personal Hotspot counts as Wi-Fi.

### "Not working" under Tailscale in Settings, with "Sidelight's Tailscale helper isn't running"
- Cause: Sidelight can't find or start its Tailscale helper, `sidelight-tailnet`, which has to be in the same folder as
  Sidelight's own program.
- What to do: on Windows, use the installer, or unpack the whole portable zip and keep `sidelight-tailnet.exe` beside
  `Sidelight.exe`. On Linux, use the AppImage, or keep `sidelight-tailnet` in the folder of a copy you built. A
  helper that dies or stops answering is restarted automatically, at most every 20 seconds, so a brief "Not working"
  soon clears.

### "Can't reach it right now"
- Cause: the phone isn't on Wi-Fi (mobile data alone), Tailscale is off on it, it is switched off, or another VPN is
  on in its place. A locked phone on a Personal Hotspot also drops off the hotspot within about a minute.
- What to do: join any Wi-Fi and switch Tailscale on, then press "Check now" in Settings. Otherwise Sidelight keeps
  trying, and warns 2 days before the app stops opening.
- Right after Sidelight opens, it waits up to 15 seconds for Tailscale to connect before it calls a phone unreachable.

### "Not found on your Tailscale"
- Cause: the phone isn't on the same Tailscale account as the computer, or is there under a name Sidelight didn't
  match.
- What to do: sign in to the Tailscale app on the phone with the same account as the computer. If it is there under
  another name, type its Tailscale name into the box under it and press "Save", or pick it from "Is it one of these?".
- For an Apple TV there is no box: Sidelight tries every Apple TV on the account, so this means none is there. Install
  Tailscale on the TV and sign in with the computer's account.

### "Plug it in once to set it up"
- Cause: the phone has no remote pairing yet, or refused the one Sidelight had (after its trust settings were reset,
  for example). The notification says "Plug *phone* into this computer once, so Sidelight can refresh it from anywhere
  again."
- What to do: plug the phone into the computer once, unlocked, and tap Trust.

### "Pair it again from the device menu" (Apple TV)
- Cause: the TV refused the pairing Sidelight has, because the computer was removed on the TV under Remote App and
  Devices, for example, or the TV was forgotten in Sidelight. Sidelight leaves the TV alone until it's paired again.
- A TV that refuses before it has ever been reached through Tailscale says "Can't reach it right now" instead, as it
  could be another of your Apple TVs.
- What to do: open the device menu, choose **Add an Apple TV…** and type the code the TV shows ([apple-tv.md](apple-tv.md)).

### "Unlock it and tap Trust"
- Cause: Sidelight is pairing the phone for refresh from anywhere and the phone is waiting for Trust. The notification
  says "Unlock *phone* and tap Trust to finish setting up refresh from anywhere."
- What to do: unlock the phone, tap Trust and enter the passcode. If no box appears, unplug the phone and plug it in
  again. The line clears once pairing finishes, whether or not it succeeded.

### "*App* needs a full install: plug *phone* in or bring it home." or "... put this computer on the same Wi-Fi as *Apple TV*."
- Cause: a refresh that has to send more than 100 MB of changed files through a Tailscale relay (1 GB over a direct
  connection) is too slow that way. The app waits until the phone is on the cable or the same Wi-Fi, without trying
  again every 3 minutes.
- What to do: as the notification says.

### "Sign in to Tailscale again: this computer's sign-in runs out on *day*" or "Open the Tailscale app on *phone* to keep it signed in (it runs out on *day*)"
- Cause: Tailscale's sign-ins run out after a while, the computer's and the phone's separately.
- What to do: press "Sign in again" in Settings for the computer; open the Tailscale app on the phone for the phone.

### After "Sign out", the computer is still listed on the Tailscale account
- Cause: Tailscale gives a program no way to remove its own entry. The old entry shows as offline, and the next
  sign-in adds a new one with "-1" after its name. Nothing uses the old one.
- What to do: remove old entries on the Machines page of the Tailscale account, if you like.

### Reminders (macOS)
- "Reminders on this Mac aren't in iCloud, so they won't reach your phone": turn on Reminders in the Mac's iCloud
  settings, so the reminders reach the phone.
- "Sidelight can't reach Reminders any more, so the reminders on your phone won't move. Allow it again in System
  Settings, Privacy & Security, Reminders.": as it says.
- A copy built with an ad hoc signature is a new app to macOS after every build, so macOS asks for Reminders access
  again each time ([BUILDING.md](../BUILDING.md)).

## Install from your phone

Every message the page shows, and what to do about it, is in
[What the page says](install-from-your-phone.md#what-the-page-says).

### Safari can't open the page
- Cause: Tailscale is off on the phone, the computer is asleep or off, Sidelight isn't running, or Install from
  your phone was switched off.
- What to do: switch Tailscale on, on the phone, and check the computer. If the computer signed out of Tailscale and
  back in, its address changed: scan the new QR code in Settings and add the page to the Home Screen again.

## Disk space

### "There isn't enough free space on this computer for that app. It needs about ... free."
- Cause: Sidelight unpacks an app in the computer's temp folder to sign it, so it needs the app's unpacked size free
  there. Saving it as an .ipa needs room for the new file too. On Windows and Linux so do the copy Sidelight makes of a
  file it opens and the one kept for Auto Refresh. This is checked before anything is copied.
- What to do: free that much space on the computer and try again. Sidelight removes what it unpacked when it's done.
- If a notice says it after "Sidelight couldn't save its settings", the app is installed, but the copy for Auto Refresh
  didn't fit: free the space and install it again.
- On Linux, where the temp folder is kept in memory, the app is unpacked in `/var/tmp` instead, so that is where the
  space is needed.

### "There isn't enough free space where you chose to save it. It needs about ... free."
- Cause: the drive you picked for the `.ipa` has less room than the file needs. Nothing is left there, and a file you
  were replacing is kept as it was.
- What to do: free that much space on that drive, or save it somewhere else.

### "There isn't room for the new file beside the old one it replaces. ..."
- Cause: you're saving over an older file, on a drive with room for only one of them. Sidelight keeps the old file until
  the whole of the new one is there, so a save that goes wrong never costs you both.
- What to do: delete the old file, then save again.

### "The drive you chose can't hold a file over 4 GB, as it's formatted as FAT32."
- Cause: FAT32, common on USB sticks and memory cards, has a 4 GB limit for one file, however much space is free.
- What to do: save it on another drive, or format that one as exFAT (which erases it, so copy off what's on it first).

### Gigabytes of folders named `plume_*` in the temp folder
- Seen as: folders such as `plume_stage_<ID>` in `%TEMP%` on Windows or `$TMPDIR` on macOS, 12 GB or more each after
  installing a large app.
- Cause: folders left behind by Impactor, or by a crash.
- What to do: nothing. Sidelight removes them at start-up and every hour after (one with no lock file, such as
  Impactor's, once it is a day old), and removes its own as each job ends ([work-folders.md](work-folders.md)).

## Known gaps

### Not fixed yet
- Old profiles are never removed from the phone: each renewal adds one and removes none. A phone refreshed weekly
  accumulates about 50 a year for each app. No failure from it has been seen.
- A remote pairing the phone refuses once is moved to the Bin (the Recycle Bin on Windows), so even a temporary
  refusal costs one plug-in on the cable.
- A phone unplugged in the instant Sidelight connects to Apple's device service can stay listed until the service
  restarts.

### Not yet proven
- Auto Refresh and refresh from anywhere have been tested with a paid developer team's profiles only, not with a free
  Apple ID's 7-day profiles.
- The "install Status is not an unsigned integer" refusal reported on iOS 27.2 hasn't been reproduced, so its
  handling is tested only with a simulated refusal.
- The "Installed with another Apple ID" question hasn't been tried on a device, which needs a second team; it uses the
  same lookup as the same-team case, which has been tested.
- Refresh from anywhere with another VPN on the phone.
- Set up beside Apple's "Apple Devices" app from the Microsoft Store, and Windows' prompt arriving while Sidelight isn't
  the active window. Set up has been tested on Windows 11 (x64) only.
