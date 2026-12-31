# Refresh from anywhere

[Auto Refresh](auto-refresh.md) can renew an app only while the phone is plugged in or on the computer's own Wi-Fi. An app signed with a free Apple ID stops opening after 7 days, so a phone that spends a week away from home comes back with apps that won't open.

With refresh from anywhere, a Mac, Windows PC or Linux computer left switched on at home can renew those apps wherever the phone has gone, provided the phone is on some Wi-Fi network (at work, in a hotel or café, or another phone's Personal Hotspot) with the Tailscale app turned on. An [Apple TV](apple-tv.md#away-from-the-tv) is reached the same way.

Sidelight reaches the phone through Apple's RemotePairing tunnel, the network service iOS 17 and later run for developer tools, carried across the internet by Tailscale. Tailscale's own Go code runs in a small helper program that ships with Sidelight and runs only while the feature is switched on.

## What it needs

- Your iPhone or iPad needs iOS 17.4 or later, the first that can be paired for this. On an older one, Auto Refresh still works by cable and on the computer's own Wi-Fi, and Settings says its iOS is too old.
- A Mac, Windows PC or Linux computer that stays switched on, with Sidelight running; Launch on Startup keeps Sidelight in the menu bar or tray. On Windows, use the installer or the portable zip and keep `sidelight-tailnet.exe` in the same folder as `Sidelight.exe`. On Linux, use the AppImage, or keep `sidelight-tailnet` in the same folder as a Sidelight you built yourself.
- Apps installed with Auto Refresh ticked.
- On each iPhone, iPad or Apple TV, the free Tailscale app from the App Store, signed in to the same Tailscale account as Sidelight.
- The phone joined to a Wi-Fi network when an app is due. Mobile data alone is not enough (see "Why the phone must be on Wi-Fi").

## Setting it up

1. On the phone, install Tailscale from the App Store, tap Log in, sign in (for example with Continue with Apple, or a Google, Microsoft or GitHub account), and tap Allow when iOS asks to add a VPN configuration.
2. In Sidelight, install your apps with Auto Refresh ticked, if they aren't already. Keep the phone plugged in, or on the same Wi-Fi as the computer.
3. Open Settings and turn on "Refresh from anywhere". On a Mac, macOS asks once whether Sidelight may use Reminders (see "The reminder on the phone").
4. Under "Tailscale:", a QR code appears within a few seconds. Scan it with the phone's camera and sign in with the same account as the Tailscale app. If it can't be scanned, use "Open link" or "Copy link" instead. The column then reads "Signed in", with this computer's name in Tailscale, `sidelight-<computer name>`.
5. At the same time, Sidelight asks each phone that is plugged in or on the same Wi-Fi to trust this computer, with the notice "Unlock <phone> and tap Trust to finish setting up refresh from anywhere." Unlock the phone, tap Trust and enter its passcode within 3 minutes. A phone that misses it is asked again the next time it is plugged in by cable.
6. Under "Devices:", press "Check now". Each phone should read "Ready · reached just now".
7. Leave the computer on with Sidelight running.

An Apple TV skips step 5: the pairing made with its code is used.

If a phone reads "Not found on your Tailscale", a box appears under it, "Its Tailscale name", with the account's iPhones and iPads offered under "Is it one of these?". Type or pick the name the Tailscale app on the phone shows for it (or its `100.x.y.z` address) and press Save; Sidelight checks it at once.

## What the user sees

### Settings

The section has the switch, the line "Refreshes your apps from anywhere, as long as your device is on Wi-Fi and has Tailscale switched on.", a "Show me how" button that opens the short version of the set-up steps, and, while it is on, two columns.

"Tailscale:" shows one of:

- the QR code, "Scan with your phone to sign in", "Use the same account as your phone.", and the buttons "Open link" and "Copy link";
- "Signed in", this computer's Tailscale name and "Sign out"; from 14 days before this computer's sign-in runs out, also "Sign-in ends <date>" and "Sign in again";
- "Not signed in" and "Sign in";
- "Starting…";
- "Not working", with the reason (for example "Sidelight's Tailscale helper isn't running").

"Devices:" lists each iPhone, iPad and Apple TV with Auto Refresh apps, with a coloured dot and one of these lines, then the "Check now" button:

- "Ready · reached 2 hours ago";
- "Plug it in once to set it up": there is no pairing yet, or the phone refused the saved one;
- "Pair it again from the device menu", for an Apple TV: its pairing is gone, or the TV refused it;
- "Unlock it and tap Trust": a pairing is waiting for the Trust tap;
- "Its iOS is too old: needs 17.4 or later": it can't be paired for this, so it isn't asked for the cable or Trust. The version is read again whenever the device is in reach, so one updated since is set up the next time it's plugged in;
- "Not found on your Tailscale": no device on the account answered with this phone's pairing (the name box appears), or for an Apple TV, no Apple TV on the account;
- "Can't reach it right now": on mobile data, Tailscale off, or the phone switched off;
- "Not reached yet": paired, not tried yet;
- and, under any of them, "Open Tailscale on it by <date>" when the phone's own Tailscale sign-in runs out within 14 days.

Under the two columns is the switch "Install from your phone" ([install-from-your-phone.md](install-from-your-phone.md)).

On a Mac there is also the tick-box "Also remind me in the Reminders app", on by default.

While Settings is open, it asks the helper for its status every 30 s while Tailscale is signed in and running, and every 2 s otherwise (while a sign-in waits, while the helper starts, or while it isn't working).

### The menu bar or tray

An app whose phone was last reached through Tailscale reads "<app>: runs out in 5 days · away".

### Notices

- "Unlock <phone> and tap Trust to finish setting up refresh from anywhere."
- "<app> on <phone> stops opening in 35 hours. Join any Wi-Fi with Tailscale on, or plug it in."
- "Plug <phone> into this computer once, so Sidelight can refresh it from anywhere again."
- "<app> needs a full install: plug <phone> in or bring it home."
- For an Apple TV, in the place of those three: "Keep <TV> plugged in, with Tailscale on or on your computer's Wi-Fi (asleep is fine), so Sidelight can refresh it.", "Pair <TV> again (device menu, Add an Apple TV…), so Sidelight can refresh it." and "<app> needs a full install: put this computer on the same Wi-Fi as <TV>."
- "Sign in to Tailscale again: this computer's sign-in runs out on <day>" and "Open the Tailscale app on <phone> to keep it signed in (it runs out on <day>)", each at most once a day.

## How it works

### The route

```
 Computer at home                                  Phone, on any Wi-Fi
 +----------------------------------+              +-----------------------------------+
 | Sidelight: the refresh checker    |              | Tailscale app (VPN On Demand)     |
 |   |                              |              |                                   |
 |   | SOCKS5 proxy on 127.0.0.1    |              | RemotePairing port, TCP 49152     |
 |   v                              |  Tailscale   |   pair-verify with the pairing    |
 | sidelight-tailnet (Go, tsnet) ====|=============>|   Apple's TLS-PSK tunnel          |
 |                                  | direct or    |     misagent (profiles)           |
 |                                  | relayed      |     installation_proxy, AFC       |
 +----------------------------------+              +-----------------------------------+
```

For an app that is due, the checker tries the cable, then the same Wi-Fi, as Auto Refresh always has. If neither reaches the phone, and the switch is on and the phone has a pairing, it goes through Tailscale: it asks the helper for the account's devices, finds the phone, opens a connection to it through the helper's proxy, finds the RemotePairing port, runs pair-verify with the pairing, opens Apple's encrypted tunnel, and renews the app through the same services it uses over the cable.

### Why the usual Wi-Fi route can't be stretched

Auto Refresh's Wi-Fi route goes through usbmuxd, Apple's device service on the computer (on Windows and Linux, Sidelight's own finder, which works the same way: [without-the-cable.md](without-the-cable.md#finding-phones-on-wi-fi-on-windows-and-linux)). Phones are found with Bonjour, which works only on the local network and doesn't cross Tailscale, and reached at the phone's lockdownd on port 62078. Through Tailscale, lockdownd accepts a connection and closes it at once.

iOS 17 and later have a second way in, meant for network use: the RemotePairing service, usually on port 49152. It works through Tailscale, and with a saved pairing it opens Apple's encrypted tunnel to the phone's services. Inside it are the three a renewal needs: misagent (profiles), installation_proxy (installs) and AFC (files). The service refuses new pairings from the network (it offers neither pair setup nor PIN-less pairing), so the pairing is made once while the phone is plugged in or on the same Wi-Fi, through a service that came with iOS 17.4 (`com.apple.internal.devicecompute.CoreDeviceProxy`).

### Why Tailscale

| Way to connect | What it needs | Result |
|---|---|---|
| Tailscale | an app on the phone and an account; nothing on the router | Works through home routers without changing their settings. Each device keeps a fixed name and address when its network changes. Has a free personal plan. Used. |
| ZeroTier | an app on the phone | Works the same way, but has no fixed names without extra set-up. |
| WireGuard to a home router, or Headscale | router settings, or a server to run | Works, but is beyond most users. |
| A relay server run for Sidelight | a VPN app on the phone anyway, and a server | No gain over Tailscale. |
| Port forwarding to the phone | | Impossible: the phone sits behind someone else's router or the mobile network. |

The phone needs Tailscale's own app because a VPN inside a sideloaded app needs Apple's Network Extension capability, which Apple gives only to paid developer accounts. The Tailscale app keeps itself on: while it is enabled it sets a VPN On Demand rule (iOS Settings shows "'Tailscale' will connect on demand"), so it comes back after a restart, an update or a crash. The computer and the phone must be signed in to the same Tailscale account: a device shared from another account can receive connections but not start them, and Sidelight starts the connection to the phone.

### Routes with no app on the phone

| Route | Why it isn't used |
|---|---|
| A profile file opened in Safari, Files or Mail | iOS 17 and later refuse `.mobileprovision` files that way, and configuration profiles (`.mobileconfig`) have no section for one. |
| Device management (MDM) | It has a command to install a provisioning profile, but the phone must be enrolled with a management server: an Apple push certificate, a server, and full management of the device. |
| An install link (`itms-services://`) | Works on mobile data, but needs a tap and a download of the whole app every time, and an HTTPS address the phone trusts. Whether a free Apple ID's 7-day profile is accepted this way is unknown. |
| `jkipsec` (a computer-side server for iOS's built-in VPN) | Needs the computer reachable from the internet (router port forwarding, UDP 500 and 4500), and its author reports that iOS now blocks device services over it. |
| Refreshing on the phone itself, as SideStore does | A different app, which takes one of a free Apple ID's 3 app slots and has the same Wi-Fi limit. |

### Why the phone must be on Wi-Fi

iOS opens the developer ports (49152 and 62078) only while the phone is joined to a Wi-Fi network; on mobile data alone they are closed. This is reported by idevice's author; it has not been checked, as the test iPad has no mobile data. Any Wi-Fi counts, another phone's Personal Hotspot included (tested). Turning mobile data off for a moment with a Shortcut, as SideStore's "cellular refresh" does, fails while the phone is locked, so Sidelight doesn't try it.

### The Tailscale helper

Sidelight's side of Tailscale is `sidelight-tailnet` (`tools/sidelight-tailnet/main.go`), a small Go program built on Tailscale's `tsnet` package (Tailscale 1.106.3, pinned in `go.mod`). It's inside the Mac app (`Sidelight.app/Contents/MacOS/sidelight-tailnet`, signed before the app) and inside the Linux AppImage; on Windows it sits beside `Sidelight.exe`, from the installer and the portable zip alike. Sidelight runs it only while the switch is on: at launch when the switch was left on, and as soon as it's turned on. Turning the switch off stops it.

| Tailscale in Sidelight | For | Against |
|---|---|---|
| `tsnet` in a helper program (used) | Tailscale's main code, the same as its apps: direct connections through home routers at the networks' own speed; its status gives the login link, key expiry and the account's devices | A second program to ship and start, about 20 MB |
| `tailscale-rs` (Tailscale's Rust library) inside Sidelight | Rust, nothing extra to ship; worked in a prototype | Relays only (0.1 to 0.3 MB/s measured); marked unstable and insecure until an outside audit, and needs `TS_RS_EXPERIMENT=this_is_unstable_software`; no list of the account's devices; no Intel Mac |
| `libtailscale` (the Go code as a C library) | Mature and fast | Hands connections over with Unix-only calls (`syscall.Socketpair`, `syscall.UnixRights`), so it doesn't build for Windows |
| Tailscale's own `tailscaled`, bundled | Mature and fast | Made to run as a system service: more to start, configure and stop |

How Sidelight and the helper talk (`apps/sidelight/src/remote/tailnet.rs`):

1. `TailnetProcess::start()` runs `sidelight-tailnet --state <data folder>/tailscale --hostname sidelight-<computer name>` with its standard input, output and error as pipes, and no console window on Windows.
2. The helper starts a tsnet node and its loopback server (`tsnet.Server.Loopback()`), which listens on 127.0.0.1 only and serves a SOCKS5 proxy onto the tailnet and Tailscale's LocalAPI. tsnet makes a random password for each at every start. The helper writes one JSON line to its standard output, `{"addr": ..., "proxy_cred": ..., "localapi_cred": ...}`, and nothing else.
3. Sidelight reads `/localapi/v0/status` (`TailnetHandle::status()`, `parse_status()`): the `BackendState`, the `AuthURL` while a sign-in waits, this node's key expiry, and each device on the account with its name, system, addresses, whether it is online, its key expiry, and whether the connection to it is direct (`CurAddr` set) or through a relay. Signing in again and signing out are `POST`s to `login-interactive` and `logout`.
4. Connections to a phone go through the proxy (`TailnetHandle::connect()`, with `tokio-socks`). What comes back is a plain Tokio TCP stream, which idevice uses like any other.
5. The helper runs until its standard input closes. When Sidelight quits, crashes or is killed, the operating system closes that pipe and the helper ends. Dropping `TailnetProcess` closes the pipe, and kills the helper if it is still there 2 s later.

The helper is a separate process rather than a library for two reasons: the Go code can't be linked into Sidelight on Windows (see `libtailscale` above), and a process boundary keeps Go's runtime, threads and TLS stack out of Sidelight, so the two can't clash. The passwords keep other programs and other users on the computer from using the proxy or reading the status. They travel over the pipe only and are never written to disk or to the log.

The rest of its life cycle:

- A lock file in the state folder (`helper.lock`: `flock` on macOS and Linux, `LockFileEx` on Windows) stops two helpers using one folder. If a start finds it held ("state folder in use"), it is retried for up to 10 s while the old helper exits.
- `helper_step()` (`apps/sidelight/src/remote/mod.rs`) starts the helper again when it has died, or when it has left 3 status requests in a row unanswered, but never more often than every 20 s. Starting happens outside the shared lock, so Settings doesn't freeze while a helper starts.
- A pass that runs while the helper is still connecting waits up to 15 s for it to leave `Starting` (`still_starting()`). Without the wait, the first pass after Sidelight opened ran in the same second as the helper's start and gave up until the next pass, 3 minutes later.
- The HTTP client keeps no idle connections (`pool_max_idle_per_host(0)`). Each request runs on whichever Tokio runtime makes it, and a connection kept from a runtime that had gone idle hung the next request for the whole 10 s timeout.
- Before the first sign-in, Go writes empty lists and maps in the status as `null`; `null_as_default` reads them as empty. Without it, Settings showed "Not working" and no QR code until a sign-in that couldn't start.

Left out of the helper at build time (the `TAGS` line in `tools/sidelight-tailnet/build.sh`, which the release workflow also reads): log upload, network flow logs, device posture (which reads serial numbers), the list of listening ports, self-update, SSH, Taildrop, the web client, Drive, packet capture, TPM and the peer API. The peer API had to be removed: in userspace mode it listened on a TCP port on every network the computer was on, and with `ts_omit_peerapiserver` `lsof` shows no listening port left. `envknob.SetNoLogsNoSupport()` also turns log upload off at run time. Watched for two minutes at a time, the helper contacted only Tailscale's coordination server before sign-in, and that server and one relay (DERP) server once signed in. The binary holds no address of Tailscale's log server.

Built with `CGO_ENABLED=0`, `-trimpath` and `-ldflags "-s -w"`, the helper comes to about 20 MB for Apple silicon and about 22 MB each for Windows and Linux on x86_64.

### The prototype, and three faults joining idevice to Tailscale

The route was first proven with `tailscale-rs` built into a test program. Three faults had to be fixed there, and each shaped the helper's design:

1. rustls panicked at the first connection ("Could not automatically determine the process-level CryptoProvider"): idevice brings rustls's `ring` engine and tailscale-rs brings `aws-lc`, so neither is the default. Installing `ring`'s provider first fixed it. With the helper in its own process, the two never meet.
2. The first connection after start-up was reset when it was made before tailscale-rs had picked its relay server. Trying again after 1.5 s fixed it. Sidelight now waits for the helper's `BackendState` to be `Running` before connecting.
3. tailscale-rs's `TcpStream::poll_write` isn't cancel-safe. While a write is pending it keeps the first buffer it was given; called again with a different buffer, it sends the old one and reports the new one as sent. jktcp's adapter cancels writes inside `select!`, so data went missing: the tunnel came up, then its first connection stalled, and a packet capture showed the iPad resending its SYN-ACK while the computer's data was never acknowledged. Handing idevice one end of a 256 KiB `tokio::io::duplex` and copying between its other end and the Tailscale stream with `tokio::io::copy_bidirectional`, which always retries the same bytes, fixed it. Through the helper, idevice gets a plain Tokio TCP stream, which doesn't have the problem.

With those fixes the prototype installed a profile on an iPad Air on another phone's hotspot, where the computer couldn't otherwise reach it, in 4.6 s from a cold start. Every packet went through Tailscale's relays at 0.1 to 0.3 MB/s, though: fine for a profile, slow for a re-sign. That is why the shipped design runs Tailscale's Go code, which connects directly where it can.

### The tunnel: jktcp 0.1.8 and 4,000-byte packets

Inside Apple's tunnel, idevice runs its own userspace TCP, the `jktcp` crate. Two faults made it hang on anything but small messages. They were found on the home network through CoreDeviceProxy, the same tunnel opened over usbmuxd, which reaches the same services:

| jktcp and packet size | Result |
|---|---|
| 0.1.2, idevice's packet size | Sends one packet, then waits for its acknowledgement. Writes of 16 KB or more hung, and the time limit around them never fired; 4 KB writes crawled at 0.5 MB/s. |
| 0.1.8, idevice's packet size (15,940 bytes: the link size minus 60) | Keeps up to 1 MiB in flight, but large writes timed out: a packet capture showed the iPad stops acknowledging packets of that size. |
| 0.1.8, 4,000-byte packets | 50 MB sent over AFC at 11.3 MB/s; a profile installed in 0.31 s. |

Packet sizes from 1,220 to 8,000 bytes all worked. Sidelight pins `jktcp` at 0.1.8 (idevice's pinned revision builds with it unchanged) and sets `TUNNEL_MSS` (4,000, `crates/sidelight_utils/src/remote.rs`) on every tunnel it opens, including the one Install Pairing opens to make a pairing file. Over the internet, at 30 to 80 ms per round trip, 0.1.2's one-packet-at-a-time sending would be far slower still. The capture came from jktcp's own `pcap()` handle, which `tcpdump -r` reads without administrator rights.

### Setting up each phone: the pairing

The remote pairing is the same file that Install Pairing makes in Settings' Pairing files section when "Give apps the newer pairing file" is on: `plume_<udid>.plist` in the data folder (`Device::ensure_remote_pairing()`, `get_rsd_pairing_file()` in `crates/sidelight_utils/src/device.rs`). Sidelight opens CoreDeviceProxy over usbmuxd, finds the untrusted tunnel service, and pairs with a new identity; the phone asks "Trust This Computer?". An existing file is shown to the phone first, which asks nothing on it, and reused, so a phone already paired there needs no new Trust. Only when the phone itself refuses it (one erased since does), or the file is damaged, does Sidelight pair again; the old file stays until the new one takes its place, and stays too when the phone doesn't answer.

`pair_phone()` (`apps/sidelight/src/remote/setup.rs`) runs only with the switch on, only for a phone in the Auto Refresh list, and only when:

- the user turns the switch on: every such phone plugged in or on the same Wi-Fi at that moment (`pair_connected()`);
- an install with Auto Refresh ticked finishes;
- the phone is plugged in by cable.

It never runs at launch (`Switched::AtLaunch`, whose `pairs_phones()` is false), nor because a phone joined the Wi-Fi: at those times nobody is likely to be holding the phone, and a Trust box nobody answers blocks the next attempt for a while. One attempt runs per phone at a time, with 3 minutes to answer. When the phone has no pairing file yet, or refuses the one there is, the Trust notice is shown first; otherwise the file is reused without asking. On "Don't Trust", or no answer, it waits for the next of those events, and Settings stops showing "Unlock it and tap Trust".

Once paired, Sidelight reads the phone's model (`ProductType`, such as `iPad14,8`) and saves its Tailscale name.

Pairing files are made readable only by their owner (0600) when made, whenever they are used, and, for every `plume_*.plist` in the data folder, when the switch is turned on. Install Pairing and Apple's own tools can write them readable by every user of the computer.

### Finding the phone in the tailnet

iOS hides the name the phone was given in its settings, and every iPhone and iPad reports `localhost` as its host name, so Tailscale names it after its model: `ipad148` for `iPad14,8`, `iphone183` for `iPhone18,3`, then `ipad148-1`, `ipad148-2` for more of the same model on one account. `tailscale_name()` makes the same name from `ProductType`. In the status, a device's name is the first part of its `DNSName` (`<phone>.<tailnet>.ts.net`).

`locate_and_open()` tries, in order: the address the phone was last reached at; a name or address typed in Settings; then the account's iOS devices named after the model, or for an Apple TV its tvOS devices, online ones first (`candidates()`, `could_be()`). The right one is the one whose RemotePairing service accepts this phone's pairing file. Its address is saved and tried first from then on; a device's Tailscale address stays the same when the phone is renamed or changes network.

A refusal counts as "this phone has forgotten the pairing" only when it comes from a device that has to be this phone (`forgotten()`): its saved address, or the only device on the account named after its model. Anywhere else it may be another phone of the same model, and the next candidate is tried. When the pairing has been forgotten, its file goes to the Bin (it isn't deleted), one notice asks for the cable, Settings shows "Plug it in once to set it up", and later passes leave the phone alone until it is paired again. An Apple TV's pairing file is never binned, as it is also its only way in on the home Wi-Fi; `paired()` skips the TV until it is paired again.

When no device answers, Settings shows "Not found on your Tailscale" and the name box. The names offered leave out devices already found to be another phone in the list. What is typed or picked is saved in `RemoteLink.typed_name` and tried first, like a found name; a `100.x.y.z` address works too.

### Reaching the phone

`remote::reach::reach()` and `crates/sidelight_utils/src/remote.rs`:

1. The port. The RemotePairing service is usually on port 49152, but it can move to a higher port when the service restarts. `find_door()` tries the port that answered last time, then 49152 to 49215, 8 at a time so Tailscale's relay doesn't drop a burst. A phone that refuses some of those is there with its service elsewhere (56044 on one iPhone, 31 December 2026), so every port up to 65535 is tried too, 64 at a time. Each gets 3 s, and the search a minute. Each attempt is a probe (`knock()`): the opening of pair-verify with a temporary identity, which needs no pairing and stores nothing on the phone.
2. The tunnel. `open_tunnel()` runs pair-verify with the saved pairing file, asks the phone for a tunnel port, opens Apple's TLS-PSK tunnel (`connect_tls_psk_tunnel_native`) with the key from pair-verify, starts jktcp inside it with 4,000-byte packets, and reads the service list (`RsdHandshake`), all within 30 s. A refusal at pair-verify becomes `Error::PairingRefused`.
3. The device link. The result is a `Device` with `tunnel` set and no usbmuxd connection. `Device::link()` gives a `DeviceLink` (`crates/sidelight_utils/src/link.rs`), which opens misagent, installation_proxy and AFC through usbmuxd as before (on Linux, straight to a phone Sidelight found on Wi-Fi) or, with a tunnel, through the tunnel's service list with idevice's `connect_rsd`. `install_profile()`, `installed_version()`, `installed_keychain()` and the update install all take the link, so a renewal runs the same code by either route. The tunnel lasts one refresh pass, as its adapter runs on the checker's runtime.

CoreDevice's own app list (`appservice`) fails over the tunnel ("XPC response missing CoreDevice.output"); installation_proxy does the same job.

### In the refresh checker

- Route order (`route()`, `apps/sidelight/src/refresh.rs`): the cable, then the same Wi-Fi; then, with the switch on and a pairing file for the phone, Tailscale. With the phone and the computer on one network, usbmuxd lists the phone and Tailscale is never asked.
- Time limits: new profiles through Tailscale may take 5 minutes; a renewal that signs the app again, 30 minutes.
- How much may be sent: what a re-sign has to send (only the changed files when the update record matches, otherwise the whole app; `Info.plist` always counts, `changes_size()`) may be at most 100 MB over a relayed connection, about 10 to 15 minutes through the relays, and 1 GB over a direct one (`send_limit()`). A bigger send is refused before anything is sent: the app is put on a list of apps waiting for the cable or the same Wi-Fi, the notice "<app> needs a full install: plug <phone> in or bring it home." is shown, and the app isn't tried through Tailscale again until it has been reached locally.
- A phone that can't be reached is not a failed refresh: no retry wait starts, and it is probed again at the next pass, 3 minutes later. The running-out warning, from 2 days before, gives the advice "Join any Wi-Fi with Tailscale on, or plug it in."
- One reach at a time: `begin_reach()` claims a phone while a pass or "Check now" reaches it, so the two never send it two pair-verifies at once.
- "Check now" (`check_now()`) reaches every phone in the Auto Refresh list at once through Tailscale, even one on the computer's own Wi-Fi, 30 s each, and saves where each was found.
- Renewed by another computer: before a profiles-only renewal, the phone's own profiles are read through the same link, and if another computer has already renewed the app, only the schedule moves. Each computer needs its own Trust on each phone.
- The " · away" mark in the menu is set when a pass reaches the phone through Tailscale and cleared when a renewal reaches it over the cable or the same Wi-Fi.

### Keeping the computer awake

A sleeping computer renews nothing. With the switch on and the computer on mains power, Sidelight keeps it from idle sleep while any app is due and can still be renewed from here: its phone is paired, it hasn't run out, and it isn't waiting for the cable (`keeps_awake()`; `apps/sidelight/src/awake.rs`). On a Mac this is a power assertion, `PreventUserIdleSystemSleep`, named "Sidelight is renewing apps", which `pmset -g assertions` lists. On Windows it is `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` on a thread of its own. On Linux, on GNOME and KDE, it is the desktop portal's suspend hold (`org.freedesktop.portal.Inhibit`), which turns off their automatic suspend, and on other desktops, or while the portal doesn't answer (it moves to the portal once it does), a systemd sleep lock (`systemd-inhibit --what=idle:sleep`), which can also make a Suspend chosen by hand ask for an administrator's password while it lasts (GNOME does; and KDE would keep the screen on for it, which is why GNOME and KDE use the portal). None needs administrator rights. The display may still turn off, and closing a laptop's lid still puts it to sleep.

The decision is made again after every pass, so the computer is allowed to sleep again once nothing is due or it goes on battery. Usually it is kept awake for a few minutes every few days; for a phone that can't be reached, it lasts 3 days at most: from the day an app is due until it runs out, or from the moment a new certificate leaves an app to be signed again.

### The reminder on the phone (Mac only)

If the computer is off, or the phone stays out of reach, the warnings on the computer go unseen. On a Mac, Sidelight also keeps a reminder in the Reminders app, which iCloud carries to the phone (`apps/sidelight/src/reminders.rs`, EventKit through the `objc2-event-kit` crate):

- one reminder per app per phone, in a Reminders list named "Sidelight" in iCloud (made if missing), titled "Refresh <app> on <phone>", with the notes "Join Wi-Fi with Tailscale on, or plug it into the computer.";
- due, with an alert, 2 days before the app stops opening, moved earlier into the daytime (09:00 to 21:00, the computer's time) when that falls at night (`alert_time()`);
- moved to the new date after every renewal, by any route, so it goes off only once renewals have stopped, even if the computer has been switched off since; one that was marked as completed or deleted is recreated at the next renewal;
- removed by Stop Auto Refresh, or by unticking "Also remind me in the Reminders app".

Reminders are made only while the switch and the tick-box are both on. With the switch off, ones made earlier are still moved after renewals, so none goes off for an app that was renewed (`reminder_step()`). macOS's question about Reminders is asked only when someone is at the computer: when the switch is turned on or the tick-box ticked. The checker never asks, and gives Reminders 30 s at most. Sidelight finds its reminder again by its title in any of its 15 languages (`is_for()`), so two Macs on one iCloud account share one reminder and no technical key shows in it. When Reminders access is withdrawn, or the Mac's Reminders aren't kept in iCloud, Sidelight says once that it can't reach Reminders and leaves them alone. The app's `Info.plist` carries `NSRemindersFullAccessUsageDescription`, and the signed Mac app carries the Reminders entitlement the hardened runtime requires.

### Tailscale keys, switching off, signing out

- Tailscale sign-ins run out (180 days by default; key expiry can be turned off per device in Tailscale's admin console). From 14 days before, Settings shows "Sign-in ends <date>" and "Sign in again" for this computer, and "Open Tailscale on it by <date>" under a phone, and a notice is shown once a day for each (`notice_keys()`, after every pass). Signing in again keeps every phone's set-up.
- Switching off stops the helper and the attempts through Tailscale. Pairing files, saved addresses and reminders stay, so switching on again needs no new QR code and no new Trust. Auto Refresh over the cable and the same Wi-Fi carries on as if the switch had never been on.
- Sign out logs the node out through the LocalAPI, stops the helper, moves the `tailscale` state folder to the Bin, and, while the switch is still on, starts a fresh helper, so a new QR code shows about 2 s later. Pairing files and saved addresses stay. The computer stays listed on the Tailscale account, offline, until it is removed in Tailscale's admin console, as Tailscale gives a program no way to remove its own entry; the next sign-in gets a name ending in "-1". Phones are found by their own names, so nothing breaks.

## Security and privacy

- A renewal's traffic is inside Apple's TLS-PSK tunnel, keyed by the pairing, inside Tailscale's encrypted network. A flaw in either layer alone would not expose it.
- The helper's proxy and status listen on 127.0.0.1 only, and need passwords made at each start and handed to Sidelight over a pipe. The peer API is compiled out, so on its own the helper opens no port on any network and nothing on the tailnet can connect to it. While Install from your phone is on, it also serves that page on its tailnet address, port 80, to your own devices only ([Security and privacy](install-from-your-phone.md#security-and-privacy)).
- Log upload, flow logs and device posture are compiled out; the helper talks only to Tailscale's coordination and relay servers.
- No passwords pass through Sidelight: Tailscale's sign-in happens on Tailscale's own web page, reached through the QR code, and the Apple ID sign-in is Sidelight's existing one.
- On macOS and Linux, only their owner can read the pairing files and the helper's state folder (`tailscale/`, 0700, its files 0600); on Windows both live in the user's own `AppData`.
- A "Trust This Computer?" box appears only after someone at the computer turned the switch on, installed an app or plugged the phone in. Sidelight never pairs a phone at launch.

### Nothing personal in the logs

The Tailscale login link, the helper's two passwords and the Tailscale account's email address are never written to Sidelight's log:

- The helper replaces links and email addresses in anything it prints (`redact()`, checked by the Go test `TestRedactHidesLinksAndEmails`). Its own log lines are off unless `SIDELIGHT_TAILNET_DEBUG=1` is set, and redacted even then.
- Sidelight's status reader doesn't keep the account's email. `TailnetStatus` and `TailnetHandle` print without the link and the passwords (`debug_print_hides_secrets`), and the log records only the state Settings shows, such as "NeedsLogin, with a sign-in link".
- A failure to open the browser is logged without its error, which would hold the link.

In testing, 1,100 lines of log held no login link, and a set-up from scratch left neither a link nor an email address in the log.

## Limits and known issues

- The phone must be joined to a Wi-Fi network. A phone that spends a whole week on mobile data alone can't be renewed this way.
- iOS runs one VPN at a time: turning on another VPN app switches Tailscale off until it is switched back on. Not tested.
- A locked phone on another phone's Personal Hotspot drops off the hotspot within about a minute and comes back when unlocked. On ordinary Wi-Fi a locked phone stays joined, and it was renewed while locked.
- A re-sign sends at most 100 MB through Tailscale's relays and 1 GB over a direct connection; anything bigger waits for the cable or the same Wi-Fi. Direct or relayed is read from the status before the tunnel opens, so the 100 MB limit can apply to a connection that would have turned direct.
- The menu's "Refresh Now" uses only the cable or the same Wi-Fi.
- On Windows the helper has to be in the same folder as Sidelight's program, as the installer and the portable zip leave it; a portable `.exe` on its own can't start it. A Linux copy you built yourself needs `sidelight-tailnet` in its folder for the same reason.
- When the helper can't start, Settings says only "Sidelight's Tailscale helper isn't running"; the reason is in the log.
- idevice reports every pair-verify refusal the same way, so a refusal that would have passed on a second try is treated as a forgotten pairing and costs one plug-in by cable. The same goes for a refusal from another phone of the same model that is the only one on the account while this phone is off Tailscale.
- The " · away" mark isn't cleared when the phone comes home with nothing due.
- idevice logs "Body length is 24676, but received bytes is 16374" on every tunnel: the service list's reply arrives in more than one piece. All 84 services are read, so it is harmless.
- Sidelight makes its changes to `accounts.json` one at a time (`AccountStore::change`) and replaces the file whole, but `sidelight-cli` is another program: a change of its own at the very same moment can still undo one of Sidelight's.
- Not tested: a free Apple ID's profile through the tunnel (the tests used a paid developer team), and another VPN on the phone.

## How it was tested

### Unit tests

`cargo test -p sidelight -p sidelight_store -p sidelight_utils`, with no device or network:

- The port search (`crates/sidelight_utils/src/remote.rs`): `door_ports_without_a_stored_door`, `door_ports_try_the_stored_door_first`, `find_door_takes_first_open`, `find_door_none` (on paused time, with the 30 s limit), and `knock_answers_only_to_a_real_hello`, which plays back the iPad's recorded answer to the probe (`testdata/rp-hello-reply.bin`).
- The status reader (`remote/tailnet.rs`): `parse_status_reads_fixture` (`testdata/status.json`), `parse_status_needs_login`, `parse_status_reads_nulls_before_sign_in`, `status_from_a_second_runtime_while_the_first_is_idle`, `debug_print_hides_secrets`.
- Finding the phone (`remote/setup.rs`): `tailscale_names`, `candidates_by_model_name`, `candidates_by_typed_address`, `candidates_by_typed_name`, `a_refusal_means_forgotten_only_where_the_phone_must_be`, `pairing_files_are_made_owner_only`, `a_pairing_not_made_stops_asking_for_trust`.
- The helper and the switch (`remote/mod.rs`): `the_helper_is_started_again_but_never_in_a_loop`, `only_the_switch_asks_phones_to_trust_never_a_launch`, `one_reach_of_a_phone_at_a_time`, `notices_wait_a_day`, `the_bin_never_asks_finder` (the Bin is reached through `NSFileManager`, so macOS never asks to control Finder), `node_names`, `phone_lines`, `last_reached_wording`.
- Reaching (`remote/reach.rs`): `waits_only_while_tailscale_is_starting`, `send_limits`, `renewed_elsewhere`, `advice_lines`.
- Settings (`screen/remote.rs`): the Tailscale line, the phone lines, keys running out, how often it polls, the names offered, the QR picture and dates in each language.
- The checker (`refresh.rs`): `route()`, `reminder_step()` and `keeps_awake()`; `awake.rs`: `holds_only_when_on_due_and_on_mains`; `reminders.rs`: `alert_times`, `titles_are_short_and_found_in_any_language`; `update.rs`: `only_what_changed_counts_towards_the_limit`.
- The settings file (`crates/sidelight_store/src/store.rs`): `old_file_loads` (a file written by Impactor), `older_reader_reads_new_file` (the older types read a file with the new fields), `new_file_round_trips`, `fresh_store_reminds_on_phone`.

`go test` in `tools/sidelight-tailnet` runs `TestRedactHidesLinksAndEmails`.

Two tests use the real thing and are marked `#[ignore]`:

- `helper_process_restarts_and_stops` (`remote/mod.rs`) runs the real helper: it is started by the switch, killed with `kill -9` and started again once 20 s have passed, gone when the switch is turned off, and started twice in a row in place of a helper killed a moment before. It needs a test build and a scratch data folder, and takes about 21 s:

  ```
  SIDELIGHT_TEST_SWITCHES=1 SIDELIGHT_TAILNET_HELPER=<built helper> XDG_CONFIG_HOME=<scratch folder> SIDELIGHT_TEST_DEVICES=1 \
    cargo test -p sidelight helper_process -- --ignored --test-threads=1
  ```

- `holds_and_lets_go` (`awake.rs`, Mac) takes the real power assertion, checks that `pmset -g assertions` lists it, and that it is gone once released: `cargo test -p sidelight awake -- --ignored --nocapture`.

### Measured

An iPad Air on iOS 27.2.1, a Mac with Apple silicon, a paid developer team. Times count from the test program's start, Tailscale's own start included.

| Route | Profile installed | Files sent |
|---|---|---|
| Home Wi-Fi, by the iPad's local address, no Tailscale | 0.21 s | 14.9 MB/s |
| `tailscale-rs` prototype, iPad on the home Wi-Fi (relayed) | 3.9 s | 0.3 MB/s |
| `tailscale-rs` prototype, iPad on another phone's hotspot (relayed) | 4.6 s | 0.1 MB/s |
| The helper, iPad on the home Wi-Fi (direct) | 0.46 s cold, then 0.21 to 0.24 s | 12.7 MB/s |

Sidelight's own code (`DeviceLink`) through the helper, the iPad on the home Wi-Fi, with a small test app of 9 files (115,018 bytes): the port was found in 0.12 to 1.0 s, the tunnel opened 0.3 s later, and a profile was installed 0.48 s from the start. After one file was changed and the app signed again, 5 of the 9 files were sent (115,003 bytes: the executable, `Info.plist`, `CodeResources`, the profile and the changed file), finishing 2.8 s from the start. With a send limit of 1,000 bytes and no update record, the install stopped with "The whole app (115018 bytes) would have to be sent" before anything was sent; the phone's `PublicStaging` folder was empty before and after.

With the iPad locked, on the home network, the service answered (`allowsIncomingTunnelConnections` true), pair-verify passed, the tunnel came up and misagent accepted a profile in 0.27 s in all; the iPad stayed locked. On the home network the service answers in 0.03 s, and refuses new pairings. Inside the tunnel the iPad lists 84 services and gives all of its 59 profiles in 1.1 s.

### By hand, in the built app

A test build on a Mac with Apple silicon, with its own data folder (`XDG_CONFIG_HOME`), the iPad Air on iOS 27.2.1, a small test app and a paid developer team. The switch was driven by `SIDELIGHT_TEST_COMMANDS`; the Tailscale sign-in and the Trust tap were done on the devices. To be "away", the iPad joined another phone's Personal Hotspot, where the Mac's own device list no longer showed it and its home address stopped answering.

- **Set-up from scratch, phone on the cable:** the iPad was paired 11 s after the switch went on, with one Trust tap, and its pairing file was 0600. Tailscale signed in by QR code within a minute, and the iPad was reached through a relay on port 49152. The log held no login link and no email.
- **Switch on:** the QR code appeared 2 s after the switch ("Not signed in" shows for those 2 s, until the helper's first status has a link). Once signed in, the helper was running within 2 s.
- **Switch off:** the helper stopped; the pairing and the saved address were kept.
- **Switch on again:** the helper was running in 2 s, with no new QR code and no new Trust.
- **Check now:** reached the iPad in 1 s through Tailscale.
- **A renewal from another network:** with the app made due and its profile first removed from the iPad, Sidelight opened, started the helper, reached the iPad 6 s later through a relay, installed the new profile and moved the next renewal a year later: 16 s from opening to renewed.
- **Same Wi-Fi:** with the Mac and the iPad on one network, the renewal took the local route (8 s) and never asked Tailscale.
- **Locked, through Tailscale:** with the iPad locked on the home Wi-Fi and the Mac on another network, Sidelight got a direct connection (Tailscale's ping 43 ms) and renewed the app in 11 s without the iPad ever being unlocked.
- **The app gone from the iPad:** the kept copy was signed again and the whole app sent through a relay: 22 s from opening to installed.
- **Over 100 MB through a relay:** a 120 MB copy was signed, then refused before sending, with the "needs a full install" notice.
- **A pairing the phone refuses** (a fake pairing file): the file was moved to the Bin, one notice was shown, and Settings said "Plug it in once to set it up". The next pass tried nothing and stayed quiet.
- **Tailscale off on the iPad:** the pass gave up after 25 s. With 3 days left there was no notice; with 36 hours left, the notice said "... stops opening in 35 hours. Join any Wi-Fi with Tailscale on, or plug it in."
- **Already renewed:** a pass that found a newer profile on the iPad only moved the schedule, through Tailscale.
- **The iPad restarted:** "Check now" reached it; its service stayed on 49152.
- **Sign out:** the old state folder went to the Bin, a new one was made (0700), and a new QR code appeared 2 s later.
- **Keeping awake:** with an app due and the iPad out of reach (Aeroplane Mode), `pmset -g assertions` listed "Sidelight is renewing apps" after the first pass. On battery, and once the app was no longer due, the assertion was released at the next pass. With Wi-Fi back on, the next pass reached the iPad through Tailscale in 3 s.
- **Reminders:** there was no question at launch, and turning the switch on asked macOS once. The reminder reached an iPhone through iCloud. With the switch off, no reminder was made and nothing was asked.
- **The helper's lifecycle:** it started 0.5 to 2.25 s after Sidelight. With Sidelight killed (`kill -9` or `kill -TERM`), it was gone within 100 ms; in the signed Mac app, it was gone within 3 s of quitting.
- **Windows, from scratch** (installed with the installer, a fresh data folder): Tailscale signed in by QR code and was running 20 s after the scan. The test app was installed by cable with Auto Refresh ticked; Sidelight then asked for Trust and the iPad was paired 20 s later. No Windows Firewall prompt appeared at any point. With the iPad on another network, Sidelight reached it through a relay 5 to 7 s after opening and renewed the app in 15 s. The helper ran from the install folder, kept its state in the user's own data folder, and was gone within 10 s of Sidelight stopping.

### Test-only switches

These work only in builds made with `SIDELIGHT_TEST_SWITCHES` set at compile time (`SIDELIGHT_TEST_SWITCHES=1 cargo build -p sidelight`); release builds don't have them.

- `SIDELIGHT_TAILNET_HELPER=<path>`: use this helper rather than the one beside Sidelight.
- `SIDELIGHT_TEST_COMMANDS=<file>`: each new line added to the file does what the matching control in Settings does: `settings` (open Settings), `on`, `off`, `check`, `sign-out`; `end` scrolls Settings to its end; `notice <words>` sends a notice as a key warning does. (The full list is in `screen/mod.rs`, `test_commands`.)
- `SIDELIGHT_PREVIEW_REMOTE=<kind>`: opens Settings with fake Tailscale states and two fake phones, without starting a helper: `qr`, `signed-in`, `name-box`, `not-signed-in`, `away` or `broken`; `live` shows the real state instead. With `SIDELIGHT_PREVIEW_SHOT=<file>` the window is saved as a PPM picture and Sidelight quits; `SIDELIGHT_PREVIEW_TOP` keeps Settings at its top, and `SIDELIGHT_PREVIEW_WAIT=<ms>` waits longer before the picture.

In any build, `SIDELIGHT_TAILNET_DEBUG=1` makes the helper write its own redacted log lines, which Sidelight copies into its log when the helper ends.

## Building the helper

`tools/sidelight-tailnet/build.sh` builds it into `tools/sidelight-tailnet/build/` with Go (`$GO`, or `go` on the `PATH`; the version in `go.mod`):

```
tools/sidelight-tailnet/build.sh mac             # Apple silicon
tools/sidelight-tailnet/build.sh mac-universal   # Apple silicon and Intel in one file
tools/sidelight-tailnet/build.sh windows         # Windows x86_64 (also windows-x86, windows-arm64)
tools/sidelight-tailnet/build.sh linux           # Linux x86_64 (linux-arm64 for 64-bit Arm)
tools/sidelight-tailnet/build.sh all             # mac and windows
```

`make macos BUNDLE=1` builds it, puts it in the app and signs it, then signs the app (with `SIGN_IDENTITY`, under the hardened runtime and with the Reminders entitlement; ad hoc without one) and checks the result with `codesign --verify --deep --strict`. `make windows` builds it next to Sidelight and into the installer, and `make linux` next to Sidelight and into the AppImage. The release workflow builds it for Windows x86_64, x86 and ARM64 (the installers and portable zips), for the Mac's universal app (signed before the app) and for the Linux AppImage. With `-trimpath`, a Windows helper built on Windows matches, byte for byte, one cross-built on a Mac from the same commit.

## Code map

- `apps/sidelight/src/remote/mod.rs`: the switch (`apply_switch()`), the helper's lifecycle (`handle()`, `helper_step()`), each phone's state (`PhoneState`, `Hub`), "Check now", sign-out, key notices, the computer's Tailscale name.
- `apps/sidelight/src/remote/tailnet.rs`: starting the helper and talking to it (`TailnetProcess`, `TailnetHandle`), reading its status.
- `apps/sidelight/src/remote/setup.rs`: pairing a phone, its Tailscale name, finding it (`candidates()`, `locate_and_open()`, `forgotten()`), pairing files readable only by their owner.
- `apps/sidelight/src/remote/reach.rs`: how the checker connects to a phone (`reach()`), `send_limit()`, the advice lines, "renewed elsewhere".
- `apps/sidelight/src/screen/remote.rs`: the Settings section and the QR code.
- `apps/sidelight/src/refresh.rs`: where the checker uses all of this (`route()`, time limits, apps waiting for home, keeping awake, moving reminders).
- `apps/sidelight/src/awake.rs`: keeping the computer awake.
- `apps/sidelight/src/reminders.rs`: the reminder on the phone.
- `crates/sidelight_utils/src/remote.rs`: the port search, the tunnel, `TUNNEL_MSS`.
- `crates/sidelight_utils/src/link.rs`: `DeviceLink`, a single interface to a phone's services over usbmuxd (on Linux, straight over Wi-Fi for a phone Sidelight found there) or the tunnel.
- `crates/sidelight_utils/src/device.rs`: `ensure_remote_pairing()`, `product_type()`, and the services that take the link.
- `crates/sidelight_store/src/refresh.rs`: `RemoteLink`, what is saved per phone (its address, name, port, when it was last reached, a typed name).
- `tools/sidelight-tailnet/`: the helper (`main.go`, `lock_unix.go`, `lock_windows.go`, `main_test.go`, `build.sh`).
