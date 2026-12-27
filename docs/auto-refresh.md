# Auto Refresh

An app sideloaded with a free Apple ID stops opening when its provisioning profile ends, 7 days after it was signed; a paid developer team's profiles last a year. Auto Refresh renews the app before then, with nobody at the computer.

What it does:

- Carries on over Wi-Fi when the cable is pulled, if the phone is still on the same network.
- Warns from 2 days before an app stops opening: a notification, and the menu bar or tray entry "<app>: runs out in N days".
- When the phone won't take a new profile, signs the app again and sends only the files that changed.
- Never installs the kept copy over a different version of the app installed since.
- Tries a failed refresh again after 30 minutes, then less often, up to every 6 hours.
- After a new signing certificate is made, signs every app of that Apple ID again rather than sending profiles they can't use.
- Keeps Launch on Startup pointing at the app when it is moved or replaced.
- With "Refresh from anywhere" on, also reaches the phone when it is away from home ([refresh-from-anywhere.md](refresh-from-anywhere.md)).

## Using it

1. Add your Apple ID in Settings. Auto Refresh works only with Apple ID signing.
2. Open an app file, tick "Auto Refresh" on the install page, and install it on the iPhone or iPad, by cable or over Wi-Fi. Sidelight keeps a signed copy of the app for later ("Saving for refresh...").
3. Leave Sidelight running. Closing the window leaves it in the menu bar (Mac) or the system tray (Windows). With Show in Menu Bar (Show in System Tray on Windows) switched off in Settings, it keeps running with no icon, and opening Sidelight again brings the window back. Keeping the first app for Auto Refresh switches "Launch on Startup" on in Settings ("Switched on for Auto Refresh"), so Sidelight starts with the computer, in the menu bar or tray with no window. If you switch it off, it stays off.
4. Let the phone be reachable now and then: plugged in, or on the same Wi-Fi as the computer. Once a phone on the cable trusts the computer, Sidelight switches on the phone's own setting for being found over Wi-Fi ([without-the-cable.md](without-the-cable.md)). With [refresh from anywhere](refresh-from-anywhere.md) on, any Wi-Fi network will do.

An app is renewed 3 days before its profile ends. A free account's app is therefore due 4 days after it was installed.

The menu bar or tray menu has an "Auto-Refresh Apps" submenu: each phone in name order, then each of its apps as "<app>: runs out in 5 days" (or "has run out"), each with "Refresh Now" and "Stop Auto Refresh". Refresh Now waits up to 60 seconds for the phone on the cable or the same Wi-Fi, then renews the app at once. Stop Auto Refresh stops refreshing the app and deletes its kept copy. The same two are in each app's "…" menu on the [Apps and Profiles](apps-and-profiles.md) page. Once Sidelight is linked to a server, both menus also have "Transfer to Server…", which [hands the app over](link-to-a-server.md#transfer-an-app-to-the-server).

On the Mac and Windows the menu is made once. Every 30 s, and after an install, Refresh Now or Stop Auto Refresh, its lines are brought up to date in place: each keeps its place and only its words change, and a line is added or taken away only when an app or phone is. So a line chosen just as the menu changes still does what it says. On Linux the menu is made anew each time (GTK can't change a submenu's words in place there), with the same fixed id for each line, so a choice is still found.

Notifications:

- "Started refreshing <app> for <phone>" and "Successfully refreshed <app> for <phone>".
- "<app> on <phone> stops opening in 2 days. Unlock <phone> on the same Wi-Fi as this computer, or plug it in, so Sidelight can refresh it." Once an app has run out: "<app> on <phone> has run out and won't open until it's refreshed."
- "Couldn't refresh <app> on <phone>: <reason>. Trying again in 30 minutes."

The warnings and failure notices are also written to the log as `Notice: ...`.

## How it works

### The checker

`Refresher` (`apps/sidelight/src/refresh.rs`) runs on a thread of its own and makes a pass every 3 minutes. Each pass re-reads `accounts.json` and, for every app whose `scheduled_refresh` has passed:

1. skips it while it waits after a failure (`retry_at`), or while the phone is busy with another refresh (`active_tasks`, one refresh per phone at a time);
2. picks a route with `route()`: the cable or the same Wi-Fi when the phone is in the connected list, Tailscale when refresh from anywhere is on and the phone is set up for it, otherwise nothing this pass;
3. with no route, calls `warn_if_running_out()` and moves on; otherwise calls `refresh_app()`.

A phone that isn't in reach is not a failed refresh. It is tried again quietly at the next pass, so a phone that comes home for a few minutes is caught.

