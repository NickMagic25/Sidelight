# Apple TV

Sidelight installs apps on an Apple TV over Wi-Fi. Most Apple TVs have no port for a cable and aren't listed by
Apple's device service on the computer, so Sidelight pairs with the TV itself, the way Xcode does, and installs through
that pairing. One the device service does list is in the device menu already, and needs no code. Auto Refresh renews
the apps it installs there too.

## Using it

1. On the Apple TV, open Settings, then Remotes and Devices, then Remote App and Devices, and stay on that page.
2. In Sidelight, open the device menu and choose **Add an Apple TV…**. Sidelight looks for a TV showing that page on
   the same Wi-Fi as the computer; with more than one, it lists them to choose from.
3. The TV shows a six-digit code. Type it into Sidelight and choose **Pair**.

The TV is then listed in the device menu, marked Wi-Fi, whenever it's on the same network, and is used like a phone:
drop an app, choose Install. Apps built for tvOS are needed (an iPhone app won't install on a TV).

The TV can be asleep: one turned off from its remote still answers on the network, and installs and refreshes reach
it in about a second. It has to stay plugged in to power and on the same Wi-Fi as the computer, or have Tailscale on
(see "Away from the TV"). Settings' This device
has **Forget This Apple TV** for a chosen TV: Sidelight drops its pairing (the file goes to the Bin) and stops listing
it until it's paired again. The TV keeps its own entry for the computer; it can be removed on the TV under Remote App
and Devices.

The command-line tool does the same: `sidelight-cli apple-tv pair` (it asks for the code), `apple-tv list`,
`apple-tv forget <UDID>`; once paired, `sidelight-cli sign --register-and-install --udid <UDID> ...` installs there.

### Away from the TV

With [refresh from anywhere](refresh-from-anywhere.md) on, Auto Refresh and [App Updates](app-updates.md) reach the TV
when it isn't on the computer's network: a laptop taken on a trip, or a TV in another house.

1. On the Apple TV, install the free Tailscale app from the App Store, open it and sign in with the same Tailscale
   account as Sidelight.
2. In Sidelight's Settings, under Refresh from anywhere, press **Check now**. The TV should read "Ready".

The pairing made with the code is the one used, so there is nothing more to set up. New apps and Refresh Now still need
the TV and the computer on the same Wi-Fi.

### From a server

A self-hosted server can look after a TV with every computer off. It can get its pairing in three ways:

- **On the server's web page,** if the server can [find the TV](server-worker.md#pair-an-apple-tv). The pairing is the server's own.
- **From this app,** with **Settings → Home server → Sync Apple TV pairing**. It
  [sends the server a copy](server-worker.md#copy-the-pairing-from-the-desktop-app) of the pairing made with the code. There's no new code, and the TV doesn't have to be on.
- **With a file,** made by `sidelight-cli apple-tv pair --for-server TV.sltv` on macOS or Linux. The pairing is the server's own.

None of these changes Sidelight's own pairing. **A copied pairing is shared,** so removing **Sidelight** on the TV cuts off both. **Forget This Apple TV**
stops only this computer: the server keeps its copy.

## How it works

- **Finding the TV.** On its pairing page the TV advertises `_remotepairing-manual-pairing._tcp` over Bonjour, with
  its name and model in the record (`apple_tv::waiting`). Once paired, it advertises `_remotepairing._tcp` under a
  name that changes; Sidelight knows its own TV by the record's `authTag`, which only a holder of the pairing can
  check (`by_code::find`).
- **Pairing.** Sidelight asks the TV to pair (`setupManualPairing`); the TV shows its code and answers with its SRP
  salt and key, and the code typed in proves the computer to it (`RemotePairingClient` in idevice). The pairing is kept
  as `plume_<UDID>.plist` beside the settings, readable by the owner only, and the TV's name and model in
  `apple-tvs.json` (`apple_tv::pair`, `by_code::tvs`).
- **Reaching it.** The pairing opens an encrypted tunnel to the TV, and its service list (RSD) gives the TV's UDID
  and the ports of the services an install needs: file transfer (AFC), the installer and the profile service
  (`by_code::open`). The tunnel lasts while the work that opened it runs, so the device menu lists a TV without one
  and each install or refresh reaches the TV as it starts (`by_code::ready`). Sidelight looks for paired TVs on the
  network every 15 seconds, and takes one off the menu after two looks in a row miss it.
- **Through Tailscale.** Bonjour doesn't cross Tailscale, so a TV that isn't on the network is looked for among the
  account's Apple TVs (`tvOS` in Tailscale's status, `could_be` in `apps/sidelight/src/remote/setup.rs`), online ones
  first. Each is tried with this TV's pairing, which only the right one accepts, and its address is kept for next time.
  From there the tunnel is the same one.
- **Apple's side.** For an Apple TV, Apple's developer service needs two more fields when a device is registered and
  a profile is made: `DTDK_Platform: tvos` and `subPlatform: tvOS` (`Platform::Tvos`; seen first in SideStore's
  AltSign). Apple then lists the device with `device_class: tvOS`, and the profiles it gives are Apple TV profiles.
  Which one a signing asks for follows the app's own Info.plist (`DTPlatformName`: `appletvos`).
- **One Apple's device service lists** is reached as an iPhone is, with no code and no tunnel of its own. What a device
  is always comes from the device (`DeviceClass` or `ProductType`: `Said` in `sidelight_utils/src/device.rs`), whichever
  way it was found, never from the way it was found. One asleep as it's listed is asked again every 15 seconds
  (`once_it_answers`), and a device showing a pairing code is offered only if it's an Apple TV. Up to 1.3.0 a TV the
  device service lists was taken for an iPhone, so its apps' updates were refused as another kind of device's; apps
  saved so are put right when the TV is next in reach (`remote::known_apple_tv`).
- **Not listed twice.** A TV in reach both ways is shown once. While a TV shows its pairing page, the device service also
  lists it under a made-up number built from its network address; nothing can be installed through that entry, so
  Sidelight leaves it out of the device menu (`device_watch::left_out`). Add an Apple TV shows one row for each TV,
  whatever this computer hears it on, and tries each of its addresses until one answers (`by_code::connect_first`).

## Limits and known issues

- **Same Wi-Fi for new apps.** Away from the TV, only Auto Refresh and App Updates reach it.
- **A pairing the TV refuses is kept.** An iPhone's goes to the Bin when the phone refuses it through Tailscale; an
  Apple TV's is its only way in on the home Wi-Fi too, so Sidelight keeps the file, says "Pair it again from the device
  menu" and stops trying the TV through Tailscale until it's paired again or Check now is pressed.
- **Several Apple TVs.** They're tried one after another, and Check now gives up after 30 seconds, so one that doesn't
  answer can use up the time. Auto Refresh has no such limit, and once a TV is found its address is tried first.
- **Pairing files.** Install Pairing and the app list in Settings' Pairing files use Apple's device service, which
  can't reach most TVs, and no TV app takes a pairing file, so they aren't shown for one.
- **A refused code.** If the TV refuses the code (mistyped, or typed after the TV has moved on), Sidelight says it
  couldn't pair and offers Try again, which asks the TV for a new code.
- **A copy on a server.** Pairing this computer again makes a new pairing for it alone. The server keeps using the one it was sent, for as long as the TV lists it.
- **Two computers' names.** Each pairing adds an entry on the TV; pairing again (after Forget, or from a fresh
  settings folder) adds another.

