# Changelog

Newest first. Most entries link to the document that explains how the change works.

## [Unreleased]

### Added
- **Copy an Apple sign-in to your server.** Settings → Home server → Copy Apple sign-in gives the server the sign-in this
  computer already has, without the password. The server checks it with Apple before it keeps it. The two then share one
  sign-in, so if Apple ends it, both stop. ([server-worker.md](docs/server-worker.md#copy-the-sign-in-from-the-desktop-app))
- **The server can keep its library in S3 storage,** such as Garage or AWS, and several servers can share one bucket.
  ([server-store.md](docs/server-store.md))
- **A Helm chart runs the server on Kubernetes.** With S3 it needs only a small claim for its own state.
  ([the chart's README](charts/sidelight/README.md))
- **Your own certificate can come from a Kubernetes Secret,** including one from the External Secrets Operator. The key
  stays in memory and a renewed certificate needs no restart. ([the chart's README](charts/sidelight/README.md#your-own-certificates))
- **The server imports several files at once** from a GitHub release or a source. If one is refused, the rest still go on.

## [1.6.0] - 2026-12-31

### Added
- **Add an iPhone or iPad with no cable,** on iOS 27 or later. Pick "Add an iPhone or iPad…" from the device menu and
  type the code it shows into your device, on the same network as your computer. If the device is asleep when you
  install or refresh, Sidelight waits for it and says so. ([without-the-cable.md](docs/without-the-cable.md))

### Fixed
- **Refresh from anywhere finds a phone that has moved to another port.** Sidelight tried only the usual ones and gave up.
- **Install Pairing shows it's sending.** The button greys out until the file has gone, so it can't be sent twice.
- **Apps from Apple TV sources can be chosen again.** Most sources don't mark which device an app is for, and Sidelight
  went by the file's name alone, so many Apple TV apps were greyed out as "Only for iPhone and iPad". It now looks at the
  app's name and ID, the file's address and the source's name too. An app that mentions Apple TV nowhere is still greyed
  out: download its file and drop it on the window. ([#106](https://github.com/second-light/sidelight/issues/106),
  [app-updates.md](docs/app-updates.md#which-device-an-app-is-for))
- **An app for the wrong kind of device is refused straight away.** Sidelight looks inside the file before installing and
  says who it's for. Before, it was signed first, using up an App ID, and only the device turned it down.
- **The server lists Apple TV apps from a source too,** marked tvOS. It used to leave them out.
- **The server can follow an app's iPhone and Apple TV versions at the same time,** even when they share a bundle ID.
  ([#113](https://github.com/second-light/sidelight/issues/113))
- **The server no longer mixes up an app's iPhone and Apple TV files.** When a source didn't mark them, one of the two
  could go missing from the list. Now both are listed if their names tell them apart, and a download made for the other
  kind of device is refused.
  ([#114](https://github.com/second-light/sidelight/issues/114))
- **An iPhone gets the iPhone file of an app with TV in its name.** Sidelight could pick the Apple TV one when it was
  newer and the source didn't mark it. ([#115](https://github.com/second-light/sidelight/issues/115))
- **Names like "Pluto.TV" aren't taken for Apple TV apps any more,** and a version a source marks for the Mac or
  Vision Pro is left out. ([#116](https://github.com/second-light/sidelight/issues/116))
- **Apple failing during sign-in says so.** When Apple answered a computer's first set-up with a busy page or other
  words, the sign-in showed "Plist serialization error". It now says Apple's sign-in service failed and to try again in
  a few minutes.
- **Every other sign-in failure is in plain words too.** A code Apple gives without an explanation, such as -36607,
  showed as "Authentication SRP error -36607". It now says Apple can't sign you in right now and to try again later. A
  wrong password, an Apple ID that needs something done first, and an Anisette server that isn't working properly have
  sentences of their own as well. ([troubleshooting.md](docs/troubleshooting.md))
- **A new computer's set-up holds when Apple is busy.** If Apple's service failed for a moment during the set-up,
  Sidelight could finish it in a way Apple then refused (-29004). It now asks again the same way.
- **An Anisette server that doesn't answer is passed over sooner**, after 20 seconds instead of a minute.
- **One sign-in window at a time.** Every "add account" or "sign in again" opened another, so two sign-ins could run at
  once, each asking for its own code.
- **A new computer's set-up can get past a dropped connection.** People using other sideloading apps have reported Apple
  cutting that request off. Sidelight now asks again, then tries with a shorter description of itself.
- **A damaged app file says so.** A download or copy that had gone wrong showed wording like "I/O error: corrupt deflate
  stream". Sidelight now says the app file is damaged and to download it again.
- **Apps with a test bundle or plug-in inside are signed all the way through.** A program inside a `.xctest`, `.bundle`,
  `.plugin` or `.xpc` folder kept its old signature, so the device could refuse the app.
- **Windows: a device service that has stopped is said.** With Apple's device service installed but not running, no
  device was listed and nothing said why. The main page now asks for a restart of the PC, or
  offers Set up again if the service was removed. ([windows-device-service.md](docs/windows-device-service.md))
- `sidelight-cli` says what to do when the computer's device service doesn't answer, instead of waiting for ever. A
  paired Apple TV, and on Windows and Linux a device on Wi-Fi, can still be chosen.
- An app with a damaged program inside, or a static library where a framework's program should be, no longer closes
  Sidelight while it's signed.

## [1.5.0] - 2026-12-27

### Added
- **Remind Me to Update My Devices.** Off by default, in Settings. When a device connects, Sidelight checks whether Apple
  has a newer iOS, iPadOS or tvOS for it, and says so the next time you open the window, once for each new version.
  ([apple-changes.md](docs/apple-changes.md#what-sidelight-contacts))
- **Uninstall in Apps and Profiles.** Every sideloaded app now has a "…" menu with Uninstall, which removes the app and
  its data from the device once you say yes. ([apps-and-profiles.md](docs/apps-and-profiles.md#uninstalling-an-app))
- **Install LiveContainer.** LiveContainer runs other apps inside itself, past a free Apple ID's limit of 3. The Install
  SideStore button is now Install SideStore or LiveContainer: pick one, and Sidelight gets it from GitHub, checks it,
  installs it and gives it its pairing file, then shows the steps left on the phone. LiveContainer comes with SideStore
  inside, and App Updates keeps it on the newest build. ([sidestore.md](docs/sidestore.md))
- **An optional server that installs and refreshes apps with your computers off** (experimental). It runs in Docker,
  looks after all your Apple devices, and is controlled from a web page. ([server-worker.md](docs/server-worker.md))
  Built by [NickMagic25](https://github.com/NickMagic25), huge thanks!

### Changed
- **Apps and Profiles is easier to get to.** It's now a box of its own near the top of Settings, under your Apple ID,
  rather than a row at the bottom under This device. ([apps-and-profiles.md](docs/apps-and-profiles.md#opening-it))
- **A tidier More options.** "Support older versions" is now "Install on older iOS (may not open)", "Only Register Main
  Bundle" is now "Use one App ID (add-ons may not work)", and "Replace Substrate with ElleKit" sits with the tweaks.
- **Auto Refresh says what to do about an app it can't sign.** When the Apple ID that installed it is signed out, or no
  longer has the team that signed it, the message now says how to put it right.
- **Switches slide.** Press one and its knob moves over smoothly instead of jumping across.
- **Less to set up in SideStore.** A new SideStore, on its own or inside LiveContainer, is ready to use WireGuard and to
  sign in when it first opens, and the finished page has a second QR code that gives WireGuard its settings.
  ([sidestore.md](docs/sidestore.md#what-sidelight-sets-up-for-you))
- **A first sign-in keeps trying if Apple turns new computers away again** (-29004, "possible environment mismatch"). It
  tries up to 90 newly set-up computers rather than ten, several at once, says so while it does, and doesn't send your
  Apple ID again until one is accepted. ([apple-changes.md](docs/apple-changes.md#a-refused-machine-identity--29004))
- **A failed sign-in says when it's Sidelight that needs updating.** If Apple stops taking sign-ins from your version, the
  sign-in window tells you there's nothing wrong with your email or password, and gives you an Update button if a newer
  one is out. If they really are wrong, it says so in plain words. ([troubleshooting.md](docs/troubleshooting.md))

### Removed
- **Force Liquid Glass, Force iPad Fullscreen and Force Pro Motion**, which did little or nothing for most apps. An app
  installed with one of them keeps it through Auto Refresh, and loses it when it's next updated or installed again.

### Fixed
- **Installs and Auto Refresh carry on when an Anisette server is down.** Until now only signing in could move to another
  server; everything after it stayed with one and failed. Four of the five built-in servers can stand in for each other
  without a new sign-in, and new sign-ins now go through them. The first one can't, so an Apple ID signed in through it
  is asked once to sign in again. ([apple-changes.md](docs/apple-changes.md#when-a-server-is-down))
- **Each Apple ID keeps its own server.** Signing in with a second one no longer changes the first one's.
- **A right Apple ID isn't called wrong when it's the computer Apple refuses.** Apple can answer "entered incorrectly"
  to everyone from a Mac version it no longer takes. Sidelight now checks which it is, and says so.
  ([apple-changes.md](docs/apple-changes.md#moving-on))
- **An Apple ID pasted with a hidden character isn't called wrong any more.** Copied text can carry marks that don't show,
  and Apple answered "entered incorrectly" (-20970) though the address looked right. Sidelight takes them out, and
  `sidelight-cli` no longer cuts a space off the end of a password.
- **On a Mac, Sidelight opens again after updating itself** when Launch on Startup had started it. The update to this
  version can still leave it closed, once: open it yourself.
- **On Linux, Sidelight opens again after updating itself on older systems too**, such as Ubuntu 22.04, when Launch on
  Startup had started it. There too, the update to this version can still leave it closed, once. A browser it opened
  there no longer closes with it.
- **On KDE, the tray icon comes as soon as the desktop is ready after you log in**, not half a minute later.
- **If Sidelight can't reach GitHub when it starts, it looks for its own update again within the hour**, not a day later.
  Left open on a Mac or Linux laptop, it now looks once a day even if the laptop is asleep for most of it.
- **On Linux, quitting Sidelight no longer leaves a dead folder in /tmp** ("Transport endpoint is not connected"),
  which happened mostly on older systems such as Ubuntu 22.04. Ones left by earlier versions are cleared.
- **Logging out in the middle of saving an app no longer leaves a hidden, half-saved file** beside the place it was
  going, on Linux or Windows. After a crash, a power cut or a drive pulled out too soon, Sidelight removes it the next
  time it starts with that drive in. On Linux it also no longer crashes as you log out mid-save.
- **A box over the main page has it to itself.** Buttons still showed behind some boxes, and pasting a GitHub link opened
  a second box over the first.
- **`sidelight-cli` clears what a run you stopped left in the temp folder**, as the app does when it starts.
- **Unplugging an iPhone while it asked "Trust This Computer?" no longer closes Sidelight.** It happened while Refresh
  from anywhere was being set up, or a pairing file made for SideStore.
- **Apps installed with a second Apple ID, or a second team, stay refreshed.** Auto Refresh used one Apple ID for
  everything on a device, so the others' apps couldn't be renewed and stopped opening after a week. Each app is now
  renewed by the Apple ID that installed it. ([auto-refresh.md](docs/auto-refresh.md))
- **Apps Impactor kept refreshed carry on in Sidelight.** They were still being looked for in Impactor's old folder.
- **A new certificate no longer leaves your other apps behind.** When an install or Export P12 had to make one, apps
  signed with the old one were "refreshed" but wouldn't open. They're now signed again as soon as the device is in
  reach.
- **Auto Refresh tries again when it says it will.** On a Mac or Linux laptop, "Trying again in 6 hours" didn't count
  the hours it was asleep, which could be days.
- **A device that goes silent no longer holds everything up.** An Apple TV that stopped answering ended Auto Refresh for
  every device, and an install could sit there for good. Both are now given up, and tried again or explained.
- **Refresh from anywhere says when a phone's iOS is too old for it.** It needs iOS 17.4 or later. An older iPhone or
  iPad was asked to be plugged in once for ever, and told to tap a Trust that never came. Settings and the page for
  installing from your phone now say so, and notices no longer tell its owner to switch Tailscale on.
- **A phone you've erased is paired again** the next time it's plugged in, so Refresh from anywhere and SideStore work
  with it.
- **Signing that was cut short**, by quitting or a full disk, no longer leaves a kept app that can't be refreshed.
- **An install you had to sign in for goes to the device it was meant for.** Picking another device, or going back,
  while Sidelight waited for the sign-in no longer sends the app to the wrong one, or starts it after you left.
- **Settings opened during an install no longer loses the install's page.** Back returns to it, with how it is going or
  what went wrong.
- **More tweaks go in.** A `.deb` packed the newer way (zstd) used to go in as nothing at all, while the install said it
  worked. One that can't be unpacked now says so, and links inside one no longer put an empty library in the app.
- **Apps with links inside them** (some frameworks have them) reach the device whole from a Mac or Linux, as they
  already did from Windows.
- **Apps installed on a Mac open whatever made their app file.** One saved by Sidelight, or made on Windows, could go in
  and then not start.
- **A new name shows in every language.** Apps with a translated name kept their old one on the Home Screen.
- **A JPEG named .png can be an app's icon.**
- **On a Mac, "Add bundle" can pick a .bundle or .appex**, which were greyed out.
- **App files whose names inside begin with `./` open.** They were refused with "Info.plist not found".
- **A space after a pasted bundle ID, name or version** no longer stops the install.
- **A damaged signing key no longer stops every install** ("PKCS8 RSA error"). It's kept aside and a new one made.
  Adding your own certificate again now mends a damaged one too.
- **Fewer surprise sign-ins.** A saved identity that couldn't be read for a moment was replaced by a new one, which
  ended your sign-ins, and typing your email in other capitals added a second account.
- **Certificates aren't wasted.** The key is saved the moment Apple makes one, so losing the connection just then no
  longer uses it up, and a "yes" given late to the question about replacing one now counts.
- **Install from your phone installs the app its page shows**, not one another device sent since.
- **App updates and Install from a link:**
  - One update that couldn't go on no longer keeps the rest from a device away from home.
  - Apps installed with a framework, bundle or extension added are followed too.
  - A box you closed no longer changes the next one you open, and one file downloaded twice at once comes whole.
  - Sources with a slightly wrong size, kept on github.com itself, or saved by some Windows editors now work, as do
    GitHub pages with a lot of files.
  - A beta is replaced by the final version of the same number.
- **Uninstalling on Windows closes Sidelight first**, instead of leaving it running in the tray.
- **Launch on Startup works from a folder with an "&" in its name** on a Mac, and opening Sidelight while it's still
  starting shows its window.
- **On a Linux with no file picker of its own, Add Certificate's Choose opens one.**
- **A renamed device shows its new name** in the menu and Auto Refresh's notices, an app you took off Auto Refresh no
  longer gets a "Couldn't refresh", and "Add an Apple TV" says so when the computer can't search the network.
- **Add an Apple TV lists each TV once.** A computer with two connections to the same network (a cable and Wi-Fi) could
  list one TV twice, in two rows that looked the same. Sidelight now keeps one, and tries each of the TV's addresses
  until one answers. ([#96](https://github.com/second-light/Sidelight/issues/96))
- **Stop Auto Refresh holds while a refresh is waiting.** An app taken off Auto Refresh just before its turn is no
  longer refreshed once more.
- **A double press no longer answers a question box.** Its Continue button can open right under the pointer; a yes now
  counts only once the box has been up for a moment. Cancel works at once.
- **A locked device now says to unlock it**, in every language, where Sidelight showed "Idevice error: device is locked".
- **An app that arrived is no longer reported as failed when the cable drops at the end.** The phone finishes installing
  by itself, so Sidelight now waits for it to come back and asks before saying anything failed. The app goes on Auto
  Refresh as usual. ([fast-update.md](docs/fast-update.md#a-connection-lost-as-the-app-installs))
- **Mac: a phone or iPad on the same Wi-Fi no longer goes missing after the cable.** Plugging it in and out could make
  Apple's device service drop its Wi-Fi entry and not take it back for an hour or more. Sidelight now notices and has it
  listed again within seconds. macOS asks once whether Sidelight may find devices on your local network.
  ([without-the-cable.md](docs/without-the-cable.md#a-phone-apples-service-lets-go-of-on-the-mac))
- **Apps with read-only files can be signed.** An app file, tweak or app folder whose Info.plist or other files are marked
  read-only stopped with "Permission denied", and a read-only tweak could go in without its load path rewritten.
  ([work-folders.md](docs/work-folders.md#files-made-ours))
- **An app file Locked in the Finder no longer leaves a copy of itself behind** in the Mac's temporary folder. Copies left
  by earlier versions are removed too.
- **Mac: an app followed for updates can be installed again when its tweak, icon or entitlements file was read-only or
  Locked.** The copy kept from the first install couldn't be replaced, and could be lost.
- **Linux: the temporary copy of an app can be read by you alone,** not by the computer's other users.
- **Windows: the pairing Sidelight makes with a phone is now made as Apple's own are**, with certificates good for ten
  years rather than thousands. ([trust.md](docs/trust.md))
- **sidelight-cli's `--udid` takes a phone's UDID** on every system, as its help says.
- **SideStore couldn't reach the phone on iOS 26.4 and later**, because the pairing file it was given is one it can't use
  there any more. SideStore, LiveContainer, StikDebug, ByeTunes and AutoCapture now get the newer kind where they need it.
  Already have SideStore? Press Just send a new pairing file.
  ([without-the-cable.md](docs/without-the-cable.md#the-pairing-file-switch))
- **A cancelled SideStore download that had stalled** no longer ends the next one with its own late error.
- **An app updated from anywhere** no longer says each time that its pairing file didn't go in. It keeps the one it has.
- **SideStore saved to a file after its install had failed** no longer shows the steps left on the phone, as if it were
  installed there.
- **QR codes on ordinary screens**, above all in a small window, were drawn with some squares wider than others, which
  can stop a camera reading them. Every square is now the same size, on every screen and in every window.

## [1.4.3] - 2026-12-27

### Fixed
- **Signing in works again.** Since the evening of 26 December Apple calls every Apple ID and password wrong ("Your
  account information was entered incorrectly") when a sign-in doesn't name an app. Sidelight now names one.
  ([apple-changes.md](docs/apple-changes.md#a-request-that-names-no-app--20970-for-everyone))
- **A first sign-in gets past -29004** ("possible environment mismatch") at the first try. Apple had come to refuse nearly
  every newly set-up computer. ([apple-changes.md](docs/apple-changes.md#a-refused-machine-identity--29004))

## [1.4.2] - 2026-12-23

### Added
- **Follow on X.** A link under the drop area, beside Star on GitHub and Support Sidelight.

### Fixed
- **Signing in no longer stops at Apple's -29004** ("possible environment mismatch"). Since 22 December Apple refuses
  about half of all newly set-up computers, always the same ones; Sidelight now sets the computer up again, up to ten
  times, until Apple accepts it. ([apple-changes.md](docs/apple-changes.md#a-refused-machine-identity--29004))

## [1.4.1] - 2026-12-23

### Fixed
- **Sign-in gets another try when Apple answers -29004** ("possible environment mismatch"): Sidelight tries once more
  through another anisette server. ([apple-changes.md](docs/apple-changes.md))

## [1.4.0] - 2026-12-22

### Added
- **Refresh from anywhere reaches Apple TVs.** With the free Tailscale app on the TV, signed in to the same account,
  Auto Refresh and App Updates carry on when the computer and the TV aren't on the same Wi-Fi, the TV asleep or not.
  The pairing you made with the TV's code is all it needs. ([apple-tv.md](docs/apple-tv.md#away-from-the-tv))
- **App updates in the window.** Settings' Apps and Profiles shows how each app's updates from GitHub or a source stand,
  with a Check Now button. ([app-updates.md](docs/app-updates.md))
- **A log you can send.** Sidelight keeps `sidelight.log` in its data folder, with device names, emails and device numbers
  hidden. ([troubleshooting.md](docs/troubleshooting.md))
- **Licence notices in every download.** The licences of everything built into Sidelight now come with each download,
  and `sidelight-cli licences` prints them.

### Changed
- **A touch of the icon's gold.** Switches, tick boxes and round selectors are gold when on or chosen, in the app and on
  the Install from your phone page. Buttons stay blue.
- **The Settings button is bigger**, filling the main page's top right corner.
- **Everything is bigger, and grows with the window.** The window opens bigger, with text, buttons and rows 15% larger,
  and they keep growing as you make it larger or full screen, smoothly as you drag. On a small screen it shrinks to fit.
- **The main page is easier to see**: a bigger circle, words and buttons in the drop area, sitting a little lower.
- **The window can be made smaller** than it opens, down to about two thirds, with text and pictures shrinking more
  gently so they stay easy to read. Sidelight remembers the size you leave it at.

### Fixed
- **With your own certificate and a profile for one app, each app no longer replaces the last.** Every app keeps its own
  ID, so any number sit side by side, and its add-ons stay in. More options shows the ID an app will get, and can give it
  the profile's own ID, which notifications need, or any ID you type.
  ([own-certificate.md](docs/own-certificate.md#installing-with-it))
- **A profile for a group of apps no longer gives two apps the same ID.**
- **An app update never goes over a different app.** When two apps had been given the same ID, only the one still on the
  device is kept up to date.
- **Sidelight asks before an app takes another's place**, when you type an ID another app on the device has.
- **On This Mac, an app never replaces another whose folder has the same name.** Many apps come as `Runner.app`.
- **An app installed again from the phone page keeps the ID you gave it**, instead of becoming a second copy.
- **App Clips are listed with an app's add-ons**, so you can leave them out.
- **An install stops if the device can't say what's on it**, instead of going on as if nothing were there.
- **An app installed with your own certificate still reads what it kept in the keychain** after an update.
- **An app already on the device, signed a different way, is said in plain words**, before anything is sent when you use
  your own certificate.
- **Signing in no longer ends with no account and no reason.** If Apple's servers stumble just after accepting your
  password or code, Sidelight tries again instead of losing the sign-in. If it still can't add the account, the
  sign-in window says why, and `results.log` has a line for every step.
  ([sign-in.md](docs/sign-in.md#after-the-sign-in))
- **A brief 503 from Apple while it checks your password no longer ends the sign-in.** Sidelight waits a moment and
  tries again, then tries another Anisette server. If Apple's server still fails, the sign-in window says so in plain
  words. ([apple-changes.md](docs/apple-changes.md#moving-on))
- **A lost connection while signing in is said in plain words**, whether it is Apple or an Anisette server that can't be
  reached.
- **The code screen stays open when an Anisette server can't be reached**, so the code can be tried again.
- **Cancel while Sidelight checks your password stops any further tries.**
- **The sign-in window keeps Cancel and Next on the screen** however long its message is: it moves up, or on a small
  Linux screen scrolls above them.
- **Reset Anisette Data shows whether it worked.**
- **A save cut short no longer costs your accounts.** `accounts.json` is replaced whole instead of written over,
  except on Windows while another program has it open, where it is written over as before. Only your own user account
  on the computer can read it (on Windows, as with the rest of your settings folder).
- **Two changes saved at the same moment are both kept**, such as a new sign-in and a refresh finishing.
- **A sign-in that can't be saved leaves your other Apple IDs as they were.** They could be moved to another Anisette
  server, and Apple could then end their sign-ins.
- **A damaged settings file no longer stops every later change.** Sidelight keeps it as `accounts.unreadable.json` when
  it opens and starts a new one, so you can sign in again. `sidelight-cli account login` does the same, before it asks
  for your password. A second damaged file gets a name of its own, so the first is still there.
- **An install that finished is no longer called failed** when Sidelight then couldn't keep the app for Auto Refresh. A
  notice says what went wrong.
- **A save cut short no longer costs your paired Apple TVs, a certificate you added or the computer's identity at
  Apple**: these files are replaced whole too.
- **On a computer with a short name such as "Mac"**, the log now hides the name on your signing certificate too.
- **On Windows, a file box answers as soon as it closes.** Choosing or saving a file could sit for some seconds afterwards.
- **Sidelight says when something didn't work.** A file it can't open, a setting it couldn't save, a refresh that didn't
  reach the device and a failed P12 export used to pass without a word.
- **Saving an app to a file says so.** Its pages no longer speak of a device, and Cancel in the Save box goes back to the
  app instead of saying "Finished!".
- **Cancel is no longer called a failure.** Saying no when Sidelight asks something during an install goes back to the
  app, on the phone page too, instead of showing "Installation Failed".
- **App updates always say what's happening.** An app is only called up to date once Sidelight has looked. An update
  that was refused, failed or can't go on says why in the menu, and when it's tried again.
- **An older copy put on by hand is brought up to date again**, instead of being called up to date until the next
  release.
- **Updates no longer get stuck.** A refused file can be tried again with Check Now, a stalled install no longer holds up
  other apps, and a page that couldn't be reached is asked again after 10 minutes.
- **Apps on an Apple TV that Apple's device service lists are updated.** Sidelight took such a TV for an iPhone, so it
  refused each new version and called the app up to date. Apps already followed there put themselves right.
  ([apple-tv.md](docs/apple-tv.md#how-it-works))
- **Apple TV apps from sources that don't name the platform** are recognised by their file's name.
- **A version that needs a newer system is said at once**, on Apple TVs too, instead of being sent and refused; an
  install refused for that says so in plain words.
- **A version number typed at an install** no longer stops that app's updates.
- **A computer without room for an app says so first**, with how much space the app needs, instead of stopping part way
  with a system error. On a Mac, space macOS can clear by itself now counts as free.
  ([troubleshooting.md](docs/troubleshooting.md#there-isnt-enough-free-space-on-this-computer-for-that-app-it-needs-about--free))
- **Saving an app with a file over 4 GB in it works.** It used to stop with "Large file option has not been set".
- **The window no longer freezes while a big app is copied from another drive.** The drop area shows how much of it is
  copied, with a Cancel button.
- **A file too big for the disk is refused before any of it is copied or downloaded.** On Windows and Linux, opening
  one could fill the disk first and say so afterwards. The same goes for saving, tweaks and Sidelight's own updates.
  ([work-folders.md](docs/work-folders.md#room-on-the-disk))
- **Saving to a full drive no longer leaves part of a file, or spoils the one you were replacing.** Sidelight says when
  there isn't enough room there, when deleting the old file first would make enough, or when the drive can't hold a file
  over 4 GB (FAT32). Nor does quitting while a file is being saved.
  ([troubleshooting.md](docs/troubleshooting.md#there-isnt-enough-free-space-where-you-chose-to-save-it-it-needs-about--free))
- **An update there's no room for is no longer tried every 10 minutes without a word.** Sidelight waits longer each time
  and shows a notice, as for any download that fails. The room is checked on the drive the file is opened on too.
- **A list scrolled to its end no longer loses the bottom border of its last box.**
- **A long message in the drop area no longer pushes the last button against its border.**
- **The bar keeps moving while a big app is saved to a file.** It stood at 99% for the whole copy.
- **An app's download that can't be saved no longer speaks of an update**, nor of GitHub when it came from a source.
- **A download over 20 GB is no longer turned away**, or its release said to have no app. Only the room on your computer
  limits a download.
- **Linux: big apps are no longer refused when temporary files are kept in memory.** Sidelight unpacks them in
  `/var/tmp`, on the disk. ([work-folders.md](docs/work-folders.md))
- **Apps that update by themselves switch on Launch on Startup**, as Auto Refresh does, once.
- **Titles, headings and buttons on Windows use Sidelight's own font.** They were drawn in one of Windows' fonts, so
  they didn't match the rest of the window, the Mac or Linux.
- **Linux: the sign-in window shows Cancel and Next** on Wayland desktops such as Ubuntu's and Kubuntu's, where it
  opened too short and hid them.
- **Windows and Linux: an ended sign-in shows in the open window at once**, not up to half a minute later.
- **The drop area no longer flickers while the window is resized.**
- **Icons no longer lose lines at some window sizes:** a "+" could show as "-", or not at all.
- **Add Bundle no longer breaks its words** in More options: the button goes below Add Tweak when there isn't room,
  and thin divider lines stay visible in a small window.
- **Mac and Linux: an open window uses almost no processor time while nothing happens.** It was drawn again about 30
  times a second.
- **Mac: the window stays closed when you close it.** Now and then it opened again by itself.
- **Mac: the drop area no longer lights up while you drag the window bigger.**

## [1.3.0] - 2026-12-20

### Added
- **Apps and Profiles.** Settings' This device opens a page showing a device's details, every app sideloaded on it
  with its icon and the days it has left, and its provisioning profiles. Auto Refresh apps come first, each with a
  "…" menu to Refresh it now or Stop Auto Refresh. Remove All takes off the profiles that have run out or been
  replaced, and every app keeps opening. ([apps-and-profiles.md](docs/apps-and-profiles.md))
- **Choose an app's add-ons.** Under More options, an app with widgets, share buttons or keyboards shows a list with
  a tick box for each and a Remove All button. An add-on left out takes no App ID, which matters on a free Apple
  ID's 10 a week, and the choice is remembered for the app, so Auto Refresh keeps them out. `sidelight-cli sign` has
  `--remove-addon` and `--remove-all-addons`. An app's Apple Watch app is listed too, so it can be left out with its
  widgets; `--remove-watch-app` does the same. ([add-ons.md](docs/add-ons.md))
- **Linux on 64-bit Arm.** An AppImage for arm64 (aarch64) computers, `Sidelight-linux-aarch64.appimage`, with
  `sidelight-cli-linux-aarch64` beside it. It is built the same way as the x86_64 one and updates itself too.

### Changed
- **The install bar keeps moving on big apps.** Unpacking, signing, reading the app before sending it and saving it
  to a file each move with the bytes done, so a large game no longer sits on one number for minutes. Signing's count
  comes from a small change to the bundled `apple-codesign` library, carried in `patches/`.
- **The menu bar's Forget App is now Stop Auto Refresh**, in every language, the same words the Apps and Profiles
  page uses.
- **Settings' "Refresh Installed Apps" button is now "Reload App List".** It only reloads the list of apps under
  Pairing files, so the old name made it sound like it refreshed your apps.
- **App Updates no longer wait for a charger.** An update goes on as soon as your iPhone or iPad is in reach, but
  never while you're using the app: Sidelight reads the device's activity log for a few seconds to tell. An app in use
  every time for a whole day is updated anyway. ([app-updates.md](docs/app-updates.md#keeping-it-up-to-date))
- **Check Now always checks.** It asks the GitHub page or source every time it's pressed (a page used to be read at
  most every 10 minutes), and a notice says what it found, or when GitHub can be asked again.

### Fixed
- **When Apple ends an Apple ID's saved sign-in, Sidelight now says so and offers Sign in again.** Apple ends saved
  sign-ins now and then (on 19 December it ended everyone's), and refreshes failed with "Your session has expired". Sidelight
  now marks that Apple ID, stops retrying it, and shows a box with Sign in again and the email filled in. Settings, the menu bar
  or tray, installs, App Updates, installs from your phone and the command line all follow the same rule.
  ([troubleshooting.md](docs/troubleshooting.md))
- **Installing over an app already on the device could put a second copy beside it, with empty saves.** A copy of
  an app copied back off a device already ends in the team's ID, and installing it again added the ID a second time,
  which made it a separate app. It's now added once. An app the same team put on the device under its own ID, as
  Xcode does, is updated where it is.
- **Some apps showed a plain tile instead of their icon.** Icons an app lists with their `.png` ending are now found,
  and the largest is shown.
- **Apps with an Apple Watch app that has widgets of its own now install.** Sidelight gave the app and the Watch app a new ID
  with your team's ID but never looked inside the Watch app, so its widgets kept the old ID and the phone refused the install
  (`AppexBundleIDNotPrefixed`). Every app and extension at any depth now gets the new ID in place of the old at its start,
  the ties between the Watch app and its phone app follow, and an extension whose ID doesn't start with its app's keeps its
  own. If the phone still refuses one, the failed screen names it and says to untick it in the Add-ons list. Found and first
  fixed by Nikan Zeyaei in pull request 67, whose approach this follows. ([troubleshooting.md](docs/troubleshooting.md))
- **Thin icons could lose their middle row on Windows and Linux at 100% scale.** The graphics card's picture shader
  rounded a half pixel to the even side, so a 13-point icon that started on a half pixel was drawn in 12 rows and a
  one-pixel line (a minus, a plus's crossbar) vanished. Pictures are now rounded as the shapes already were. The
  software renderer was not affected, and neither was the Mac on a Retina screen (the Mac's pictures there are
  unchanged); a Mac screen at 100% had the same fault and gets the same fix. The shader is `iced_wgpu` 0.14.0
  carried in `3rdparty/` with its one change in `patches/`.

## [1.2.1] - 2026-12-19

### Fixed
- **The Linux AppImage closed as soon as it opened on X11 desktops without `libxkbcommon-x11`** (a bare Ubuntu 22.04,
  minimal Xfce or MATE installs, and the minimal Debian 12, Fedora 44, Arch and Ubuntu 24.04 desktops tried). The
  AppImage now carries every library the window opens while running that a system may lack, found by name in the
  program as it's built, and the build stops if one is ever missing. Its keyboard library is a current release
  (libxkbcommon 1.13.3), so it reads newer systems' keyboard data too.
  ([troubleshooting.md](docs/troubleshooting.md))
- **The Linux AppImage carries the licence notice of every shared library it bundles.** Five (libcap, libdbus, liblzma,
  libpcre and libselinux) had none, and the build now stops if any library is left without one.

## [1.2.0] - 2026-12-19

### Added
- **Apps from AltStore, SideStore and Feather sources.** Paste a source's link into the same box as a GitHub page,
  pick an app from its list, and Sidelight installs it and keeps it up to date from that source. Apps that can't go
  on the chosen device are greyed out with the reason. Downloads are checked against the source's checksum; an app
  without one is installed only after a warning, and an update whose checksum has disappeared is held, never
  downloaded. Updates from GitHub is now called App Updates. ([app-updates.md](docs/app-updates.md))
- **Install SideStore.** Pick an iPhone or iPad and press Install SideStore under the drop area. Sidelight gets the
  newest stable SideStore from GitHub, checks it, installs it and gives it its pairing file in one go, then shows the
  steps left on the phone with a QR code for WireGuard. If SideStore is already there, the same button updates it, or
  just sends a new pairing file. App Updates keeps it up to date. ([sidestore.md](docs/sidestore.md))
- **Linux.** Sidelight comes to Linux, released as an x86_64 AppImage. Refresh from anywhere, Launch on
  Startup, Sidelight's own updates and dropping files on the window (on Wayland desktops as well as X11) work there
  too, and so does the same Wi-Fi: once a phone has trusted the computer on the cable, Sidelight finds it and
  refreshes it on the same network, as on the Mac and Windows (Linux's own device service lists no phones over
  Wi-Fi). ([without-the-cable.md](docs/without-the-cable.md))
  Thanks to [justacalico](https://github.com/justacalico) for the first Linux pull request, which got this started.

### Changed
- **Building on Linux no longer needs `libappindicator3-dev` or `libxdo-dev`.** Linux shows its own tray icon, so the
  tray library is built for the Mac and Windows only, and the AppImage carries no AppIndicator libraries. Nothing in
  Sidelight uses libxdo.
  ([BUILDING.md](BUILDING.md))
- **sidelight-cli's log keeps device details out.** By default it no longer includes the device library's debug
  lines, which print whole answers from a device, such as a phone's details or an Apple TV's pairing key.
  `RUST_LOG=idevice=debug` still shows them.
- **Installs over Wi-Fi start sooner.** Sidelight starts keeping the phone awake as soon as the install page or the
  Install from a link box opens, and signs in to Apple and signs the app while it waits. An install that took about
  16 seconds to start now takes about 6 once the page has been open a few seconds, and about 8 from the Install from a
  link box.
- **The pairing-file note on the finished page stands out.** When an app installs but its pairing file doesn't go
  onto the device, the finished page says so in orange, with a warning sign, instead of small grey text.

### Fixed
- **Installing over a running Sidelight on Windows works.** Running the installer while Sidelight is open (by hand,
  silently or through winget) used to finish without replacing it. Now the installer asks Sidelight to quit, lets it
  finish anything it's sending to a device first, replaces it, and opens it again in the tray if it was running.
  Copies before 1.2.0 can't be asked: the installer says to quit Sidelight from its icon in the taskbar's corner and
  choose Retry, and a silent or winget install stops with nothing changed (exit code 2, which winget shows as the app
  being in use).
- **Updating Sidelight on a Mac never leaves a hidden copy behind.** If an update couldn't swap the new version in, a
  hidden copy of it could sit next to Sidelight in Applications until the next start; it's now removed straight away.
  Quitting during an update waits for it to finish, and an update that asks for your password checks the new copy is
  complete and from the same developer, and no longer says it failed when it worked.
- **App Updates keeps finding an app's file when its name changes.** Apps that put a random code in their
  file name each release (like `<uuid>App.ipa`) stopped updating after the first install. A release with only one app
  file for your device is taken too, even if it's been renamed; it's still checked to be the same app.
  ([app-updates.md](docs/app-updates.md))
- **The finished page shows its notes.** When an install works but leaves something to do (the pairing file didn't
  go in, some add-ons were left out, or the developer needs trusting on the device), the finished page never said so:
  the install reported it was done before sending them. The notes now come first, for installs from your phone too,
  and App Updates shows them as notices after "Updated".
- **An install page can't get stuck.** An install that stopped without saying it had finished or failed left the
  page on "installing" with Back greyed out. It now shows as failed, with Back.
- **A public anisette server's odd bad answer no longer fails an install.** Signing in, installing and refreshing
  now ask again, up to three times within 10 seconds, when the server answers with an error page or drops the
  connection. A refusal, a rate limit or being offline still fails straight away.
- **Pairing files are never cut off or lost without a word.** Updating Sidelight now waits for a pairing file being
  sent to a device, as it already did for an install. And with Give apps the newer pairing file on, a pairing file
  that doesn't go in after an install now shows a notice saying what to do.

## [1.1.0] - 2026-12-17

Re-released on 18 December with two small fixes to the phone page: Choose App opens Files straight away, and the
page always gets Sidelight's icon on the Home Screen.

### Added
- **Updates from GitHub.** Paste an app's GitHub page and Sidelight installs its newest version, then keeps it up to
  date on your device by itself, with your data kept. On an iPhone or iPad an update goes in while it's plugged in;
  an App Updates menu shows each app and has Check Now. Every download is checked against GitHub's own checksum.
  ([app-updates.md](docs/app-updates.md))
- **Install from your phone.** Send an app from Safari on an iPhone or iPad, wherever you are, and Sidelight on the
  computer at home signs it and installs it. Switch it on in Settings under Refresh from anywhere and scan the QR
  code; the page goes on the Home Screen with Sidelight's icon. Only your own devices on your Tailscale account can
  open it. ([install-from-your-phone.md](docs/install-from-your-phone.md))
- **Install with your own certificate.** Got a `.p12` and its profiles, from a paid developer account or a seller?
  Add them in Settings and Sidelight installs with them on your Apple devices, Macs included, instead of an Apple ID:
  no signing in, and nothing to renew until the certificate or profile runs out. It picks the right profile for each
  device and tells you if one's missing. `sidelight-cli sign` takes them too.
  ([own-certificate.md](docs/own-certificate.md))
- **Show me how** in Settings, under Refresh from anywhere and under Install from your phone, opens the set-up
  steps in a few short lines, with a button to the full guide on GitHub.
- **See what's new before you update.** When a new version is out, the update box now lists what's in it in a few
  short points, in your language, with a link to the full release notes.
- **Hide the menu bar or tray icon.** Switch off Show in Menu Bar in Settings (Show in System Tray on Windows) and
  the icon goes away, while Sidelight keeps refreshing your apps in the background. Open Sidelight again to see the
  window. While the icon's hidden, a Quit Sidelight button sits next to the switch.
- **A bigger window.** Make Sidelight's window as big as you like, or full screen, and the old size is now the
  smallest. Settings stays in a column down the middle and every other page fills the window. Next time it opens
  where you left it, at the same size, or in the middle if that screen's been unplugged.

### Changed
- **Signing in gets to the code a little sooner.** Sidelight now fetches the anisette data while you type your
  email and password, not after you press Next, which saves about a second. ([sign-in.md](docs/sign-in.md))
- **Auto Refresh on the install page** now starts on for an update of an app already on that device's Auto Refresh
  list, and off for a new app. Switching it off for an app on the list takes the app off the list once it's
  installed, with a warning first if it's the device's last one.
- **Sidelight in Arabic reads from the right.** The whole window is now a mirror image of the English one: pages,
  menus, boxes and switches start on the right, the Back arrow points right, progress bars fill from the right and
  scroll bars sit on the left. Codes still read left to right.

### Fixed
- After pressing Next in the Apple ID sign-in, the password box went blank while Sidelight talked to Apple. The
  email and password now stay in their boxes, greyed out, until Apple answers.
- A refresh from the menu could work on a device at the same time as a background refresh, or as an install from
  the computer. Now each device does one job at a time.
- On Windows, a line chosen in the tray menu could do nothing: about 1 Quit in 25 left Sidelight running, and after
  some days of running no choice worked at all. The menu was made anew every 30 s: a choice made just before was
  looked up in the new menu, and each new line used up a number Windows passes on only up to 65,535. The menu is now
  made once and only its words change (on the Mac too). Phones in the menu are listed in name order.
- On Windows, a left click on the tray icon opened the menu instead of the window. Now a left click opens Sidelight,
  and the menu comes up on a right click. Opening Sidelight again, from the menu or by starting it a second time, also
  brings back a minimised window.
- The Auto Refresh menu in the menu bar and tray ended on a grey divider line with nothing after it. Dividers now
  sit only between devices.
- When an update to Sidelight didn't finish, its box came up a little smaller, so the window jumped. The box now
  keeps one size from the offer to the end, in every language.
- A cable pulled during an install showed "Install error: Idevice error: device socket io failed". A device that
  stops answering partway now gets plain words, in every language, on the install screen, the phone page and in
  refresh and update notices.
- In Arabic, a line that starts with an app, file or device name read from the left, so a date after the name came
  out in the wrong order. Such lines now read from the right, and dates read day, month, year.
- In text boxes, the cursor moved the wrong way across Arabic letters, and selecting them often showed no highlight.
  Both now follow the letters.

## [1.0.2]

### Fixed
- **Phones with Private Wi-Fi Address on show over Wi-Fi on Windows.** 1.0.1 matched each phone's answer on the
  network to its pairing by the Wi-Fi address the phone gave when it first trusted the computer. A phone with Private
  Wi-Fi Address set to Rotating answers with a made-up address instead, so 1.0.1 ignored it and the phone showed only
  on the cable. An answer with an address no pairing holds is now tried with the pairings not yet found, one at a
  time, and Sidelight checks each phone is the one its pairing is for, so a wrong pairing is never used. Several
  phones with private addresses on one computer are each found. ([without-the-cable.md](docs/without-the-cable.md))

## [1.0.1]

### Fixed
- **Phones show over Wi-Fi on Windows.** In 1.0.0 a phone never showed over Wi-Fi on Windows: Apple's device service
  there finds phones on Wi-Fi only through Bonjour, which Set up doesn't install, and which Windows' firewall often
  lets listen only on Public networks; even then, the service never took back a phone that had left the Wi-Fi once.
  Sidelight now finds phones on Wi-Fi itself on Windows, with no Bonjour and no firewall change, on Private and Public
  networks alike: a phone that trusts the computer shows within seconds of joining the same Wi-Fi, and goes from the
  list within seconds of leaving it (half a minute if it was asleep when it left). Installs, Auto Refresh, Install
  Pairing and setting up refresh from anywhere all work over Wi-Fi. ([without-the-cable.md](docs/without-the-cable.md))
- **A phone on Wi-Fi stays awake while Sidelight works on it, on Windows.** Locked and left alone, a phone on Wi-Fi
  dozes and closes every connection as it falls asleep, so an install or Auto Refresh over Wi-Fi could stop part way.
  Sidelight now keeps it awake as Apple's own sync does, for as long as it works on it, and waits up to 10 minutes for
  a dozing phone to wake; sidelight-cli waits likewise for a phone named by its UDID or number.
  ([without-the-cable.md](docs/without-the-cable.md))
- **A phone picked up as it dozes off leaves the list within seconds, on Windows.** One picked up just as it said it
  was going to sleep still counted as asleep, so with its Wi-Fi turned off it took half a minute to leave the list.
  ([without-the-cable.md](docs/without-the-cable.md))

## [1.0.0]

The first release of Sidelight. The lists below describe changes since Impactor 2.7.3, the version Sidelight was forked
from.

### Added
- **Updates send only what changed.** The first install of an app sends the whole app as usual and remembers it.
  After that, only the files that changed are sent, so a large app's transfer and install take seconds instead of
  minutes (unpacking and signing take as long as before). If the copy on the device doesn't match (installed another
  way, or from another computer), the whole app is sent instead, automatically. Nothing needs switching on. In
  sidelight-cli: `--update`. ([fast-update.md](docs/fast-update.md))
- **Refresh from anywhere.** Auto Refresh can now renew apps on a phone that is away from home, over the internet,
  through Apple's RemotePairing tunnel carried by Tailscale. The phone needs the free Tailscale app and any Wi-Fi
  connection. Set it up once in Settings: switch on, scan the QR code, tap Trust on the phone.
  ([refresh-from-anywhere.md](docs/refresh-from-anywhere.md))
- **Apple TV.** Sidelight pairs with an Apple TV over Wi-Fi, with the six-digit code the TV shows (the device
  menu's **Add an Apple TV…**), then installs tvOS apps there, and Auto Refresh keeps them renewed. No cable is
  needed, and the TV can be asleep. In sidelight-cli: `apple-tv pair`, `apple-tv list` and `apple-tv forget`.
  ([apple-tv.md](docs/apple-tv.md))
- **Sidelight updates itself.** At start and once a day it asks GitHub for a newer version. When there is one, a box
  offers it before anything else; Update downloads it, checks it (on a Mac the same developer and Gatekeeper, on
  Windows GitHub's checksum), puts it in place and opens Sidelight again. Later asks again the next day. A Check for
  Updates switch in Settings, on by default, turns it off. Only the downloads from GitHub look for updates.
- **A choice at Apple's certificate limit.** When an Apple ID already has as many certificates as Apple allows and
  every one was made by another tool or computer, the install pauses and lists them, each with the name of what made
  it and the day it was made. The one picked is revoked and the install carries on; Cancel revokes nothing. When one of
  Sidelight's own certificates can go, it asks and revokes that one instead. Auto Refresh and Export P12 show the same
  list; after Cancel, Auto Refresh waits 6 hours before asking again for that Apple ID. In sidelight-cli `sign`: the
  same list in a terminal, or `--revoke-certificate <serial number>`.
  ([troubleshooting.md](docs/troubleshooting.md#too-many-certificates-a-list-of-certificates-to-choose-from))
- **Windows without iTunes.** When Apple's device service is missing, the main page offers "Set up". Sidelight
  downloads Apple Mobile Device Support from Apple's own servers, checks Apple's signature and installs it after
  Windows asks for permission. ([windows-device-service.md](docs/windows-device-service.md))
- **Expiry warnings.** From two days before an app would stop opening, a notification says so, and the tray menu
  shows "<app>: runs out in N days". On macOS, with refresh from anywhere on and "Also remind me in the Reminders app"
  ticked, a reminder "Refresh <app> on <phone>" in Reminders reaches the phone through iCloud. Each renewal moves its
  due date later, so it only goes off (2 days before the app stops opening) if renewals stop.
  ([auto-refresh.md](docs/auto-refresh.md))
- **The computer stays awake** on mains power while refresh from anywhere is on and an app is due for renewal.
- **Sign-in routes.** Sidelight keeps a list of anisette servers and Mac identities. When Apple refuses one route, the
  sign-in moves on to the next and remembers the one that worked. ([apple-changes.md](docs/apple-changes.md))
- **sidelight-cli `check` commands** for spotting changes on Apple's side early. They try the first sign-in step
  through each route, list the routes in a data folder, and install a test profile on a device.
  ([apple-changes.md](docs/apple-changes.md))
- Everything Sidelight says is translated into all 15 of its languages: its screens and Settings, Auto Refresh's
  notifications and tray menu, the sign-in's messages, and its own error messages. Technical details after an error
  (from Apple, the device, or the code underneath) are left untranslated, so they can be looked up and reported. Log
  lines and sidelight-cli stay in English.
- **Line breaking for Chinese and Japanese.** Lines break between characters, as those languages are written, while
  names such as "Apple ID" stay together on one line.
- **A clear message when Apple blocks an Apple ID from signing.** When iOS refuses an install or a refresh with
  0xe8008024 ("The provisioning profile is banned") or 0xe8008018, Sidelight explains that Apple has stopped that Apple
  ID from signing apps, and that a different Apple ID can be used instead. Auto Refresh then stops asking Apple for
  that Apple ID's apps, and Settings and the tray menu say so; a successful install from the window starts it again.
  ([troubleshooting.md](docs/troubleshooting.md), [auto-refresh.md](docs/auto-refresh.md))
- **A note on Apple's limits** under the sign-in fields, and a section on them in
  [troubleshooting.md](docs/troubleshooting.md).

### Changed
- **A new look and its own icon.**
  - Sidelight is dark blue when the computer is in dark mode and light in light mode, set in the Inter typeface. It has
    its own icon, in the menu bar and the tray too.
  - The install screen shows the app's icon and name, Auto Refresh and the Apple ID that signs it, with every other
    option under More options.
  - Settings shows the version number. The chosen device and the pairing files for apps are under This device and
    Pairing files, and Reset Anisette Data is under Troubleshooting. Export P12 and Remove Account are in each
    account's own menu.
  - Launch on Startup switches on automatically the first time Auto Refresh is used, and Settings says so.
  - Star on GitHub and Support Sidelight (a Ko-fi page) are small links on the main page. Clicking the drop area opens
    the file picker.
- **Auto Refresh keeps going.** It carries on over Wi-Fi when the cable is pulled out, re-signs the app (sending only
  the changed files) when the device refuses a new profile, and never puts its saved copy over a different version
  installed since. It retries a failed refresh after 30 minutes, then less often, up to every 6 hours.
  ([auto-refresh.md](docs/auto-refresh.md))
- **Keychain kept when installing over another tool's copy.** With the same Apple ID, Sidelight signs the new copy with
  the old copy's keychain access group, so apps that keep a save key in the keychain find it again. If the copy on the
  device came from another Apple ID, Sidelight asks before installing. ([keychain.md](docs/keychain.md))
- **Launch on Startup follows the app** when it is moved (into Applications on macOS, or anywhere on Windows).
- **Asking for trust.** A phone plugged in that doesn't trust the computer yet is asked to (on Windows Sidelight raises
  the "Trust This Computer?" box; macOS and Linux raise it themselves), and the main page says what to do until it does.
  An install that fails because the phone doesn't trust the computer now says so clearly. ([trust.md](docs/trust.md))
- **Automatic anisette reset.** When Apple's answers show the computer's sign-in identity has gone bad (-22410 or
  -45061 at the password step, or a new code asked for after two accepted ones), the sign-in gives that route a new
  identity and carries on, once. Reset Anisette Data in Settings stays as a last resort. ([sign-in.md](docs/sign-in.md))
- **Ready without the cable.** Once a phone on the cable trusts the computer, Sidelight switches on the phone's own
  setting for being found over Wi-Fi (Finder's "Show this iPhone when on Wi-Fi"), and Settings' This device says
  whether the phone can be used without the cable. The switch "Give apps the newer pairing file" (Settings, Pairing
  files) is remembered between launches, and the pairing file sent after an install follows it too, with the older
  kind sent instead where the newer one can't be made. ([without-the-cable.md](docs/without-the-cable.md))
- **A locked Apple ID ends the sign-in at once** (Apple's -20209), at the password and at every code step, and the
  message explains how to unlock it at iforgot.apple.com. Before, the code step kept asking for codes.
  ([sign-in.md](docs/sign-in.md))
- **Moving from Impactor.** On its first launch Sidelight moves the old data folder (`PlumeImpactor`: sign-ins, apps
  kept for refreshing, paired phones, the Tailscale node) into its own (`Sidelight`), and takes over the old Launch on
  Startup entry (pointed at `sidelight` if it still names `plumeimpactor`) and, on macOS, the Reminders list, so nothing
  has to be set up again. Quit Impactor first: while it runs, Sidelight says so and closes. Sidelight has its own app ID
  (`io.github.second-light.Sidelight`) and programs (`sidelight` and `sidelight-cli`). Where the old controls are now: the
  Utilities page's device details and pairing files are in Settings, under This device and Pairing files; Trust Device
  happens automatically; Use Remote Pairing is "Give apps the newer pairing file"; the drop area takes the place of the
  Import button; Auto Refresh is no longer marked beta.

### Fixed
- **No Dock icon while Sidelight waits in the menu bar.** Started with `--tray` (Launch on Startup, or a restart
  after an update), Sidelight shows a Dock icon only while its window is open. (macOS)
- **When an Apple ID has no room for another certificate, only certificates Sidelight made are revoked:** those with
  its machine name ("AltStore", which AltServer also uses). The one expiring soonest is tried first, and each only
  once; the confirmation shows its expiry date. Certificates made by other tools (Xcode's, for example) are never
  revoked; when only theirs are left, Sidelight names those tools and leaves their certificates alone.
- **Sign-in loop.** The verification code never arrived, or the code box kept coming back, and accounts that only get
  codes by text message couldn't sign in. The anisette server reported an old macOS, which Apple now refuses; Sidelight
  presents a current Mac instead. ([sign-in.md](docs/sign-in.md))
- **Two-factor codes.** A wrong, mistyped or late code now asks again with Apple's reason instead of getting stuck.
  When Apple says it sent a text, or that too many have been sent, the code box opens instead of the sign-in failing.
  The sign-in no longer quits the app silently or gets stuck on "Logging in...". ([sign-in.md](docs/sign-in.md))
- **Gigabytes left in the temp folder.** Every install left a staged copy of the app behind (12 to 16 GB each for a
  large game). Each copy is now deleted as soon as its install ends, and copies left by a crash or by older versions
  are removed at start-up and every hour. ([work-folders.md](docs/work-folders.md))
- **Phones reconnect on Windows when Apple's device service restarts.** When the service stops, restarts or is
  replaced (opening iTunes can swap it for the Microsoft Store version), Sidelight reconnects to it and lists the
  phones again without a restart. ([windows-device-service.md](docs/windows-device-service.md))
- **"Successfully refreshed", yet the app wouldn't open,** after a new certificate had been made: only new
  profiles were sent to an app signed with the old certificate. The app is now re-signed.
  ([auto-refresh.md](docs/auto-refresh.md))
- **Two C runtimes on Windows.** One part of the anisette code linked against Windows' newer C runtime, so each
  program took some memory functions from it and the rest from the older runtime everything else is built for. Memory
  handed back to the wrong runtime corrupts the heap and can crash the program. Everything now uses the one runtime.
- **sidelight-cli:**
  - `sign --register-and-install` with `--pem` or ad hoc now honours `--update` and `--mac`; with `--mac` it used
    to fail after signing ("Device is not connected via USB").
  - `account certificates --type` and `account devices --platform` filter the list; before, they were accepted but
    ignored.
  - With no phone connected, the hint names `--udid` (it named `--device-udid`, which doesn't exist).
  - `device` works in debug builds on computers other than Apple-silicon Macs (clap's check stopped it before).
  - `mach-o --list-dylibs` on a file it can't read, and a pairing record path that isn't valid text, give an error
    instead of crashing.
- Closing the window to the tray now releases the chosen app, so its files can be removed.
- On macOS, start-up no longer looks the app up by name through AppleScript (the answer was never used). When macOS
  didn't know the app yet, for example run from a build folder, it asked where the app was and start-up waited.

### Dependencies
- `jktcp` (the tunnel's TCP stack) updated from 0.1.2 to 0.1.8. New Rust crates: `tokio-socks`, `qrcode`, `trash`,
  `objc2-event-kit`, `windows-registry`, `unicode-width`, `unicode-linebreak` (already used inside cosmic-text), and
  chrono's `unstable-locales` feature.
- New Go helper `sidelight-tailnet`, built on Tailscale's `tsnet` (BSD-3-Clause). The licences of all its modules are
  in `tools/sidelight-tailnet/THIRD_PARTY_LICENSES.txt`.