### Two ways to renew

`renewal()` decides between them:

- **New profiles only** (`Renewal::Profiles`): the app is on the phone and was signed with the current certificate. Sidelight asks Apple for new profiles (`register_bundle`) and hands each one to the phone's profile service, misagent (`Device::install_profile`). Nothing is reinstalled and the app's data is untouched. This is the usual case, and it takes a few seconds.
- **Sign again** (`Renewal::Resign`): the app is gone from the phone, a new certificate was made since it was installed, or the target is a Mac (iOS apps installed on an Apple silicon Mac are always installed again). The kept copy is signed again and, on a phone, installed with `install_app_update()` (`crates/sidelight_utils/src/update.rs`), which sends only the files the new signature changed when this computer made the last install, and the whole app otherwise. Before signing, `Signer::keep_installed_keychain()` reads the keychain groups of the copy on the phone and signs with the same ones, so the app still finds what it kept in the keychain.

Before either, `qh_ensure_device()` makes sure the phone is registered with the developer team, since a new profile only lists the team's devices.

### When the phone refuses a new profile

idevice's `MisagentClient::install` reads misagent's status as an unsigned number, but misagent reports a refusal as a negative one, so the phone's reason is lost behind "install Status is not an unsigned integer" (reported on iOS 27.2) and the refresh would stop there.

`Device::install_profile()` (`crates/sidelight_utils/src/device.rs`) sends misagent's `Install` message itself and reads the signed status, so a refusal reads "the device refused the new profile (misagent <code>, 0x<code>)". `update_provisioning_profiles()` returns that reason instead of failing, and `refresh_app()` then signs the kept copy again and sends the changed files. If that fails too, both reasons are shown. Errors from Apple's servers or the network while fetching profiles don't fall back: they fail the refresh and are retried later.

### Apple's block on an Apple ID's signing

When an install or refresh fails with iOS's `0xe8008024` ("The provisioning profile is banned") or `0xe8008018` ("The identity used to sign the executable is no longer valid"), Apple has stopped that Apple ID's team from signing apps that devices will accept ([troubleshooting.md](troubleshooting.md), "Apple has stopped this Apple ID from signing apps"). `sidelight_utils::signing_blocked()` recognises both, as codes (hex, signed or unsigned) or words. Then:

- `refresh_app()` notes the Apple ID in `accounts.json`'s `signing_blocked` (`note_signing()`), and the pass leaves every app of that Apple ID alone from then on: no retries, no running-out notices, and they no longer keep the computer awake. One notice says Auto Refresh has stopped and why; Settings shows "Auto Refresh stopped" under the Apple ID, and the tray menu beside each of its apps.
- A refused profile with these codes isn't followed by signing the app again, and an install that sends only what changed doesn't fall back to sending the whole app: either would be refused the same way.
- A successful install from the window to an iPhone or iPad with that Apple ID takes it off the list, and Auto Refresh starts again (an install to this Mac, an export or an install without signing doesn't count). One that fails the same way puts it back on the list. Refresh Now in the tray still tries when asked.
- An install with another Apple ID to a phone kept under a blocked one moves that phone to the new Apple ID (`keep_for_auto_refresh()` in `install.rs`), so all its apps are renewed with it from then on.
- Only an app Sidelight signed with an Apple ID gets this message: an app installed without signing, whose own signature iOS refuses with `0xe8008018`, shows iOS's own words (the progress screen's `apple_id_signed`; in sidelight-cli, only `sign --apple-id`).
- Settings changed from the window are read from the file again first (`as_saved()`), so an older copy never undoes a stop Auto Refresh has just saved.

### Never a different version

Before signing an app again over a copy on the phone, `refresh_app()` compares the version on the phone (`Device::installed_version()`: `CFBundleVersion` and `CFBundleShortVersionString`, from installation_proxy) with the kept copy's (`sidelight_utils::app_version()`). If they differ, for example because a newer version was installed by hand since, nothing is installed and the refresh fails with "the device has 1.0 (build 7), but the copy kept for refreshing is 0.9 (build 7). Install it again with Auto Refresh ticked". Installing the new version with Auto Refresh ticked replaces the kept copy.

### A new certificate

When a refresh has to make a new signing certificate (the old one was revoked or reset), every app of that Apple ID, on every phone, is still signed with the old one. New profiles alone would not make them open, though the refresh would still report success. So the pass that makes the certificate calls `AccountStore::mark_resign_owed_sync()`, which sets `resign_owed` on each of those apps in `accounts.json`. `renewal()` takes the profiles-only route only when nothing is owed, and the mark is cleared only after a real re-sign. The mark is saved before the renewal continues, so it survives a refresh that stops part way.