## How it was tested

Sending a pairing to a server hasn't been tried with a real TV. The rest was tested on an Apple TV 4K (3rd generation, AppleTV14,1) running tvOS 26, from a Mac, December 2026:

- pairing with the code, from the command-line tool and from the app's Add an Apple TV box (one refused code, then a
  new one that paired);
- installing a small tvOS test app, awake and asleep (turned off from the remote): registered as tvOS, an Apple TV
  profile, about 6 to 8 seconds each;
- Auto Refresh: the app kept for refreshing with the TV, and Refresh Now renewing its profile on the TV in 7 seconds;
- through Tailscale with the Mac on a phone's hotspot, where the TV's home address, its name and Bonjour all failed to
  reach it: an install in about 9 seconds and a renewal in about 11, awake and after more than 6 minutes asleep;
- Sidelight finding the TV on the Tailscale account by itself: Check now in 3 seconds, Auto Refresh renewing a due app
  within 10 seconds of Sidelight opening, and a pairing the TV refuses giving one notice, its file kept;
- the app finding a paired TV on the network within 4 seconds of starting;
- tests: `apple_tv` (the list and forgetting, reaching only a TV not reached yet), `device_watch` (a TV on its pairing
  page not listed), the developer-service requests for an Apple TV (`developer_services_for_an_apple_tv`), Apple TV
  profiles for Apple TV apps (`apple_tv_apps_get_apple_tv_profiles`), the pairing box's steps (`tv_pairing`), and
  refresh from anywhere with a TV: finding it on the account (`an_apple_tv_may_be_any_on_the_account_and_only_one_of_those`),
  its lines in Settings (`an_apple_tv_is_listed_in_its_own_words`) and its pairing never binned
  (`an_apple_tvs_pairing_never_goes_to_the_bin`).
