# Asking a phone to trust the computer

Before a computer can install on an iPhone or iPad, the two must be paired: the phone asks "Trust This Computer?", and
once Trust is tapped, the computer's device service keeps a pairing record for it. On macOS and Linux the system raises
that box itself. On Windows with only Apple's device service (no iTunes) nothing raises it, and a first install fails
with "missing PairRecordData". Sidelight watches each phone on the cable, raises the box itself on Windows, and says
on the main page what to do.

## Using it

Plug the phone in with a cable. If it doesn't trust this computer yet, the main page shows a line under the bar with
the device list:

```
Trust this computer on iPhone
Unlock it and tap Trust. If it doesn't ask, unplug it and plug it in again.
```

Unlock the phone, tap Trust and enter the passcode. The line disappears as soon as the phone trusts the computer, and
apps can then be installed on it. A phone that already trusts the computer shows no line and is never asked again.

If "Don't Trust" is tapped, the line becomes:

```
iPhone didn't trust this computer
Unplug it, plug it in again, unlock it and tap Trust.
```

iOS doesn't ask again on the same cable connection, so the phone has to be plugged in again.

An install that fails because the phone doesn't trust the computer ends with "This device doesn't trust this computer
yet. Plug it in by cable, unlock it and tap Trust, then try again." instead of the phone's own words ("missing
PairRecordData in pair record response", "user denied pairing trust", "device does not have pairing file"). The Pairing
files section in Settings uses the same message.

## How it works

Each phone that appears on the cable gets a watch of its own (`sidelight_utils::trust::watch`), which runs until the phone
trusts the computer, refuses, or is unplugged:

1. It reads the computer's pairing record for the phone from the device service. If there is none, the phone was never
   paired here (`Trust::Missing`).
2. With a record, it opens a session with the phone's lockdown service using it. A phone that answers "InvalidHostID"
   no longer accepts the record, for example after its trust settings were reset (`Trust::Forgotten`). A session that
   opens means the phone trusts the computer (`Trust::Trusted`), and the watch ends there.
3. If the phone doesn't trust the computer:
   - **Windows:** Sidelight raises the box itself (`Device::pair`): it asks the phone to pair, waits while the box is
     up, and saves the record the phone gives through the device service, so every tool using the service has it. A
     locked phone ("PasswordProtected") is asked again every 2 seconds, with the same certificates: the box shows once
     it's unlocked. "Don't Trust" ("UserDeniedPairing") ends the watch with the second line. The pairing's certificates
     are made as Apple's own are (`trust/pairing.rs`): a root for this pairing alone, one certificate each for the
     computer and the phone issued by it, all good for ten years. The private keys stay on the computer. Up to 1.4.2
     they came from the idevice library: one certificate served as root and computer, and all lasted about 3,300 years.
   - **macOS and Linux:** the system raises the box itself (macOS's own device service, and Linux's usbmuxd), so
     Sidelight only checks again every 2 seconds, and never raises a second box over the system's.
4. Once the phone trusts the computer, the line disappears, and the phone's setting for being found over Wi-Fi is
   switched on if it's off ([without-the-cable.md](without-the-cable.md)). If the phone is on the Auto Refresh list
   and refresh from anywhere is switched on, Sidelight then makes the phone's RemotePairing file, which needs the
   pairing first.

Pairing works only over a cable: over Wi-Fi a phone refuses to be asked ("this request was prohibited"), and is listed
over Wi-Fi only once it already trusts the computer. The watch runs for phones on the cable only, and `Device::pair`
refuses any other.

An Apple TV has no Trust box: it's paired by a code, from the device menu ([apple-tv.md](apple-tv.md)). So one that the
device service lists gets no line, and an install to it that fails for want of a pairing says "Pair it again from the
device menu". A device that hasn't said its name or kind yet gets no line until it does, as it may be a TV
(`Device::asks_trust`).

A watch that can't reach the phone (30 failed checks in a row, about a minute) slows down: it checks every 30 seconds,
without raising the Trust box, until the phone trusts the computer or is unplugged; the log says when it slows. When
the device service restarts, each phone it lists again gets a new watch.

### Previewing the line

In a build made with `SIDELIGHT_TEST_SWITCHES` set at compile time, `SIDELIGHT_PREVIEW_TRUST` = `waiting` or `refused`
shows the line for a fake iPhone in the previews that list a phone (`SIDELIGHT_PREVIEW_BOARD=2`), and the failed
install's message in the preview of a failed install (`SIDELIGHT_PREVIEW_BOARD=13`). Release builds ignore it.

## Limits and known issues

- On macOS, a phone where "Don't Trust" was tapped shows the waiting line rather than the refused one: macOS answers
  the box, and Sidelight only sees that there is still no record.
- With iTunes or Apple Devices open on Windows, either may also raise the box; this hasn't been tested alongside
  Sidelight's own.

## How it was tested

- Unit tests: what each answer from the phone means (`answers_mean_trusted_refused_or_waiting`), pairing only over the
  cable, only Windows raising the box, and the failed install's words (`plain_error_not_trusted`).
- On a Mac, with a phone on Wi-Fi and a fake device service in front of the real one (`USBMUXD_SOCKET_ADDRESS`
  pointed at it) that lists the phone as on the cable and answers "no pairing record" when told to: the line
  "Trust this computer on ..." appeared on the first check, and disappeared on the next check once the record was
  served again.
- The line, the refusal and the failed install captured from a test build in light and dark mode
  (`SIDELIGHT_PREVIEW_TRUST`).

## Code map

- `crates/sidelight_utils/src/trust.rs`: `Trust`, `Seen`, `RAISES`, `Device::trust`, `Device::pair`, `watch`, `answered`,
  and their tests.
- `apps/sidelight/src/screen/trust.rs`: the watch for the app, the line (`view`), `preview`.
- `apps/sidelight/src/screen/mod.rs`: `DeviceConnected` (starts a watch for each new phone on the cable),
  `Message::Trust`, the `untrusted` list and the line on the main page.
- `apps/sidelight/src/screen/plain_error.rs`: `NOT_TRUSTED`, the failed install's words.