A certificate reset still asks first: the question opens Sidelight's window, and the checker waits for the answer.

### Renewed by another computer

Before a profiles-only renewal, `remote::reach::profile_end_on_phone()` reads the phone's own profiles for the app's App ID. If one already expires later than this computer's record shows (another computer renewed it), only the schedule moves ("was renewed on the device already ... schedule only").

### Retries and notices

A failed refresh is tried again after 30 minutes (`RETRY_AFTER`); each failure in a row doubles the wait, up to 6 hours (`RETRY_MAX`). A retry starts without the "Started refreshing" notification. Notices about one app (a failure, or the app running out) are shown at most once every 12 hours (`NOTICE_GAP`). Once an app is no longer due, both the wait and the notice timer are cleared, so a later failure is treated as the first.

`warn_if_running_out()` notifies only when the app is due, its phone hasn't been reached and 2 days or less are left. The time is given by `time_left()`: "3 days" (to the nearest day), "20 hours", "an hour" or "less than an hour". The menu's lines use the same words (`tray.rs`, `app_line`), with `runs_out()` taken as 3 days after the app was due.

### The cable and Wi-Fi

usbmuxd lists a phone with Wi-Fi syncing on twice, once for the cable and once for the network, both with the same UDID. A list of phones kept by UDID alone loses the phone when its cable entry disconnects, though its network entry is still listed, and usbmuxd sends no new event for the network entry, so the phone would stay forgotten until it left the network.

`Message::DeviceDisconnected` (`apps/sidelight/src/screen/mod.rs`) keeps the phone in the checker's list through any entry still listed, and `Message::DeviceConnected` lets a network entry replace a cable entry only when the cable entry has gone. When both are there, the cable is used (`on_cable()`, `crates/sidelight_utils/src/device_watch.rs`).

### Launch on Startup

