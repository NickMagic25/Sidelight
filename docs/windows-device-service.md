# Apple's device service on Windows

Sidelight reaches an iPhone or iPad through Apple's device service (usbmuxd), the background service every sideloading
tool uses to talk to a phone on the cable or on the same Wi-Fi. Windows has no such service of its own: it comes with
Apple's software. The service can stop, restart or be replaced while Sidelight runs, and a PC without iTunes has none
at all. Sidelight reconnects whenever the service comes back or is replaced, and lists the phones again without a
restart. When the service is missing on Windows, it offers to set up Apple Mobile Device Support straight from Apple,
with no iTunes.

## Using it

### Phones reconnect automatically
There is nothing to switch on. When the device service stops, every phone it listed leaves the device list. When the
service is back, the phones return within about 2 seconds, and the phone that was chosen in the list is chosen again,
even though the new service gives it a new number.

The usual way this happens on Windows: opening iTunes can replace iTunes from Apple's website with the Microsoft Store
version, and Windows Installer then removes Apple Mobile Device Support with it. The Store version runs a copy of the
service of its own, but only once iTunes has been opened. Sidelight finds the new service without being restarted.

### Setting up Apple's device service without iTunes
When Windows has no device service, the main page shows a line under the bar with the device list:

```
This PC needs Apple's device service.
It finds your iPhone or iPad. About 40 MB from Apple, no iTunes.            [Set up]
```

1. Press "Set up". Sidelight downloads Apple Mobile Device Support from Apple, about 40 MB.
2. Windows asks whether to allow the app to make changes. Choose Yes.
3. When the line says "Apple's device service is ready.", plug in the iPhone or iPad. The line disappears as soon as a
   phone appears.

Each state of the line, in the app's English wording (every state is translated into all 15 of Sidelight's languages):

| State | Headline | Line under it | Button |
|---|---|---|---|
| Missing | This PC needs Apple's device service. | It finds your iPhone or iPad. About 40 MB from Apple, no iTunes. | Set up |
| Finding the installer | Getting Apple's device service… | It finds your iPhone or iPad. About 40 MB from Apple, no iTunes. | |
| Downloading | Getting Apple's device service… | 13 of 40 MB | |
| Waiting for Windows | Windows is asking to allow the change. | Choose Yes so Sidelight can install it. | |
| Installing | Installing Apple's device service… | Downloaded from Apple, now putting it in place. | |
| Ready | Apple's device service is ready. | Plug in your iPhone or iPad. | |
| Needs a restart, after Set up or with a service that has stopped | Apple's device service hasn't started. | Restart the PC, then plug in your iPhone or iPad. | |
| Failed | Apple's device service couldn't be set up. | why, from the list below | Try again |

The reasons a set-up can fail, as the line gives them:

| Cause | Line under the headline |
|---|---|
| Apple's catalogue couldn't be read, or doesn't list the installer | Apple's list of downloads didn't include it. Try again later. |
| The download failed, or wasn't the size Apple lists | The download from Apple didn't finish. Check your internet. |
| The download couldn't be written to disk | Sidelight couldn't save the download. Check there's free space. |
| The file isn't signed by Apple | The download wasn't signed by Apple, so it wasn't used. |
| Windows' prompt was refused (or the installer's code 1602) | Windows wasn't allowed to make the change. |
| Another installer was running | Another installation is under way. Try again once it ends. |
| Windows Installer stopped with any other code | Apple's installer stopped with code *N*. |

Set up is offered only on Windows, only while the service isn't answering, only when Apple Mobile Device Support isn't
installed, and only on a 64-bit Intel or AMD PC (see "When Set up is offered" below).

## How it works

### Apple's device service
On Windows the service listens on `127.0.0.1:27015`; on macOS and Linux it is the Unix socket `/var/run/usbmuxd`.
Setting `USBMUXD_SOCKET_ADDRESS` points Sidelight somewhere else (an `address:port`, or on macOS and Linux a socket
path), which replacement services such as netmuxd rely on. Every connection Sidelight and sidelight-cli make to the
service reads it.

On Windows the service comes in two forms:
- Apple Mobile Device Support, which iTunes from Apple's website installs: a Windows service named "Apple Mobile
  Device Service", started with Windows, that also finds phones over Wi-Fi.
