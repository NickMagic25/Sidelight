# Apps and Profiles

Apps and Profiles shows what is on an iPhone, iPad or Apple TV: its details, every app you've sideloaded on it with how
long each one has left, and the provisioning profiles that let those apps open. From there you can renew an Auto Refresh
app straight away, stop refreshing one, and clear out profiles no app needs any more.

## Opening it

Choose the device in the device menu at the top right, open Settings, and under This device choose Open beside Apps and
Profiles. Reading the device takes a couple of seconds. A locked phone on Wi-Fi may not answer: the page then says it
couldn't read the device, with a Try again button. Unlock the phone, keep it near, and try again.

The page follows the device menu. Choose another device and it shows that one; choose your computer and you go back to
Settings. If the device drops off while the page is open (a phone on Wi-Fi does as it locks), the page keeps what it last
read and says the device isn't connected right now. When the device comes back, the page reads it again by itself.
Remove All waits until then.

## Info

The device's name, model, system version and UDID, whether it's on the cable or on Wi-Fi, and, on an iPhone or iPad,
whether Developer Mode is on. Below that: how many sideloaded apps it has, which one runs out next, and how many profiles
it holds, with how many of them are no longer needed.

## Apps

Every app you've sideloaded, which means every app not signed by Apple: App Store and TestFlight apps aren't listed.
Each row shows the app's icon, name, bundle ID and version, and how long until it stops opening. That is the date the
latest profile that fits the app runs out (a profile for its own App ID counts before a wildcard one). It says "Ran out"
in red once that date has passed, and turns amber with under 2 days left. If add-ons were left out when Sidelight
installed the app, a line says how many ([Add-ons](add-ons.md)).

Above them, **App Updates** lists the device's apps that update from GitHub or a source, if it has any: where each one's
updates stand, and a **Check Now** button. [App Updates](app-updates.md#what-it-says) explains each line.

Apps on [Auto Refresh](auto-refresh.md) come next, in their own group. Each has a "…" menu:

- **Refresh** renews the app now, as the menu bar's Refresh Now does. When it ends, the page reads the device again, so
  the days left are up to date.
- **Stop Auto Refresh** stops renewing the app and deletes the copy Sidelight kept for it. The app stays on the device
  until its profile runs out.
- **Transfer to Server…** hands the app over to your server, with its data. It's there only while Sidelight is
  [linked to one](link-to-a-server.md#transfer-an-app-to-the-server), and also for an app that only App Updates follows.

The other apps are under Other apps. In each group, apps that have run out come first, then the soonest to run out. A
device with no Auto Refresh apps shows one group, Sideloaded apps.

## Profiles

**In use** lists the profiles an app may still need, the soonest to run out first.

**Expired and replaced** lists the profiles no app needs:

- ones that have run out;
- ones replaced by a newer profile for the same App ID that runs out later and lists every certificate the older one
  does, so any app the older one let open, the newer one lets open too.

Remove All takes these off the device. Profiles in use are never touched, and removing the others changes nothing about
which apps open. If the device stops answering part way through, the page reads it again and shows what's left.

## Limits

- Icons come from the device's Home Screen. An app it gives no icon for shows a plain tile.
- An Apple TV is reached through its Wi-Fi pairing first, which can add a few seconds.
- The page shows what the device holds when it was read. Leave the page and open it again, or press Try again after an
  error, to read it afresh.

## For developers

In a build made with `SIDELIGHT_TEST_SWITCHES` set at compile time, these test commands (`SIDELIGHT_TEST_COMMANDS`) drive
the page: `apps` opens it for the chosen device, `tab info|apps|profiles` switches tabs, `remove-old` presses Remove All,
`end` scrolls to the bottom, and `drop <UDID>` makes a device leave the list and come back 10 seconds later. Preview
boards 21, 22 and 23 (`SIDELIGHT_PREVIEW_BOARD`) show the Info, Apps and Profiles tabs with made-up details;
`SIDELIGHT_PREVIEW_MENU=1` opens the first Auto Refresh app's "…" menu, and `SIDELIGHT_PREVIEW_ICONS` names a folder of
made-up icons.

Where it is in the code:

- `crates/sidelight_utils/src/contents.rs`: reading a device (apps, icons, profiles, model, system, Developer Mode),
  which profiles are old (`Profile::old`), when an app runs out (`runs_out`), and removing profiles.
- `crates/sidelight_utils/src/models.txt`: model names by `ProductType`.
- `apps/sidelight/src/screen/device_view.rs`: the page.
- `apps/sidelight/src/screen/mod.rs`: opening it, reading the device and following the device menu (`open_device_view`,
  `read_device`, `on_device_view`, `settings_device_changed`).
- `apps/sidelight/src/screen/kept_apps.rs`: Refresh (`refresh_now`) and Stop Auto Refresh (`forget`).