Launch on Startup (`apps/sidelight/src/startup.rs`, through the `auto-launcher` crate) writes a LaunchAgent on the Mac (`~/Library/LaunchAgents/Sidelight.plist`), a `Run` value under `HKEY_CURRENT_USER` on Windows, and an XDG autostart entry on Linux (`$XDG_CONFIG_HOME/autostart/Sidelight.desktop`, or `~/.config/autostart` when that isn't set to a full path), each running Sidelight with `--tray`. In the Linux AppImage the entry names the AppImage file itself (`APPIMAGE`), not the program inside the temporary mount, which is gone after the run.

An entry names one copy of the app. If that copy is moved or replaced by a copy in another folder, or the box was ticked while macOS ran the app from a temporary place (App Translocation, for a downloaded app not yet moved), the entry starts nothing. So:

- At every launch, `keep_auto_start_current()` reads the program the entry names and points it at the running copy when that program is gone, or, on a Mac, when the running copy is in an Applications folder. Any other copy, such as a development build run from elsewhere, leaves the entry alone.
- The first app kept for Auto Refresh switches it on (`switch_on_for_auto_refresh()`, called where the app is saved for
  refreshing), once: a mark file in the data folder, `startup-switched-on-for-auto-refresh`, stops it happening again,
  so if it is switched off by hand it stays off. If switching on fails (a translocated copy), no mark is left and the next app
  tries again.
- Ticking the box in a translocated copy is refused with "Move Sidelight into the Applications folder first, then tick Launch on Startup again."
- On Windows and Linux the path is written in quotes (`quoted()`). `auto-launcher` writes `<path> --tray` as it is, and a space in the path then makes Windows try each part in turn (`C:\Program.exe` first, for a path under `C:\Program Files`) and splits a Linux desktop entry. An unquoted entry, such as one Impactor wrote, is still read (`unquoted()`).

### What is stored

Sidelight's data folder is `Sidelight` in `~/.config` on macOS and Linux (or in `$XDG_CONFIG_HOME` when it is set) and in `%APPDATA%` on Windows.

- `accounts.json`: under `refreshes`, one `RefreshDevice` per phone (UDID, name, Apple ID, `is_mac`, its apps and, for refresh from anywhere, `remote`), each app a `RefreshApp` (`path`, `name`, `bundle_id`, `scheduled_refresh`, `resign_owed`). The newer fields are optional, so a file brought over from Impactor loads.
- `accounts.json`'s `signing_blocked`: the Apple IDs Auto Refresh leaves alone after Apple's block, written only when there is one; removing the Apple ID removes it too.
- `refresh_store/<name>-<uuid>.app`: the kept signed copy of each app. Installing the same app again with Auto Refresh replaces its entry and removes the old copy, only after the new list is saved and only inside `refresh_store`.
- `updates/<udid>/<bundle id>.txt`: what the last install sent, so the next re-sign sends only what changed.

A finished refresh reads `accounts.json` again and changes only its own app's schedule (`set_schedule()`), so an install or a Stop Auto Refresh made while it ran is kept.

### Transferred to a server

While an app is being [transferred to a server](link-to-a-server.md#transfer-an-app-to-the-server), Auto Refresh and Refresh Now leave it alone. The transfer is noted in `server-transfers.json` beside `accounts.json`, so this also holds after a restart. The hold ends when the transfer does. It also runs out by the clock, 2 hours after the transfer started, after the server was asked, or after the server last said it was working on it. So it lasts as long as the server is at work, and ends if the server can't be reached. If the lists here can't be saved once the server has the app, the server is asked again before each try, which holds the app afresh.

Near its expiry, the app comes first, but only while nobody can say what the server is doing. Auto Refresh refreshes it despite the hold when all of this is true: the kept copy's profile has less than 3 hours left, more than an hour has passed since the order went out, the server couldn't be asked when last tried, and it hasn't said for 45 minutes that it's at work. While the server says the job is queued or running, the hold wins, as its work is limited to about half an hour. App Updates still waits. Both sides sign with the same identifier and team, so either can install over the other.

If a refresh signs the app again and installs it after the order went out and before the app is off the lists here, or an install from here does, the transfer's note says so first (`installing`). The server refuses to refresh a copy that isn't its own, so even if it succeeded, nothing is turned off here then, and Sidelight says that both have the app. New profiles alone don't count.

`left_to_server()` in `refresh.rs` checks it again once the phone is held, so a refresh and a transfer can't pass each other. Installs from this computer and from the phone's page check the identifier the signed app has, just before it goes on the device (`holds_install`). The same app under another identifier can be installed. Only when the server has the very copy this transfer installed, and has its next refresh planned, is the app's entry removed here, and only if it's still the entry the transfer began with. An app installed or followed here again meanwhile stays: App Updates gives each one a new `generation`. The server is asked right before, with nothing else at work on the device, and the device is held until both lists are saved. If Sidelight stops before that, it asks again at the next start. If it stops between the two lists, it puts the App Updates entry back first. Once both are saved, the note says so (`saved`), and the server isn't needed any more. The kept copy and the reminder go last. If one can't be removed, that stays noted and is tried again at each start for a week.

## Limits and known issues

- The computer must be on with Sidelight running, and the phone must be reachable before the app runs out: plugged in, on the same Wi-Fi, or, with [refresh from anywhere](refresh-from-anywhere.md), on any Wi-Fi with Tailscale on.
- Refresh Now in the menu uses only the cable or the same Wi-Fi.
- Old profiles are never removed from the phone. Each renewal adds one, so a phone renewed weekly accumulates about 50 a year for each app; an iPad used for testing held 64. No failure from it has been seen.
- Each app keeps a full signed copy in `refresh_store`.
- The renewal tests used a paid developer team. A free Apple ID's profile has not been tested on the profiles-only route; if a phone refuses it, the fallback signs the app again with only the changed files.

## How it was tested

### Unit tests

`cargo test -p sidelight -p sidelight_store -p sidelight_utils` runs, among others:

- `refresh.rs`: `new_profiles_only_when_the_installed_copy_has_todays_certificate` (`renewal()`), `an_app_waiting_for_home_is_not_tried_through_tailscale` (`route()`), `reminders_are_made_only_with_the_switch_on`, `kept_awake_only_for_an_app_that_can_still_be_renewed_from_here`, `apples_block_stops_auto_refresh_until_an_install_goes_through` (`note_signing()`).
- `startup.rs`: `entry_paths_survive_quoting` (paths with spaces, quotes, backticks and dollar signs, for Windows and Linux, and an entry written without quotes), `desktop_entry_escapes`.
- `sidelight_store/src/store.rs`: `old_file_loads` (a file written by Impactor), `older_reader_reads_new_file` (the older types reading a new file), `new_file_round_trips`, `a_new_certificate_marks_every_app_of_its_account`, `a_blocked_apple_id_is_kept_until_cleared_and_forgotten_with_its_account`.
- `sidelight_utils/src/update.rs`: `only_what_changed_counts_towards_the_limit`.
- `sidelight_utils/src/blocked.rs`: `both_refusals_are_recognised_however_they_are_written`, `other_refusals_are_not`.

### On a real device

An iPad Air on iOS 27.2.1, on Wi-Fi only, a small test app and a paid developer team, with a test build on a Mac. An app is made due by setting its `scheduled_refresh` in `accounts.json` to a time in the past; the next pass, within 3 minutes, renews it.

- **Install with Auto Refresh over Wi-Fi:** the entry was saved (due in a year minus 3 days), the copy was kept in `refresh_store`, and the update record was written.
- **Profiles only:** the iPad accepted the new profile over Wi-Fi in 6 s, and the next renewal moved a year later.
- **A refused profile** (the test switch below): the log said "New profile not taken (refused for a test); signing ... again instead", the installed copy's keychain groups were kept, only the changed files were sent, and the refresh finished in 8 s. The app then opened and still found its keychain item.
- **The version check:** with the kept copy's `CFBundleShortVersionString` changed to 0.9, the refresh stopped with "the device has 1.0 (build 1), but the copy kept for refreshing is 0.9 (build 1) ...", nothing was installed, and the notice said "Trying again in 30 minutes".
- **Running out:** a fake phone that never connects, with its app due 2 days ago, got the notice "... stops opening in 23 hours. Unlock ...".
- **The cable in and out:** the locked iPad was attached over USB twice, for under 3 s each time, while its Wi-Fi entry stayed listed (the case described under "The cable and Wi-Fi"). The app, made due, was renewed at the next pass over Wi-Fi in 7 s. Connections this brief show up only in usbmuxd's own log, `/usr/bin/log show --predicate 'process == "usbmuxd"'` (the full path, as zsh has a `log` builtin); polling usbmuxd's device list every 10 s missed both.
- **Launch on Startup, Mac** (a temporary home folder): an entry naming a copy that is gone was moved to the running one; an entry naming a copy that exists was left alone by a copy elsewhere; a copy in an Applications folder took it over; a copy in an `AppTranslocation` folder left it unchanged; with Launch on Startup off, no entry was made.
- **Launch on Startup, Windows** (release builds): an entry naming a copy that is gone, quoted or unquoted, became `"<this program>" --tray`; an entry naming another program that exists was left alone; the written value, run as a command line, started Sidelight in the tray in 4 s.
- **Launch on Startup, Linux** (the AppImage on Ubuntu 26.04 and Kubuntu): the entry named the AppImage file itself with `--tray`, and after logging out and in Sidelight started in the tray; with `XDG_CONFIG_HOME` set to another folder, the entry went to that folder's `autostart` and the switch read it back from there, also after Sidelight had updated itself.

### Test switch

In a build made with `SIDELIGHT_TEST_SWITCHES` set at compile time (`SIDELIGHT_TEST_SWITCHES=1 cargo build -p sidelight`), running Sidelight with `SIDELIGHT_TEST_REFUSE_PROFILE=1` makes every profile "refused", to exercise the fallback. Release builds are made without the variable, so the switch isn't in them. A test build can be given its own data folder with `XDG_CONFIG_HOME` (macOS, Linux) or `APPDATA` (Windows).

## Code map

- `apps/sidelight/src/refresh.rs`: the checker (`Refresher`), `refresh_app()`, `renewal()`, `route()`, retries, notices, `runs_out()`, `time_left()`, `note_signing()` (Apple's block).
- `crates/sidelight_utils/src/blocked.rs`: `signing_blocked()`, iOS's words for Apple's block.
- `apps/sidelight/src/tray.rs`: the menu, made once and kept up to date in place (`Lines::fill`, `put`).
- `apps/sidelight/src/startup.rs`: Launch on Startup.
- `apps/sidelight/src/screen/mod.rs`: the checker's list of phones (`DeviceConnected`, `DeviceDisconnected`), Refresh Now, Stop Auto Refresh.
- `apps/sidelight/src/server/transfer/`: handing an app to a server, and the hold while it runs (`holds_kept`, `settle`).
- `apps/sidelight/src/install.rs`: keeping the copy and the entry after an install (`keep_for_auto_refresh`).
- `crates/sidelight_store/src/refresh.rs`, `crates/sidelight_store/src/store.rs`: `RefreshDevice`, `RefreshApp`, `mark_resign_owed_sync()`.
- `crates/sidelight_utils/src/device.rs`: `install_profile()`, `installed_version()`, `install_app_update()`.
- `crates/sidelight_utils/src/update.rs`: sending only the changed files.
- `crates/sidelight_utils/src/signer.rs`: `keep_installed_keychain()`.
