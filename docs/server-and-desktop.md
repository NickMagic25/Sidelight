# What Sidelight can do: server, desktop, or both

There are three ways to use Sidelight. All of them sign apps with the same code.

- **[The server](#the-server):** a Linux machine installs, updates and refreshes apps with every computer switched off. You control it from a web page, or from the desktop app once it's linked.
- **[The desktop app](#the-desktop-app-by-itself):** a Mac, Windows or Linux computer does the same while it's on. It never needs a server.
- **[Both together](#both-together):** each looks after its own apps. The desktop app can also show and use the server, and help set up its devices.

> **The server hasn't been tried with a real device, Apple account or Tailscale network yet.** Everything listed under it is built, and tested with
> stand-ins. The desktop app has been [tested on real devices](../.github/README.md#how-its-tested).

## The server

Follow the [setup guide](server-worker.md) to install it.

### Running it

- **Two Sidelight images,** one for the web page and one for everything else. You build them yourself. None are published.
- Runs with [Docker Compose](server-worker.md#set-up-once) or on [Kubernetes](../deploy/kubernetes/README.md), on a Linux machine that stays on.
- **A web page** in English, light or dark, that also works from a phone.
- **An [HTTP API](server-store.md)** that does everything the page does, for other apps to use.
- One owner token gives full access. **For several people,** [connect an identity provider](users.md). Its groups decide who is an admin, and
  everyone sees only their own devices.
- **[Linked computers](users.md#linked-computers):** the desktop app can sign in to the server for 30 days. Anything sensitive needs another approval.

### Networking

- **Through Tailscale (recommended):** one connection carries the page in over HTTPS and reaches the devices. It runs in Tailscale's own container, or
  through its Kubernetes operator.
- **The server's own Tailscale connections:** one sign-in for each device, and you supply the HTTPS address.
  [Compare the two](server-worker.md#other-ways-to-connect).
- Devices can be at home or away. Each needs the Tailscale app connected, and an iPhone or iPad must be on Wi-Fi.
- **Size limit:** with the recommended connection, an app over [100 MB](server-worker.md#apps-over-100-mb) unpacked and signed can't be installed. The server's own
  connections allow up to 1 GB when Tailscale connects directly.

### Storage

- The app library is kept in a [local folder or an S3-compatible bucket](server-store.md#choose-storage). Each file can be up to 1 GB.
- Keeps every version you import, and gives other clients one download link that you can point at any version.
- Pairings, Apple sign-ins and signing keys are kept in a separate private volume. [Back up both volumes together](server-worker.md#back-up).

### Devices

- **iPhone and iPad** with iOS or iPadOS 17.4 or later, and **Apple TV**. Several of each on one server.
- An iPhone or iPad is paired once over USB, [with the desktop app](server-worker.md#pair-an-iphone-or-ipad).
- An Apple TV is paired once, in one of [three ways](server-worker.md#pair-an-apple-tv): on the web page, from the desktop app, or with a pairing file.
- Shows every sideloaded app and profile on a device, to look at only.
- A device can be [removed](server-worker.md#remove-a-device), but not renamed.

### Apple ID and signing

- [Sign in with an Apple ID](server-worker.md#3-sign-in-to-apple) on the page or in a terminal, with codes sent to a device or by text.
- Use several accounts and choose a team. The choice applies to new installs.
- See the team's certificates and App IDs, and [revoke a certificate](server-worker.md#revoke-a-certificate).
- [Your own certificate](server-worker.md#use-your-own-certificate) instead of an Apple ID. Those apps aren't refreshed.
- **[Install options](server-worker.md#choose-how-an-app-is-signed),** chosen before an app's first install:
  - name, icon, identifier and version
  - which [add-ons](server-worker.md#choose-which-add-ons-to-keep) to keep, or registering only the main app
  - tweaks, entitlements and ElleKit
  - support for older system versions, file sharing and Liquid Glass
  - Game Mode, ProMotion and iPad full screen, except on an Apple TV
- [Save a signed app as a file](server-worker.md#export-a-signed-file). The server keeps it for 15 minutes.
- [Give SideStore or AltStore the signing key](server-worker.md#give-an-app-your-signing-key).

**The server asks you every time** before it replaces an app it doesn't know, shares the signing key or revokes a certificate.

### Installing, refreshing and updating

- Installs `.ipa` and `.tipa` files from the library, and can go back to an older version.
- **Refreshes** normally 2 days before an app runs out, and tries again if the device is away.
- **Gets apps from links:** a file, a GitHub repository or an [AltStore-style source](server-worker.md#get-apps-from-a-link). It checks the ones you follow every 6 hours.
- **Updates devices by itself** if you turn it on for that app. The source has to give a checksum and a plainly higher version number.
- Waits while [an iPhone or iPad app is in use](server-worker.md#when-the-app-is-in-use). It can't tell on an Apple TV.
- Lists apps that run out within 48 hours. Browser notifications need the page open and awake.

### What it can't do

- Install on a Mac, or over a cable.
- Remove old profiles from a device.
- Send [only the files that changed](fast-update.md). Every install or update sends the whole app. A refresh usually sends only a new profile.
- Give SideStore its pairing file. It can install SideStore, but not finish setting it up.
- Do more than one job at a time.

### What still needs a terminal on the server

Installing, updating and refreshing are done from the web page. These steps aren't:

- starting the server and connecting it to Tailscale
- allowing device changes, a new signing certificate, or [setup on the web page](server-worker.md#1-start-the-server)
- backups and upgrades

## The desktop app, by itself

Start with the [quick start](quick-start.md). Nothing here needs a server.

### Running it

- **Mac, Windows 11 and Linux,** in 15 languages, light or dark.
- Keeps working from the menu bar or tray, can start with the computer, and updates itself.
- [`sidelight-cli`](../.github/README.md#command-line-too) does signing, installing, accounts and pairing from a terminal.
- Settings, sign-ins and pairings stay on the computer.

### Networking

- Reaches devices over a cable or the [same Wi-Fi](without-the-cable.md). An Apple TV uses Wi-Fi.
- **[Refresh from anywhere](refresh-from-anywhere.md)** refreshes and updates apps on devices away from home, with Tailscale built in.
- **[Install from your phone](install-from-your-phone.md)** lets you send an app from an iPhone or iPad to the computer, which installs it.

### Devices

- iPhone, iPad and [Apple TV](apple-tv.md), several of each, and **this Mac** if it has Apple silicon.
- Asks an iPhone or iPad to [trust the computer](trust.md), and sets it up for Wi-Fi.
- Sets up [Apple's device service on Windows](windows-device-service.md) without iTunes.
- [Shows every sideloaded app and profile](apps-and-profiles.md), and can remove old profiles.

### Apple ID and signing

- [Sign in with an Apple ID](sign-in.md), including codes by text. Use several accounts and choose a team.
- [Your own certificate](own-certificate.md) instead of an Apple ID. Those apps aren't refreshed.
- The same options as the server: name, icon, identifier, version, [add-ons](add-ons.md), tweaks, entitlements and the rest.
- Save a signed app as a file, or install without signing.
- Makes room when Apple's certificate limit is reached. It may ask which certificate to revoke.
- [Keeps an app's saved data readable](keychain.md) when it replaces another tool's copy signed with the same Apple ID.

### Installing, refreshing and updating

- Installs `.ipa` and `.tipa` files, and [sends only what changed](fast-update.md) when it updates an app it installed on an iPhone or iPad.
- **[Auto Refresh](auto-refresh.md)** renews apps 3 days before they run out, with a warning if it can't.
- **[App Updates](app-updates.md)** installs from GitHub or a source and keeps the app up to date. It checks every 6 hours.
- Waits up to a day while you're using an app, then updates it anyway.
- **[Install SideStore](sidestore.md)** in one go, and send pairing files to apps that need one.

### What it can't do

- Refresh or update anything while the computer is off or asleep.
- Install a new app on an Apple TV that isn't on the same Wi-Fi.
- Keep a library of versions with a shared download link.

## Both together

You can add a server at any time. The desktop app carries on as before, and neither waits for the other.

### How they help each other

- **[Link the desktop app to the server](link-to-a-server.md)** to see its library, devices and apps in Sidelight, and to install, update and refresh
  from there. After another approval, it can also manage accounts, users, signing files, sources and devices.
- **[Transfer an app to the server](link-to-a-server.md#transfer-an-app-to-the-server)** that the desktop app installed. It keeps its data, and only the server refreshes it afterwards.
- **[Pair an iPhone or iPad with the server](server-worker.md#pair-an-iphone-or-ipad)** over USB: from the device's page once linked, or from
  **Settings → Self-hosted library** without a link. The server gets a pairing of its own.
- **[Copy a saved Apple TV pairing to the server](server-worker.md#copy-the-pairing-from-the-desktop-app)** from the same place, with no code or terminal. The desktop
  app and the server then **share that pairing**.
- Use the desktop app for what the server can't do, such as this Mac, SideStore's pairing file or removing old profiles.
- Once a device is set up, the server doesn't need the desktop app again.

Both need the desktop app [built from this branch](../BUILDING.md). Released versions don't have these steps.

### What isn't shared

Copying an Apple TV pairing happens once, when you choose it, and copies nothing else. A link lets the desktop app show and use the server. It
doesn't merge the two. It sends only a file you choose to import, or what an app you transfer needs: its original file and its signing options. **These never move
between them by themselves:**

- Apple sign-ins, teams and signing keys
- apps, their files and install options
- Auto Refresh and App Updates lists, sources and history
- profiles, and Tailscale sign-ins

### Things to watch

- **Let only one of them refresh and update each app.** Apart from a transfer, neither takes the other's apps into account, even when they're linked, and they can replace each other's
  signature.
  [How to choose, or move an app](server-worker.md#using-the-desktop-app-as-well).
- **With the same Apple ID on both,** they share Apple's limits. Revoking a certificate on one can stop apps the other installed. A separate Apple
  ID for the server avoids that.
- **A free Apple ID allows** 3 apps on a device and 10 new App IDs a week, whichever one installs them. An add-on typically uses an App ID too.
- **Removing a shared Apple TV pairing on the TV cuts off both.** Forgetting the TV in the desktop app, or removing it from the server, affects only
  that one.

## What has been tested

- **Server:** automated tests with stand-ins for devices, Apple and Tailscale. [What they cover, and what to check yourself](server-worker.md#what-has-been-tested).
- **Desktop app:** automated tests, and real devices including an iPad and an Apple TV. Each feature's page says how it was tested.
- **Linking the desktop app:** automated tests with a stand-in server, and a check of the owner-token link and management against the server program
  on the same computer. That check had no worker beside the server, so Apple sign-ins, signing files and device setup were tried only with stand-ins.
  Not tried over HTTPS, with a real device or with an identity provider.
- **Transferring an app to the server:** automated tests of the desktop app with a stand-in server. Not tried against the server program or with a real device.
- **Copying an Apple TV pairing:** not tried with a real Apple TV. It isn't known how a TV behaves if both use the shared pairing at the same moment.

The [architecture decisions](adr/README.md) explain how the server is built.