- The Microsoft Store iTunes (package `AppleInc.iTunes_nzyj5cx40ttqa`) carries its own copy of the service,
  `AppleMobileDeviceProcess.exe`, started when iTunes opens. It also finds phones over Wi-Fi. It has been seen to keep
  running after iTunes is closed, for how long isn't known, but after a restart of the PC there is no service until
  iTunes is opened again.

Either way, Sidelight uses the service for phones on the cable only. The service finds phones over Wi-Fi only through
Bonjour, and loses them once they leave, so Sidelight leaves its Wi-Fi entries out and finds phones on Wi-Fi itself
([without-the-cable.md](without-the-cable.md#finding-phones-on-wi-fi-on-windows-and-linux)).

Windows Update can install Apple's USB driver automatically ("Apple, Inc. USBDevice Driver Update"), but that is only a
driver, not the service. Unless it detects Apple's service (the service's registry key, or a named event the service
creates), it also sets the phone up without the interface sideloaders use to talk to it. With the driver alone, no
tool can reach the phone.

### Following the service
A simple listener (one that connects once when the app starts, lists the phones, subscribes to changes and reads events
until the stream ends) fails in four ways:
- if the service isn't running at that moment, the listener gives up permanently;
- when the service stops, restarts or is replaced, idevice's event stream ends after its first error, the listener's
  thread ends with it, and nothing connects again;
- the phones listed before stay in the device list and in Auto Refresh's list under the old service's numbers. A new
  service renumbers its phones, so an install or refresh can ask it for a number that now belongs to another phone,
  or to none;
- a service that accepts the connection but never answers leaves the listener waiting indefinitely.

Every other use of the service (installs, the Trust watch, the profile and installation calls in
`crates/sidelight_utils/src/device.rs`, sidelight-cli's `device` command) connects for one job and disconnects, so the
next job makes a new connection. Each of the service's own answers is waited for 10 seconds (`ask_service`), and a
connection it makes on to a phone 90 (`ThroughService`), as a phone on Wi-Fi may be asleep. So a service that takes
the connection and says nothing counts as stopped there too. Auto Refresh and refresh from anywhere read the phones
from the listener's list, so they depend on it too.

The listener is `follow_devices(addr, retry, setup_limit, report)` in `crates/sidelight_utils/src/device_watch.rs`.
It reports `DeviceEvent`s through the `report` callback:

```rust
pub enum DeviceEvent {
    Attached(UsbmuxdDevice),
    Detached(u32),
    /// Whether the service answers: false once when it stops or isn't there, true once when it's back.
    Service(bool),
}
```

1. It connects, asks for the list of phones (`ListDevices`) and subscribes to changes (`Listen`), each within
   `setup_limit` (10 seconds in the app), so a hung service counts as a stopped one.
2. Only once the service has accepted `Listen` are the listed phones reported. A service that lists phones but refuses
   to send changes would otherwise make them appear and vanish on every try.
3. It then reports each phone connecting or disconnecting. Apple's service also announces, to a new listener, the
   phones it has just listed; `follow_devices` keeps the set of service numbers it has reported, so each phone is
   reported once.
4. When the connection ends for any reason (the service closed it, an error, a damaged message, a time limit), every
   phone in the set is reported `Detached`, since a new service renumbers them. `Service(false)` is reported once,
   not on every failed try, and it connects again every `retry` (2 seconds in the app). The first good connection after
   that reports `Service(true)` once.
5. It returns as soon as `report` returns false, that is, once the app no longer listens.

`devices()` in `apps/sidelight/src/subscriptions.rs` runs `follow_devices` on a thread with its own single-threaded
Tokio runtime (idevice's event stream isn't `Send`), with the address from `USBMUXD_SOCKET_ADDRESS` if set, else
Apple's usual one. It turns the events into `Message::DeviceConnected`, `Message::DeviceDisconnected` and
`Message::DeviceServiceAnswering`. On Apple silicon Macs it adds "This Mac" first.

#### Names
Each phone that connects becomes a `Device` through `Device::new`, which asks the phone its name over lockdown
(`name_of` in `device.rs`). Events are handled one at a time, so one phone that never answers would hold up every
phone after it. `name_of` gives up after 10 seconds and the phone is listed without a name.

#### Choosing again
`Sidelight::chosen` in `apps/sidelight/src/screen/mod.rs` keeps the UDID of the phone last chosen in the list (or the
first phone listed). Two functions in `device_watch.rs` decide what is selected:
- `choose_again(chosen, current, new)`: a phone that has just appeared becomes the selection when it is the chosen
  phone and something else is selected, or when it is the chosen phone's cable entry while its Wi-Fi entry is
  selected. Another phone coming back never takes over.
- `choice_after_leaving(devices, gone)`: when the selected entry leaves, the same phone's other entry is selected if
  there is one (unplugged but still on Wi-Fi), else the first device in the list.

The same events keep Auto Refresh's own list (`CONNECTED` in `screen/mod.rs`) current, so after the service restarts
it holds only the new numbers.

#### Logging
Sidelight logs one warning when the service stops answering, "Apple's device service isn't answering (*reason*);
trying again every 2 s", and one line when it answers again, "Apple's device service is answering again". Each phone
connecting or disconnecting is logged at debug level (`RUST_LOG=sidelight_utils=debug`) by its service number and
connection type only.

### When Set up is offered
The line's state lives in `Sidelight::device_service`, an `Option<Setup>`, and the rules that change it are plain
functions in `apps/sidelight/src/screen/device_service.rs`, each with unit tests.

`after_service(line, answering, can_set_up)` runs on each `Service` report. The offer (`Setup::Missing`) appears when
the service doesn't answer and `can_set_up()` is true:
- the PC runs Windows;
- Apple Mobile Device Support isn't installed: `installed()` in
  `crates/sidelight_utils/src/device_service_setup/on_windows.rs` looks for the registry key
  `HKLM\SYSTEM\CurrentControlSet\Services\Apple Mobile Device Service`. The Store iTunes' device process registers
  none, so a PC with only the Store iTunes, while iTunes isn't open, is offered Set up. With Apple Mobile Device
  Support installed but stopped, setting it up again wouldn't help, so there is no offer: once it has been silent for
  30 seconds, the line asks for a restart of the PC instead (`Setup::Silent`), until it answers;
- the PC's own processor is x64: `supported()` reads `PROCESSOR_ARCHITECTURE` from
  `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment`, where Windows keeps the real processor even for
  a program it emulates, and `package_runs_on` accepts only `AMD64`. Apple's package carries an x64 USB driver only and
  its catalogue lists no ARM package, so Windows on ARM and 32-bit Windows aren't offered it. If the value can't be
  read, the PC is assumed to be x64.

The offer disappears when the service starts answering for any reason (for example, iTunes was opened in the
meantime) or when a phone appears (`after_phone`). While a set-up is under way, nothing but the set-up changes the line.

### Why Apple's own service
The routes to a working device service on Windows, and what each costs the user:

| Route | What the user does | Drawback |
|---|---|---|
| iTunes from Apple's website | installs iTunes | opening it can replace it with the Store version, which removes Apple Mobile Device Support |
| The Microsoft Store iTunes | installs it, and opens it after every restart of the PC | the service only exists from when iTunes is first opened |
| Apple's "Apple Devices" app from the Microsoft Store | installs it, no administrator rights | not known whether its service runs while the app is closed |
| A device service of Sidelight's own, talking to Apple's USB driver directly (as netmuxd does) | gives administrator rights | Apple's driver interface isn't documented; the alternative, replacing Apple's driver with a generic one, breaks iTunes and doesn't work on Windows on ARM; no Wi-Fi |
| Apple Mobile Device Support alone, downloaded from Apple (Sidelight) | presses Set up and allows one Windows prompt | depends on Apple's catalogue continuing to list the installer |

Apple Mobile Device Support alone gives a permanent background service that finds phones on the cable and over
Wi-Fi with nothing to keep open, which is what Auto Refresh needs. Sidelight doesn't ship Apple's installer, which is
Apple's software under Apple's licence; it downloads it from Apple when the user presses Set up.

How other tools handled Windows at the time of writing:

| Tool | What it needs on Windows | Pairs the phone itself |
|---|---|---|
| iLoader | the Microsoft Store iTunes | no |
| AltServer | iTunes and iCloud from Apple's website | no |
| Sideloadly | iTunes and iCloud from Apple's website; says to remove the Store versions | no |
| libimobiledevice, go-ios, pymobiledevice3 | Apple Mobile Device Support | yes, saving the record through the service |
| iMazing, CopyTrans | Apple's drivers, which they download on request | yes |
| iPhoneMirror | only Apple Mobile Device Support, downloaded from Apple | not applicable |
| netmuxd (experimental) | only Apple's USB driver, which it talks to directly; administrator rights | not applicable |

Sidelight pairs a phone itself too: when a phone on the cable doesn't trust the PC, `Device::pair` (`trust.rs`) raises
the box, makes the pairing and saves the record through the service ([trust.md](trust.md)). With the service that Set
up installs, pairing works the first time.

### Finding the installer
`find_installer` in `crates/sidelight_utils/src/device_service_setup.rs` reads Apple's catalogue of its Windows software,
`https://swscan.apple.com/content/catalogs/others/index-windows-1.sucatalog`, the list Apple Software Update reads. It is
about 270 KB; anything over 16 MB is refused as not the catalogue.

`newest_installer` reads it as a property list of products, each with a `PostDate` and `Packages` (`URL`, `Size`), and
takes the newest package that is:
- exactly `AppleMobileDeviceSupport64.msi` on `swcdn.apple.com`, over http or https, with no port and no user name, so
  look-alikes such as `swcdn.apple.com.example.net`, `swcdn.apple.com@example.net` or `...msi.exe` are ignored. The
  32-bit installer, posted alongside the 64-bit one, is ignored by its name;
- of a plausible size, 1 MB to 200 MB.

The catalogue lists its packages at plain http addresses; Sidelight rewrites the address to https. The catalogue gives no
checksum, so Apple's signature (below) is the real check on the file. In December 2026 the newest is version 19.4.0.10,
posted on 4 March 2026 (the one in iTunes 12.13.10.3), 40,308,736 bytes.

### Downloading
`web_client()` is https only, even after a redirect, and gives 15 seconds to connect and 60 seconds with nothing
arriving before it gives up. `download()` refuses a reply whose length isn't the size Apple's catalogue lists, stops as
soon as more arrives than listed, and checks the total at the end. A failed download leaves no file behind. Progress is
reported once per megabyte (`by_megabyte`), about 40 updates instead of one per network chunk.

The file goes into a work folder of its own in the temp folder, `plume_device_service_<ID>` (a `Stage`, see
[work-folders.md](work-folders.md)). The folder is removed when Set up ends, however it ends. If Sidelight is quit or
crashes meanwhile, the sweep at the next start, and every hour after, removes it.

### Checking Apple's signature
`hold()` in `on_windows.rs` opens the downloaded file with read sharing only, so nothing else can change or replace it
between the check and the install; Windows Installer can still read it. `signed_by_apple()` then:
1. calls Windows' own `WinVerifyTrust` (`WINTRUST_ACTION_GENERIC_VERIFY_V2`, no user interface) on the held file, which
   checks the file's contents against its signature and the signature's chain to a root Windows trusts;
2. reads the signing certificate (`WTHelperGetProvSignerFromChain`) and requires both its name and its organisation to
   be "Apple Inc.".

A file signed by Microsoft, an unsigned file and Apple's real installer with one byte changed are all refused.
Revocation isn't checked (`WTD_REVOKE_NONE`).

### Installing
`install()` runs Windows' own `msiexec.exe`, found through the System32 folder (`GetSystemDirectoryW`), never through
the search path:

```
msiexec.exe /i "<work folder>\AppleMobileDeviceSupport64.msi" /qn /norestart /l*v "<work folder>\install.log"
```

It is started with `ShellExecuteExW` and the `runas` verb, so Windows shows its prompt asking the user to allow the
change. The call returns once the prompt has been answered; the line then moves from "Windows is asking to allow the
change." to "Installing Apple's device service…", and Sidelight waits for the installer to end.

| Windows Installer's code | Meaning in Sidelight |
|---|---|
| 0 | installed |
| 3010 | installed; Windows would like a restart, which phones don't need |
| 1602, or the prompt refused | "Windows wasn't allowed to make the change." |
| 1618 | "Another installation is under way. Try again once it ends." |
| anything else | "Apple's installer stopped with code *N*." |

Windows Installer's own verbose log is kept only when installing fails: it is copied to
`%TEMP%\Sidelight device service install.log`, written over each time, and its path goes into Sidelight's log.

Set up runs on a thread of its own (`set_up` in `screen/device_service.rs`, calling
`sidelight_utils::device_service_setup::set_up`). Each step comes back as `Message::DeviceServiceStep`, and the outcome as
`Message::DeviceServiceSetUp`, with any error turned into the messages above by `failure_words`.

### After Set up
Apple's service starts before its installer ends, so a phone may already be listed by the time Set up finishes.
`after_setup` then removes the line. Otherwise a success shows "ready", which stays until the first phone
appears. A failure isn't shown if the service already answers by other means.

If the service is silent for 30 seconds after Set up, or for 30 seconds after it stops later while the line says
"ready", the line asks for a restart of the PC (`after_wait`; Windows Installer's code 3010 is one reason the service
may not start). Each wait checks how long the service has been silent, not only whether it is silent now, so a
connection that drops for a moment changes nothing. Once the service answers, the line goes back to "ready".

The same wait follows a stop with no line showing, however long ago the service was set up: still installed, the line
asks for a restart (`Setup::Silent`); removed since it stopped, as when the Store iTunes takes the place of Apple's own,
Set up is offered. Windows Installer stops a service before it removes it, so at the moment it stops it still looks
installed.

Pressing Set up after Apple Mobile Device Support has been installed by other means, while the service still doesn't
answer, goes straight to the restart line rather than downloading it again. Set up only acts from the "missing" and
"failed" states.

### The line and its translations
`view()` gives every state a headline and a dimmer line under it, so the page doesn't move as the state changes. Every
translation keeps both lines on one line beside its button. Measured on Windows, a line and its button of up to 75
characters stayed on one line and 76 or more wrapped, moving everything below by 7 pixels. The test
`every_translation_fits_on_one_line_beside_its_button` limits every language to 74, counting Chinese and Japanese
characters as two (`unicode-width`) and allowing for the headline's larger type. German's buttons are wider, so its
lines are shorter. The strings are the `devsvc_*` keys in `locales/*.toml`.

## Limits and known issues
- Set up is offered only on 64-bit Intel and AMD PCs, since Apple's package carries an x64 USB driver only. Windows on
  ARM and 32-bit Windows need the service from Apple's own software, which hasn't been tested there.
- Set up depends on Apple's catalogue listing `AppleMobileDeviceSupport64.msi`. If Apple stops listing it, the line
  says "Apple's list of downloads didn't include it. Try again later." The same installer is part of Apple's iTunes for
  Windows from apple.com, which installs Apple Mobile Device Support with it.
- If Sidelight isn't the active window when the download finishes, Windows shows its prompt as a flashing button on
  the taskbar rather than on top; the line waits on "Windows is asking to allow the change." until it is answered. No
  program can bring itself to the front to avoid that.
- Set up contacts only `swscan.apple.com` and `swcdn.apple.com`, only when pressed, and sends nothing about the user.
- The Apple Devices app from the Microsoft Store, which also runs its own copy of the service on the same port, hasn't
  been tested beside the service Set up installs. The Store iTunes has been tested beside it (see below).
- A phone unplugged in the instant between the service's list and its acceptance of `Listen` stays listed until the
  service restarts; plugged in again, it gets a second entry.
- A phone that doesn't report its name within 10 seconds is listed without one until it is plugged in again.

## How it was tested

### Unit tests
- `cargo test -p sidelight_utils device_watch`: ten tests against a mock device service on `127.0.0.1` that can be
  stopped and started again with new numbers and a second phone, started only after the listener, hung on its first
  connection, or refusing `Listen`. They check that a restarted service is followed again, a missing service and its
  return are each reported once, a service started later is found, a hung service is tried again, a service refusing
  `Listen` shows no phones, a phone that never gives its name doesn't hold up the list, the chosen phone is chosen
  again when it returns and kept on Wi-Fi when unplugged, and the listener stops once nobody listens (including while
  the service is down). The tests for a restarted service, a service started later and a hung service were also run
  against a listener that connects only once, and failed with exactly the faults seen on Windows: a phone still
  believed to be there, a listener that had given up, and one waiting indefinitely.
- `cargo test -p sidelight_utils device_service_setup`: the installer picked from a trimmed copy of Apple's real
  catalogue (`crates/sidelight_utils/src/testdata/windows-catalogue.plist`), look-alike hosts and unlikely sizes
  ignored, a catalogue without the installer or not a catalogue at all, x64 only, progress once per megabyte, and
  downloads from a mock web server: the right size, too short or too long with and without a stated length, cut
  short, not found, unable to save, plain http refused.
- On Windows only, in `on_windows.rs`: an unsigned file and a Microsoft-signed one (Edge) refused, a held download
  unchangeable but readable, msiexec taken from System32, and the x64 check. One more test, ignored by default because
  it downloads 40 MB from Apple, checks that Apple's real installer passes and a copy with one byte changed doesn't:
  `cargo test -p sidelight_utils apples_own_installer -- --ignored`.
- `cargo test -p sidelight device_service`: every rule for the line's state, a clear message for every failure, and
  every translation's width.

### On macOS
A test build with its data in a separate folder, pointed through `USBMUXD_SOCKET_ADDRESS` at a small pass-through to
the Mac's own usbmuxd that could be stopped and started (stopping it closes every connection, as a service stopping
does). Started with no service, the app logged one warning, then nothing more. When the service started, "answering
again" followed 1 second later. When it stopped, the warning appeared at once and then nothing, with the app at 5 to
7% of one core, its usual idle level, so nothing was looping. When the service started again, "answering again" followed
2 seconds later.

### On Windows 11 (x64)
- With the Microsoft Store iTunes and no iTunes window open, Sidelight started with no device service, gave one
  warning, and logged nothing more for a minute. When iTunes was opened, "answering again" followed within a second of
  the service listening, and an iPhone and an iPad connected over Wi-Fi. When iTunes quit and its device process
  stopped, the warning appeared at once and both phones disappeared. When iTunes was opened again, both were back
  within a second. Memory (working set) was 210.04 MB before and 210.06 MB after, and handles 423 and 435, so nothing
  was building up.
- With the choosing-again rules, the service was turned off and on twice: one warning each time, and "answering again"
  within 2 seconds. The two phones connected in the opposite order after the restart, and the same phone stayed
  chosen.
- A real Set up, Sidelight started as an ordinary user with iTunes closed: Apple's 40 MB arrived in about a second,
  Windows' prompt came up on top, and 2 seconds after Yes, Apple Mobile Device Support 19.4.0.10 was installed with its
  service running (Automatic, as LocalService). The listener found it at once, an iPhone appeared over Wi-Fi a second
  later, and the line disappeared. The work folder was gone. Holding the download open while Windows Installer read
  it caused no trouble.
- Beside the Microsoft Store iTunes: with the service from Set up installed, iTunes used it and started no device
  process of its own; Sidelight kept its phone and logged no warning. A fresh start with the service installed shows no
  line at all.
- Pairing an iPad Air on the cable, using the service from Set up: the iPad asked "Trust This Computer?", Trust was
  tapped, and pairing succeeded the first time.
- Every language in every state, captured at 100% display scaling: no line wraps and nothing moves between states.

### Previewing the line
In a build made with `SIDELIGHT_TEST_SWITCHES` set at compile time, the environment variable
`SIDELIGHT_PREVIEW_DEVICE_SERVICE` shows the line in one state with sample numbers, downloading and installing nothing:
`missing`, `finding`, `downloading`, `allow`, `installing`, `ready`, `restart`, `failed`, and each failure's own words:
`failed-listed`, `failed-download`, `failed-save`, `failed-apple`, `failed-busy`, `failed-code`. A preview keeps its
state whatever the device service does. Release builds ignore the variable.

## Code map
- `crates/sidelight_utils/src/device_watch.rs`: `follow_devices`, `DeviceEvent`, `choose_again`, `choice_after_leaving`,
  `on_cable`, and the mock-service tests.
- `apps/sidelight/src/subscriptions.rs`: `devices`, which runs `follow_devices` for the app.
- `crates/sidelight_utils/src/device.rs`: `Device::new` and `name_of` (the 10-second limit on a phone's name),
  and `crates/sidelight_utils/src/trust.rs`: `Device::pair` ([trust.md](trust.md)).
- `crates/sidelight_utils/src/device_service_setup.rs`: `set_up`, `find_installer`, `newest_installer`, `download`,
  `web_client`, `by_megabyte`, `Step`, `SetupError`.
- `crates/sidelight_utils/src/device_service_setup/on_windows.rs`: `installed`, `supported`, `hold`, `signed_by_apple`,
  `install`, `msiexec`.
- `apps/sidelight/src/screen/device_service.rs`: the line (`Setup`, `view`), its rules (`after_service`,
  `after_phone`, `after_setup`, `after_wait`), `failure_words`, `can_set_up`, `set_up`, `preview`.
- `apps/sidelight/src/screen/mod.rs`: `Sidelight::chosen`, `Sidelight::device_service`, `service_silent_since`, and
  the messages `DeviceConnected`, `DeviceDisconnected`, `DeviceServiceAnswering`, `SetUpDeviceService`,
  `DeviceServiceStep`, `DeviceServiceSetUp`, `DeviceServiceWaited`.
- `crates/sidelight_utils/src/stage.rs`: the work folder the download goes into.
- `locales/*.toml`: the `devsvc_*` strings.
