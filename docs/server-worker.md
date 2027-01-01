# Install and refresh from the server

One Linux server installs, updates and refreshes apps on your Apple devices, **with every desktop computer switched
off**. It reaches each device over Tailscale, and you control it from a web page.

| | |
| --- | --- |
| **What runs** | Two Sidelight containers: the web page, and one server that does everything else. Tailscale runs beside them |
| **Setting up an iPhone or iPad** | Once, over USB, with the Sidelight desktop app |
| **Setting up an Apple TV** | Once, on the web page if the server can find the TV. Otherwise from the desktop app, or with a command on a Mac or Linux computer |
| **After that** | Everything happens on the web page or through the API |
| **What to protect** | The owner token. **Anyone who has it controls every device on the server** |

**The server is optional.** The desktop app works by itself without one, and keeps working as before if you add one. You can
[use both](#using-the-desktop-app-as-well), each looking after its own apps.

> **Not yet proved on a real device.** The automated tests use stand-ins for the devices, Apple and Tailscale. Use a test
> device and an app you can afford to lose until you have seen an install, an update and a refresh work with your computer off.

## What you need

- A Linux server that stays on, with Docker and its Compose plugin, 2.24.4 or later (`docker compose version` shows it), or Kubernetes. Docker Desktop on
  the computer you use for setup won't do, because it stops with that computer.
- **A Tailscale network whose settings you can change.** It gives the server a private HTTPS address and a way to reach your devices.
  If you'd rather use your own gateway, see [Other ways to connect](#other-ways-to-connect).
- For each device, the Tailscale app, signed in and connected.
- **For an iPhone or iPad:** iOS or iPadOS 17.4 or later with Developer Mode on. For setup only, a computer with a USB cable and
  the Sidelight desktop app, newer than 1.4.3.
- **For an Apple TV:** nothing more if the server can find it. Otherwise, for setup only, either the desktop app, newer than 1.4.3 and already paired
  with the TV, or a Mac or Linux computer on the TV's network with `sidelight-cli` from the same version.
- An Apple ID to sign apps with, or [your own certificate](#use-your-own-certificate).

**Already running a server?** See [Update the server](#update-the-server). Follow [Move an existing server to this connection](#move-an-existing-server-to-this-connection), or
[Upgrade from three images](#upgrade-from-three-images) if it still has a separate worker.

## Set up once

**On Kubernetes,** use the [Helm chart](../charts/sidelight/README.md) for the server commands and settings, including Tailscale's
operator. The access rules and the steps on the web page, computer and devices are the same as here.

Get the server's Compose files, then run every server command from this folder, in a private terminal that isn't being recorded.

```sh
mkdir sidelight-server
cd sidelight-server
curl -fsSL https://github.com/second-light/sidelight/releases/latest/download/sidelight-server.tar.gz | tar xz
```

Docker fetches the server itself, ready-made for x86_64 and 64-bit Arm. If you'd rather build it,
[work from the code](#build-it-yourself).

### Connect the server to Tailscale

One Tailscale container carries the web page in and the connections to your devices out. Do these in the
[Tailscale admin console](https://login.tailscale.com/admin) first.

1. **Turn on MagicDNS and HTTPS certificates** under DNS. This publishes the server's full Tailscale name in a public list of
   certificates, so choose a name that gives nothing away. The page itself stays private.
2. **Add a tag and access rules.** This example lets you open the page, and lets the server reach two devices. Replace the email address and
   the device addresses, and merge it with the rules you have.

   ```json
   {
     "tagOwners": {"tag:sidelight": ["you@example.com"]},
     "grants": [
       {"src": ["you@example.com"], "dst": ["tag:sidelight"], "ip": ["tcp:443"]},
       {"src": ["tag:sidelight"], "dst": ["100.90.0.10", "100.90.0.11"], "ip": ["tcp:*"]}
     ]
   }
   ```

   **On Kubernetes,** use two tags instead: `tag:sidelight-web` in the first rule and `tag:sidelight-egress` in the second. The operator has to
   own both.

   The server needs every TCP port on a device, because the device picks some of them each time.

   **Before you start the server, remove any rule that lets others reach everything,** including the one a new Tailscale network usually comes
   with. Rules only add access, so while it's there these two restrict nothing: anyone on your Tailscale network can open the page, and the server
   can reach everything on it. First add rules for whatever else you use on your Tailscale network, or it will stop working. Nothing should reach
   the server's tag except on port 443.
3. **Create an auth key** with the tag `tag:sidelight`. Leave **Reusable** and **Ephemeral** off. On the server, save it in a file outside
   this folder. With ordinary Docker on Linux, the file should belong to `root` with mode `0600`. The key is needed for the first sign-in only.
   The server then stays connected, even after the key expires. Keep the file in place, because Compose looks for it on every `up`.

Then tell Compose to use this connection, and where the key is. Add these lines to a file named `.env` in this folder, making it if it isn't there. The last one is
optional: it's the server's name in Tailscale.

```dotenv
COMPOSE_FILE=compose.yaml:compose.tailscale.yaml
SIDELIGHT_TAILSCALE_AUTHKEY_FILE=/etc/sidelight/tailscale-authkey
SIDELIGHT_TAILSCALE_HOSTNAME=sidelight
```

Compose reads this [settings file](server-store.md#settings-file) for every command, in any terminal. Without the first line, `up` starts the server
without this connection. If your library uses S3, add `:compose.s3.yaml` to the end of that line.

With this connection, the page opens only at the server's Tailscale address. `http://127.0.0.1:8787` on the server itself no longer works.

Compose starts two Sidelight containers, **web** and **api**, plus **tailscale** and **network**. The last two use the same
pinned Tailscale image. **network** runs only `sleep` and keeps their shared network alive if any of the others restarts.
If you replace **network** itself, recreate all four together with your usual options and `--force-recreate`.

**If the Docker host can already route to devices**, keep that route separate from this deployment. For an address the
sidecar doesn't recognize, its [SOCKS proxy can use the system route](https://github.com/tailscale/tailscale/blob/v1.106.6/net/tsdial/tsdial.go#L645-L674). To enforce the sidecar's tag,
block direct traffic from the Docker networks to `100.64.0.0/10` and `fd7a:115c:a1e0::/48` at the host or network firewall.
The sidecar still needs normal Internet access. The server always verifies the pairing and device ID.

**Reaching the page isn't the same as controlling the server.** Tailscale decides who can open the page. It still asks for the owner token.

### 1. Start the server

```sh
docker compose pull
SIDELIGHT_ALLOW_WEB_SETUP=1 docker compose up -d --no-build --wait
docker compose exec api sidelight-server token
```

The last command prints the owner token. Open the server at its HTTPS address, such as `https://sidelight.example.ts.net`. The Tailscale admin
console shows the full name. Sign in as **sidelight**, with the token as the password.

**If the address doesn't open,** run `docker compose logs tailscale` on the server. The containers can start even when Tailscale couldn't sign in,
for example because the key was already used or doesn't have the tag. The first certificate can also take a moment.

`SIDELIGHT_ALLOW_WEB_SETUP=1` allows setup from the web page. While it's on, **anyone with the owner token can pair a
device**, so [turn it off](#4-allow-device-changes) when you finish. If you'd rather leave it
off, [use a terminal](#set-up-in-a-terminal) instead.

### 2. Set up a device

A new server has one place ready, named **iPhone or iPad**. Choose **Set up device** for it. For an Apple TV or any further
device, choose **Add device** first, pick the kind and give it a name. **Names can't be changed later.**

Keep the page open during each step, because reloading it cancels the step.

#### Pair an iPhone or iPad

Pairing can allow more than refreshing apps, so use only a server you control.

1. On the computer, plug in only this device, unlock it and tap Trust if asked. In Sidelight, open **Settings → Home server → Set up iOS device**.
2. On the web page, choose **Get a code**.
3. In Sidelight, enter the address shown on the page, the owner token and the code within three minutes. Press **Allow
   pairing**, then approve the prompt on the device.
4. When the page says the pairing is saved, unplug the device.

The server makes its own pairing. The computer's own trust record isn't copied.

#### Pair an Apple TV

1. On the Apple TV, open **Settings → Remotes and Devices → Remote App and Devices** and stay on that screen.
2. On the web page, choose **Find Apple TVs**.
3. Choose your TV by name, then **Show code on TV**.
4. Type the 6-digit code and choose **Pair**. You have 3 minutes from the search.

On the TV, the server is listed as **Sidelight Server**. Paired this way, it's separate from any pairing the desktop app has with the same TV.
If the page loses the connection, open **Device setup** again. It shows whether the pairing was saved.

**If no TV is found,** the server probably can't hear the TV's network. That is usual in Docker and Kubernetes.
[Copy the pairing from the desktop app](#copy-the-pairing-from-the-desktop-app) or [use a pairing file](#if-the-server-cant-find-the-apple-tv) instead.

#### Copy the pairing from the desktop app

If the desktop app is already [paired with the TV](apple-tv.md#using-it), it can give the server a copy of that pairing. This works on macOS, Windows and
Linux, with no code or terminal. The TV doesn't have to be on.

**The desktop app and the server then share one pairing.** The TV lists both as **Sidelight**, so removing that entry on the TV cuts off both. If you want
to be able to remove them separately, use one of the other ways.

1. On the web page, choose **Add device** and add an **Apple TV** if you haven't yet. Web setup has to be on.
2. In Sidelight, open **Settings → Home server → Sync Apple TV pairing**. Choose the TV, then **Continue**.
3. Enter the server's HTTPS address and the owner token, then choose **Find devices**. Sidelight doesn't save the token.
   **Make sure the server's web page opens on this computer.** For a Tailscale address, use the Tailscale app on this computer to
   connect to the server's network. Its access rules must let you open the page. Signing in to **Refresh from anywhere** alone won't work.
4. Choose the TV's entry on the server, then **Continue**. The entry must not be paired yet.
5. Check the TV, the server and the entry, then choose **Send pairing**.
6. When Sidelight says the server saved the pairing, choose this TV on the web page and continue its setup until
   [Check connection](#check-the-connection) succeeds.

**If Sidelight can't tell whether the pairing was saved,** open **Device setup** on the web page and look before you send it again.

This happens once and copies only the pairing. Your apps, Apple sign-ins and Auto Refresh list stay where they are, and the server still can't change apps
until you [allow it](#4-allow-device-changes).

If the TV isn't in Sidelight's list, choose **Add an Apple TV…** in its device menu first. A TV that Sidelight reaches without ever asking for a code has no
pairing to copy.

#### Check the connection

1. Keep the device on its network, with an iPhone or iPad unplugged and on Wi-Fi. Copy its address from the Tailscale app on the device. It starts
   with `100.` or `fd7a:`.
2. On the web page, enter the address and choose **Check connection**. This installs nothing. If it passes, the server saves the address.
3. **If a computer helped with pairing, shut it down and check again.** Go on only if it still passes.

The server knows a device by its pairing and its own ID, not by its address. A wrong address fails the check. It can't
lead to an app being installed on another device.

**Repeat step 2 for each device.** You can also come back and add more later. Add each new device's address to the access rules.

#### If the server can't find the Apple TV

A TV announces its pairing screen with Bonjour, also called mDNS. **These announcements stay on the TV's own network.** Tailscale doesn't carry them,
and neither do the networks Docker and Kubernetes normally give a container. Only pairing needs them. Afterwards, the server
reaches the TV through Tailscale.

**The simplest way around it** is to [copy the pairing from the desktop app](#copy-the-pairing-from-the-desktop-app).

**To give the server a pairing of its own, use a pairing file.** On a Mac or Linux computer on the TV's network:

1. Keep the TV on **Remote App and Devices**. Download `sidelight-cli` for that computer from the [latest release](https://github.com/second-light/sidelight/releases/latest),
   the same version as the server, and run this in its folder, with the name of the file you downloaded. Choose the TV, then type the code it shows. The
   code isn't shown as you type.

   ```sh
   chmod +x sidelight-cli-linux-x86_64
   ./sidelight-cli-linux-x86_64 apple-tv pair --for-server TV.sltv
   ```

2. On the web page, open **Use a pairing file instead**, choose `TV.sltv`, then **Send pairing file**.
3. **When the page says the pairing is saved, delete the file from the computer.** Anyone who has it can access the TV.

If sending is interrupted, open **Device setup** again to see whether the pairing was saved before you send the file again.

**To make Find Apple TVs work instead,** the server's container needs its own address on the same network (subnet) as the TV. It isn't enough for
your browser or the host to be there. An mDNS reflector alone isn't enough either: it passes the announcements on, but the server refuses a TV on
a network it isn't directly connected to.

If you already have a Docker or Kubernetes network attached to the TV's network, [connect the server to it](../deploy/APPLE-TV.md). Sidelight doesn't
create one for you. For one or two TVs, the other ways are less work.

### 3. Sign in to Apple

Choose **Apple ID** and sign in. You do this once for all devices. The page refuses it over plain HTTP, except
at `localhost`. If Apple asks for a code, type it within three minutes, or ask for a text instead. When Apple ends the sign-in later,
sign in again the same way.

**Your Apple password passes through Tailscale's container, or your own gateway, and both Sidelight containers.** They don't keep it. Sign in
only on a server you control, over HTTPS.

To keep the password away from the web page and gateway, sign in from a terminal instead. It isn't shown as you type it.

```sh
docker compose exec api sidelight-cli account login
```

#### Copy the sign-in from the desktop app

If Sidelight on a computer is already signed in, the server can use that sign-in. This also helps when Apple is turning new
sign-ins away.

1. On that computer, open **Settings → Home server → Copy Apple sign-in**.
2. Choose the Apple ID, then **Continue**.
3. Enter the server's HTTPS address and owner token, then **Continue**.
4. Check both, then choose **Copy sign-in**. The server asks Apple about it first, which can take a minute.

Your password isn't needed or sent. Both the server and the desktop app need a version that has this.

**The two then share one sign-in, and Apple sees them as one computer:**

- **If Apple ends it, both stop refreshing** until you sign in again on each. If you depend on the desktop app's refreshes and can sign in on
  the server's page, do that instead.
- Removing the account from one doesn't sign out the other.
- The server never replaces a sign-in that still works. To copy a newer one, sign out on the server first.
- On the server, a newly copied account becomes the one used for new installs.
- Don't sign in from a terminal on the server while a copy is under way.
- Signing certificates aren't copied. The server makes its own [when you allow it](#4-allow-device-changes).

#### Several accounts or teams

**If you use several accounts or teams,** the one you select is used for new installs. An app already installed keeps the team that
signed it, so switching doesn't affect its refreshes. Stay signed in to every account that has apps on a device: signing out
of one stops refreshes for its apps. If your account has several teams, choose one under **Details** before the first
install.

### 4. Allow device changes

These are set where the server runs, not on the page.

Add this line to `.env`. It lets the server change apps on your devices and export signed files, and it has to stay there: without it, refreshes stop.

```dotenv
SIDELIGHT_ALLOW_DEVICE_WRITES=1
```

Then allow a new certificate, for the first install only:

```sh
SIDELIGHT_ALLOW_NEW_CERTIFICATE=1 docker compose up -d --no-build --wait
```

This also turns web setup off. Open the page. Each device should be shown
as ready. If not, the page gives the reason.

Each Apple team needs a signing certificate for its first install. The first install also registers the device and the app's ID with
your team. Once it has worked, turn that off again with `docker compose up -d --no-build --wait`.

| Optional setting, in `.env` | What it does |
| --- | --- |
| `SIDELIGHT_DEVICE_ADDRESS` | Fixes the Tailscale address of the **first** device, the one a new server comes with. The others always use the address saved during setup |
| `SIDELIGHT_TEAM_ID` | Signs for one Apple team only, for every device. Apps already signed for another team can't be updated or refreshed until you remove it |

### Set up in a terminal

Web setup can stay off for the first device, the one a new server comes with, if it's an iPhone or iPad. Use the web page for any others.
They refuse to run once you've [removed that device](#remove-a-device).
Skip step 2 if the server uses [the connection above](#connect-the-server-to-tailscale), which is already signed in.

1. Start the receiver. Replace `store.example` with the host name from your HTTPS address, without `https://` or a port. It prints a
   one-time code and waits three minutes. Then [pair from the desktop app](#pair-an-iphone-or-ipad), using that code.

   ```sh
   docker compose exec api sidelight-enroll receive /state/enrollment store.example
   ```

2. Open the link this prints and sign in as the same Tailscale user as the device.

   ```sh
   docker compose exec api sidelight-enroll link /state/enrollment
   ```

3. Check the connection, entering the device's Tailscale address when asked. Then shut down the computer and check again.

   ```sh
   docker compose exec api sidelight-enroll probe /state/enrollment
   ```

4. **This way doesn't save the address,** so set `SIDELIGHT_DEVICE_ADDRESS` to it in [step 4](#4-allow-device-changes).

If the app says the result is unknown, look at the server first. When it says the pairing was saved, carry on with the link.

**If the receiver says it `cannot create private enrollment socket`,** an earlier one may still be running, or was cut off
and left its socket file behind. A running receiver stops by itself after three minutes and removes the file, so wait and try
again. If the message stays, check that the page shows no work in progress. Then restart the server and remove only that file:

```sh
docker compose restart api
docker compose exec api rm -f /state/enroll.sock
```

If you can't use the desktop app, there is a [manual way with a Mac and SSH](server-enrollment.md#supervised-trial).

### Other ways to connect

Without `compose.tailscale.yaml`, the server makes its own Tailscale connections, as earlier versions did. Leave `COMPOSE_FILE` unset, and
add `-f compose.yaml -f compose.s3.yaml` after `docker compose` if you use S3. The differences are:

- **You need your own HTTPS address,** with a certificate your computer trusts. [Set it up first](server-store.md#remote-access). Setup sends the
  owner token and pairings through it, so plain HTTP isn't accepted.
- **Each device has one more step,** between pairing and checking. Choose **Connect to Tailscale**, then **Open Tailscale**, and sign in **as the same
  Tailscale user as this device**. While web setup is on, anyone with the owner token can do this.
- **Don't give these connections a tag.** The server refuses a tagged connection here, or one that belongs to a different user. Different devices can
  belong to different users.
- **Each sign-in runs out,** after 180 days by default. See [what to do then](#if-something-needs-you).

`SIDELIGHT_NETWORK` chooses between the two: `external` for the Tailscale container, and `embedded`, or nothing, for this one. The
supplied files set it for you.

### Move an existing server to this connection

Your library, pairings, Apple sign-ins and managed apps stay as they are.

1. Wait until nothing is queued or running, then [back up](#back-up).
2. Follow [Connect the server to Tailscale](#connect-the-server-to-tailscale), including the rules for each device and removing any that allow
   everything. The server's old connections need to reach your devices until you've finished, so add a rule for them if you want the option of
   going back.
3. Put any settings you used to export in `.env` too, except `SIDELIGHT_ALLOW_WEB_SETUP` and `SIDELIGHT_ALLOW_NEW_CERTIFICATE`, then run
   `SIDELIGHT_ALLOW_WEB_SETUP=1 docker compose up -d --no-build --wait`.
4. Open the page at its new address and run **Check connection** for every device.
5. Turn web setup off with `docker compose up -d --no-build --wait`. When everything works, remove the server's old connections from the Tailscale admin console. Keep the new one, and your
   devices.

To go back before step 5, take the `COMPOSE_FILE` line out of `.env` and run `docker compose up -d --no-build --wait --remove-orphans`.

## Everyday use

With several devices, choose one at the top of the page first. Each has its own apps, dates and automatic refreshes. The library, Apple
sign-ins and signing files are shared.

The library shows each app once, with its latest version. Opening it shows the newest copy for the device you chose. **Other copies of this
app**, at the bottom, lists the rest. iPhone and Apple TV versions share a row if they have the same name and the same bundle ID, or
IDs that differ only in a final `.ios` or `.tvos`.

| Action | When it's offered | What it does |
| --- | --- | --- |
| **Install** | The server isn't managing this app on this device yet | Signs the chosen version and installs it. **Refresh automatically** is on unless you turn it off |
| **Update** | Another version of the app is managed | Installs the chosen version in its place. This can be an older version |
| **Refresh** | This exact version is managed | Renews it so that it keeps opening |
| **Export signed IPA** | Device changes are allowed | Signs a copy for you to download. See [Export a signed file](#export-a-signed-file) |
| **Stop managing** | The app is managed | Ends refreshes. The app stays on the device until it expires. Once no device uses that IPA, you can delete it from the library |

Open **Apps and profiles on the device** to see sideloaded apps, their expiry dates and the current, expired and replaced
profiles. The list is read-only and includes apps installed outside the server. The server can manage only its own installations.

The server does one thing at a time, across all devices. With **Refresh automatically** on, it normally renews an app 2 days before it
expires. For profiles with fewer than 6 days left, it schedules renewal after two thirds of the remaining time. The page shows when
that is. If a refresh doesn't work:

- **The device or Apple can't be reached:** it tries again within the hour. Once the app has expired, it tries every
  6 hours, so a device that was away is still renewed when it comes back.
- **Apple returns the same expiry date:** it waits until 2 days before that date, then tries within the hour.
- **Something needs you,** such as an ended Apple sign-in: refreshes for that app pause. Fix it, then choose **Refresh**.

**Going back to an older version isn't always safe.** The device may refuse it, and the older app may not be able to read data
saved by the newer one. Back up anything important first. **Set as default** is different: it only changes which file
other clients download, and never touches a device.

### When the app is in use

Installing an app closes it, so the server checks before it does that on its own:

- **An automatic update** waits until the app isn't in use, however long that takes. It looks again about every half hour.
- **An automatic refresh** usually renews the app without closing it, so it doesn't check. If the app has to be installed again, the
  refresh waits too, but only until 24 hours before the app runs out.
- **Anything you start yourself** goes ahead without checking.
- **On an Apple TV, the server can't tell.** An automatic update can close an app someone is using.

While it waits, the page says the app is in use, or that the server couldn't check. You don't need to do anything except close the
app. To check, the server reads the device's activity log for a few seconds and keeps none of it. An app that's open but doing
nothing may not show up as in use.

### Remove a device

Choose the device at the top of the page, then **Remove device**, and confirm. This works for a test entry you never paired, too. The server has to
be idle, so wait until nothing is queued or running on any device.

- **Removed from the server:** the device's entry, pairing and saved address, its list of managed apps, refreshes, automatic updates, history and signed
  exports.
- **Kept:** the library, sources, signing files, Apple sign-ins and your other devices.
- **The device isn't touched.** Its apps stay, but the server stops renewing them, so they stop opening when they expire.

**You can't undo this.** To use the device again, add it and set it up from the start. The server won't recognize the apps it installed before, so
installing one again asks you to [confirm replacing it](#replace-an-app-the-server-didnt-install).

**If the page can't confirm the removal,** reload the list. An incomplete removal leaves the device listed as **Not ready**.
Check the server's storage and permissions, then choose **Remove device** again. The server also retries unfinished removals when it starts.

Some things outside the server you remove yourself:

- **On an Apple TV,** remove **Sidelight Server** under **Settings → Remotes and Devices → Remote App and Devices**. If you copied the pairing from the
  desktop app, the entry is **Sidelight** instead, and **removing it cuts off the desktop app too**.
- **In Tailscale,** take the device's address out of the server's access rules. If the server [made its own connection](#other-ways-to-connect) for
  this device, remove that from the admin console too. On Kubernetes, also remove the device's Service and its entry in the list.
- **Old backups** still contain the pairing.

**If you remove the first device a new server came with,** remove `SIDELIGHT_DEVICE_ADDRESS` from your settings too. It applies only to that device, never
to one you add later. The commands under [Set up in a terminal](#set-up-in-a-terminal) also work only for that device, so set up any
other on the web page.

### Expiry reminders

The page lists managed apps that expire in the next 48 hours. On a supported browser, turn on **Browser reminders**
to receive a notification while the tab is open and awake. Notifications omit app names. Closing the tab or signing
out turns them off. Server refreshes keep running when the browser is closed.

## Choose how an app is signed

Before the first install, open **Install options**. The server keeps these choices for every update and refresh, and the original IPA
in the library stays unchanged. **You can't change them afterwards** while the server manages the app on that device.

| Option | Good to know |
| --- | --- |
| **Signed with** | The server's Apple ID, [your own certificate](#use-your-own-certificate), or **Keep the signature it came with**, which changes nothing in the app. A device accepts that only if the app was already signed for it |
| **Name**, **Icon**, **Version** | Change what the device shows. A version changes the label, not what the app does |
| **Identifier** | A different one installs beside another copy, with its own data. The server manages one copy of each app on a device |
| **Add-ons to keep** | See [below](#choose-which-add-ons-to-keep) |
| **Register only the main app** | Uses one profile for the app and its add-ons, which may stop some add-ons working |
| **Entitlements** | Needs **Register only the main app** |
| **Tweaks** | Up to 32, added in the order you tick them. **A tweak's code can do anything the app can,** so add only ones you trust |
| **Install on older systems**, **Force file sharing**, **Replace Substrate with ElleKit** | The same as in the desktop app |
| **Force Game Mode** | Not offered for an Apple TV |
| **Share the signing key** | Only for apps that sign other apps. **[Read the risk first](#give-an-app-your-signing-key)** |

### Add signing files

Certificates, tweaks, entitlements and icons have to be on the server before you can choose them. Open **Signing files** and add them:

| Kind | Files | Largest |
| --- | --- | --- |
| Certificate | One `.p12` with its password, and 1 to 64 `.mobileprovision` profiles | 1 MiB each |
| Tweak | `.deb`, `.dylib`, `.appex.zip`, `.framework.zip` or `.bundle.zip` | 256 MiB |
| Entitlements | `.plist` or `.entitlements` | 1 MiB |
| Icon | A square `.png` | 32 MiB |

You can't delete a file while a managed app or a running job uses it.

### Use your own certificate

You can sign with your own `.p12` instead of an Apple ID. Its profile must include the device.

- **The server can't refresh or renew these apps.** When the certificate or profile ends, the app stops opening. Before then, choose
  **Stop managing** and install it again with newer files.
- The server uses the `.p12` password once, then deletes the password and the `.p12`. **It keeps the signing key** so that it can sign,
  and so do your backups. A [mounted certificate](#mount-a-certificate-from-a-secret) avoids this.

#### Mount a certificate from a Secret

On Kubernetes the certificate can come from a Secret instead, for example one that the External Secrets Operator keeps up to date.
The [chart's README](../charts/sidelight/README.md#your-own-certificates) shows how. Anywhere else, mount a folder and set
`SIDELIGHT_CERTIFICATES_DIR` to its path in the container. Inside, make one folder for each certificate, holding its `.p12`, its profiles and a
file named `password`. Leave out `password` if the `.p12` has none.

- **On Kubernetes the key never goes in `/state`,** so it isn't in your backups. The server opens it in a folder in memory, which it clears at
  each start. Anywhere else, set `SIDELIGHT_CERTIFICATES_WORK_DIR` to a folder in memory for the same. The server's user, UID and GID 65532, must
  be able to write there. Without it, the opened key is in `SIDELIGHT_SCRATCH_DIR`, or in `/state` if that isn't set either.
- The certificate is listed under **Signing files**, marked **From the server's setup**. It can't be deleted there.
- **The server looks for changes every minute.** A job that is already running finishes with the certificate it started with. A renewed certificate takes over from the old one if the
  folder's name and the team are the same. Apps already installed keep their old signature until you install them again.
- If the new files can't be used, the certificate before them stays in use until the server restarts. The server's log says why, with the
  [same codes as an upload](../apps/sidelight-server/openapi.json), or `p12_missing`, `p12_repeated`, `profile_missing` or `too_large`.
- An expired certificate can't be opened again after a restart.
- While a certificate can't be opened, automatic updates that need it are tried again every 30 minutes. Anything you start yourself is refused,
  so start it again once the certificate is back.
- To remove a certificate, take its folder away and restart the server.
- A new line at the end of the `password` file is ignored.

### Choose which add-ons to keep

Under **Add-ons to keep**, uncheck the extensions, Watch apps or App Clips you don't use. For example, keep the widget
checked and uncheck a share extension to save an App ID. Leaving out a Watch app also removes its own extensions.

- The server matches folders by their exact names. A later update keeps any new or renamed add-ons. If an omitted
  folder goes away and then returns, the server still leaves it out.
- **Remove all add-ons** leaves out even new ones. You can still use this switch if no individual list is available,
  including for older uploads, ambiguous file names or very large lists. Uploading an existing file again doesn't
  replace its saved details.
- If you chose individual add-ons, the server checks the names it unpacked against the library before signing.
  When the list is missing or the names disagree, it leaves the installed copy alone. Choose a version with
  a readable list. A version that has no add-ons is fine.

### Export a signed file

**Export signed IPA** signs a copy for the chosen device and installs nothing. **Download it within 15 minutes.** After that, the server
deletes it.

- The file can list the identifiers of your devices. With **Share the signing key**, it also contains your private key. Keep it private.
- **No identity (ad hoc)** is offered only here. Devices refuse such a file until something signs it again.

## Three actions that need care

The server never does these by itself. It asks you each time, and a yes counts for that one request only.

### Replace an app the server didn't install

If another app with the same identifier is already on the device, the server stops and changes nothing. **Replace the other app** puts
yours in its place, where it opens with the other app's saved data and may damage it. To keep both, give yours a different identifier.

If the server already manages that identifier on this device, it refuses the replacement even if you confirm it.
Choose another identifier or use **Update** on the managed app. You can use the same identifier on a different device.

### Give an app your signing key

SideStore, AltStore and LiveContainer with SideStore can sign apps themselves if they have your certificate and its private key.
**Share the signing key** puts both inside the app. **Anyone who gets the app's file or data can then sign as you** until you revoke
the certificate.

- **You confirm this every time the key is written into the app:** for each install, export and update. A refresh that only renews the
  profile doesn't write it. If a refresh has to install the app again, it stops and asks you.
- These apps can't have automatic updates.

### Revoke a certificate

Under **Apple ID**, an account's details list its certificates. Revoking one makes room when Apple's limit is reached.
**Every app signed with it can stop opening, on all devices, including apps installed from a desktop.** The server can't list which
ones, and it can't be undone. You would have to install them again.

## Get apps from a link

Open **Sources** in the library and paste a public `https://` link to one of these:

- an `.ipa` or `.tipa` file
- a GitHub repository, for its latest stable release by default. To include test versions, turn on **Include GitHub pre-releases** before previewing the repository. This also applies to future checks for that subscription.
- an AltStore-style source. Apps it marks for Apple TV are listed with **tvOS**. If an app has a file for each kind of
  device and the source marks them, or their names tell them apart, both are listed

Tick one or more files and import them, then install the app as usual. They're imported one at a time, so keep the page
open until they finish. The link can't contain a password, a token or anything after a `?`.
Private repositories and addresses on your own network don't work. Following compares version numbers inside the IPA.
If a second beta or a final release uses the same version number, import that build manually. Automatic GitHub device
updates also require a numeric release tag matching that version, optionally starting with `v`.

**Follow this app** checks a GitHub repository or source every 6 hours and imports newer versions into the library. It doesn't
change your devices. By default you can follow 64 apps. When space runs low, a new release can replace
[older automatic imports of the same app](#limit-what-followed-apps-keep).

**To update a device automatically too,** install the followed version on it first, then choose **Set up device updates**. This is separate for
each device. Apps that contain your signing key can't have it.

- **Only do this for a publisher you trust.** The server checks that the file matches the source's checksum. It can't check what the
  app does.
- An automatic update waits while you're [using the app](#when-the-app-is-in-use).
- A version is only installed if the source gives a SHA-256 checksum and its number is plainly higher, such as `1.3` after `1.2`.
- The server queues an update when it's free. If the device is asleep or the app is in use, the server
  checks again after about 30 minutes. Turning off device updates or unfollowing the source cancels deferred attempts.
  An update already in progress can still finish. A result marked **uncertain** needs your attention.
- If an imported IPA can't be read or its add-ons can't be verified, the server skips that version. The installed copy
  keeps its renewal schedule. The next verified release can still update it.
- If the source checksum or app identity doesn't match during import, device updates turn off for that app on every device and the page says why.
  Check it, then turn them on again.

[ADR 0008](adr/0008-apps-from-links.md) explains these limits.

### Limit what followed apps keep

Put these in the [settings file](server-store.md#settings-file) and run `docker compose up -d --no-build --wait`. Then check the counters in
**Sources**. The limits are the same for a library in S3, where they count
[everything the servers sharing it added](server-store.md#several-servers-on-one-bucket). On Kubernetes, use `followedSources` in the chart.

| Setting | Default | What it controls |
| --- | ---: | --- |
| `SIDELIGHT_FOLLOWED_MAX_APPS` | 64 | Number of apps you can follow |
| `SIDELIGHT_FOLLOWED_APP_MAX_RELEASES` | 10 | Automatic imports kept per app and platform |
| `SIDELIGHT_FOLLOWED_APP_MAX_MB` | 4000 | Their combined size in MB |
| `SIDELIGHT_FOLLOWED_TOTAL_MAX_RELEASES` | 100 | Automatic imports kept across all apps |
| `SIDELIGHT_FOLLOWED_TOTAL_MAX_MB` | 10000 | Their combined size in MB |

**Use `-1` to remove any one limit.** Empty or unset uses the default. One MB is 1,000,000 bytes.
To keep five automatic releases per app on S3 with no other retention or subscription count limit, use
these Compose settings. Set the second line to `-1` too if you want to keep every release.

```dotenv
SIDELIGHT_FOLLOWED_MAX_APPS=-1
SIDELIGHT_FOLLOWED_APP_MAX_RELEASES=5
SIDELIGHT_FOLLOWED_APP_MAX_MB=-1
SIDELIGHT_FOLLOWED_TOTAL_MAX_RELEASES=-1
SIDELIGHT_FOLLOWED_TOTAL_MAX_MB=-1
```

**Use `0` to pause.** A zero or invalid app count blocks new subscriptions and leaves existing subscriptions
active. A zero or invalid release or size limit pauses new automatic imports. Use whole numbers only.
Lowering a limit does not delete anything on startup.

**What gets replaced.** A scheduled check or **Check now** counts as an automatic import. If a new release
would exceed a limit, the server saves the validated replacement first, then removes the oldest eligible
automatic imports of that same bundle and platform, in import order, until both limits fit. This can take several versions.
A download or publication failure leaves previous versions intact. Allow temporary space for the new version
alongside existing copies, including up to two 1 GiB temporary files on `/data`.

- **iPhone and Apple TV versions have separate per-app limits,** also when they appear as one app in the library. The
  limits across all apps are shared. You can follow both, even if they share a bundle ID.
- If the server can't tell a copy's platform, it counts toward the limits of both and is never replaced automatically.
- **Going back to a server from before this,** automatic imports of both versions count together again if they share a
  bundle ID. A new release can then replace the other version's copies. Before going back, stop following such an app or
  raise its limits. If you follow both versions of an app, stop following one of them first: a server that allows each
  bundle ID only once can't read a list with both, and stops checking every app you follow.
- Manual uploads, the initial import from a link and versions stored before automatic imports were tracked
  are exempt from both counting and cleanup.
- Defaults and versions used by installations, pending updates or active jobs count if automatically imported,
  but are protected. Only strictly older versions are eligible. A release already in the library costs no extra space.
- If the server cannot make enough room, it leaves the old releases alone and reports a pause in **Sources**.
  For example, a limit of one can stall updates if the only version is installed. Raise the limit, change
  the default or remove an unused automatic import, then choose **Check now**. Device update preferences stay set.
- Stopping a subscription keeps its imports and their usage. Another app cannot evict them. Following
  the same bundle again makes its older automatic imports eligible again.
- Unlimited retention still observes the 1 GiB per-IPA limit, archive safety checks, the 4 MiB subscription
  metadata limit and physical storage capacity. Monitor usage and costs when disabling limits.

## Using the desktop app as well

Setting up a server doesn't change anything in the desktop app, even if you [copy an Apple TV pairing](#copy-the-pairing-from-the-desktop-app) from it. Its devices, Apple sign-ins, Auto Refresh list and buttons
stay as they are, and it never waits for the server. The server doesn't know about apps installed from the desktop, and the
desktop doesn't know about apps installed by the server.

**Let only one of them refresh each app.** If both do, each can replace the other's signature, and neither knows what the
other did. The same goes for the desktop's automatic [App Updates](app-updates.md).

The server has only a partial safeguard. If a desktop with the same Apple team puts a **different version** over the server's
copy, the server leaves it alone. If it puts the **same version** there, automatic refreshes stop, but choosing **Refresh** or
**Update** yourself replaces that copy.

- **An app installed from the desktop is best left there.** With the same Apple team, the server replaces the desktop's
  copy only if you [confirm it](#replace-an-app-the-server-didnt-install). With a different team, it installs a second, separate copy that starts empty. For that one, turn on refreshing on the
  server only.
- **To move an app to the desktop,** choose **Stop managing** on the server, then install it from the desktop with Auto
  Refresh on. With a different team, this also makes a second copy.

**If you use the same Apple ID on both,** they share Apple's limit on signing certificates. The server's certificate is named
**Sidelight Server**. The desktop never picks it by itself, but if it runs out of its own to replace, it may show
**Too many certificates** with the server's in the list. Don't choose **Sidelight Server** unless you're ready to install the
server's apps again, because they stop opening. The same goes the other way: revoking a
certificate on the server's page can stop apps the desktop installed. A separate Apple ID for the server avoids both.

## If something needs you

| Status | What it means | What to do |
| --- | --- | --- |
| `queued`, `running` | Work is waiting or under way | Wait. Keep the device on, with Tailscale connected |
| `succeeded` | The app and its new expiry date were checked on the device | Nothing |
| `needs_attention` | The server stopped because it needs a person | Read the reason on the page, fix it, then start the action again |
| `uncertain` | The connection was lost while the device was being changed, so the result isn't known | **Look at the device first.** Open the app and check its version, then follow the steps below |

The server never retries an uncertain operation by itself, and stops refreshing that app automatically until you act. Once
you've looked at the device:

- **After a refresh,** choose **Refresh** again.
- **After an update,** choose **Update** for the version you want, even if it's already there.
- **After a first install,** choose **Install** again for the same version, with the same install options, whether or not the app is there. If it is, the
  server checks that it's exactly the copy it sent and starts managing it, without installing it again.

**The server takes back an app only if it can prove it's the same copy.** Before each install, it saves a record of what it's
sending in `/state`. The IPA, install options, device, team, version and signing profile must all match, and the app must not have expired. If
anything differs, it leaves the app alone and says so. You don't need to delete the app.

**Refresh** and **Update** use the same records, but less strictly. They go ahead only if the server put the version now on the
device there. An expired app can still be refreshed.

An automatic refresh also stops if the device omits the installed copy identifier or the app was reinstalled since the server last handled it, even at the same version. Choosing
**Refresh** yourself confirms that the server should replace that copy. If the device continues to omit the identifier, each
renewal needs manual confirmation.

Common reasons for needing attention:

- **The device can't be reached.** Turn Tailscale on. An iPhone or iPad must also join a Wi-Fi network, because mobile data alone
  [isn't enough](refresh-from-anywhere.md). Check that the access rules let the server's tag reach this device's current address. On
  Kubernetes, the device also needs its own Service.
- **Apple ended the sign-in.** Choose **Apple ID** on the page and sign in again with the account
  that signed the app, then start the action again.
- **Apple turns this version of Sidelight away,** whatever email and password you type. Apple has changed something, so
  [update the server](#update-the-server) as soon as there is a newer version.
- **The Tailscale sign-in ran out.** This applies only if the server [makes its own connections](#other-ways-to-connect). Each lasts 180 days by
  default. Allow web setup, open **Device
  setup** for that device, run **Check connection**, then choose **Connect again**. For the first device, you can run the `link`
  command [in a terminal](#set-up-in-a-terminal) instead. To stop it running out, turn off key expiry for the server's nodes in the
  Tailscale admin console.
- **The device refuses the pairing, or it was reset** (`pairing_refused`). The server never replaces a saved pairing. Use **Add
  device** to pair it as a new one, under another name, and check the connection. Then [remove the old entry](#remove-a-device).
  The new entry doesn't take over its apps, so install them again there and confirm replacing them.
- **The signing team or setup changed** (`target_changed`). If you set or changed `SIDELIGHT_TEAM_ID`, put it back. Refreshes then
  carry on by themselves.
- **There's no room for another certificate** (`certificate_limit`). [Revoke one](#revoke-a-certificate) only after reading what it
  stops.
- **The app on the device isn't one the server can recognize as its own** (`app_conflict`, or `version_mismatch` after a refresh).
  The server changes nothing. What to do depends on what happened:
  - **An automatic refresh stopped, and the version is the same:** choose **Refresh** if the server should look after the app.
  - **An update from the server ended as `uncertain`:** choose **Update** on the version that's on the device.
  - **Something else installed or updated it:** choose **Stop managing** if it's offered, and keep using whatever installed it.
- **Another app has the same identifier** (`replace_confirmation_required`). See
  [Replace an app the server didn't install](#replace-an-app-the-server-didnt-install).
- **The signing key would have to be shared again** (`share_key_confirmation_required`). Use the button on the app's page to
  [approve it](#give-an-app-your-signing-key).
- **The app can't be installed on this device** (`ipa_invalid` or `platform_mismatch`). The file may be damaged or made for another kind of device, such as
  an iPad-only app on an iPhone. An Apple TV needs apps made for tvOS. Import a copy made for yours.
- **The app is too big for the connection** (`too_large_for_route`). See [Big apps](#big-apps).
- **Apple limits.** A free Apple ID's apps last 7 days, with at most 3 apps on a device.
  [More about the limits](troubleshooting.md#limits-of-a-free-apple-id).

### Big apps

**An app can be up to 1 GB, unpacked and signed.** Through one of Tailscale's relays the limit is about 100 MB, as they are slow. Tailscale's
container can't tell the server which way it goes, so a bigger app is sent and timed. If it would take more than 15 minutes, the server
stops before anything is installed and tries again later.

- A refresh that only renews the profile isn't limited. One that has to install the app again is.
- Leaving out [add-ons](#choose-which-add-ons-to-keep) can make the app small enough.
- `tailscale ping` from another computer to the device shows whether it can be reached directly.

## Keep it safe

| Storage | Holds | If someone copies it |
| --- | --- | --- |
| `/state` | Every device's pairing, any Tailscale connections the server made itself, Apple sessions, signing keys, signing files, and records of the apps it installed | They may be able to reach your devices, use your Apple session and sign apps as you |
| `/data` | The owner token, the lists of apps the server manages and follows, and, without S3, your IPAs | They can use the server and install apps on your devices |
| `tailscale-state` | The Tailscale container's sign-in | They can join your Tailscale network as the server and reach whatever its tag can |

**The owner token is the key to everything.** Whoever has it can install apps on every device, download signed files and your signing key,
and revoke certificates. The confirmations prevent mistakes. They don't stop someone who has the token. There are no separate accounts,
so add another person's device only if they trust you with it.

**The part that accepts uploads runs in the same container, as the same user, as the part that holds your keys.** The earlier version kept them
apart. Import apps and signing files only from sources you trust, and let only people you trust reach the server.

- Keep both storages private and encrypt their backups. Never put them in Git, an image or a support request.
- Run one server for each pair of storages. Never start a copy of them on another machine.
- Allow the server's tag to reach only the devices it looks after, and only people you trust to reach the server, on port 443 alone.
- Use private HTTPS for any access from another machine. Tailscale's container, or [your own gateway](server-store.md#remote-access), handles
  the token, passwords and pairings, so use only one you control.
- Keep the Tailscale auth key out of Git, images and logs. After the first sign-in, a key that isn't reusable can't add another machine.
- Removing a device or deleting the server's files doesn't make the device forget the server. An Apple TV lists it under Remote App and Devices, where you can
  remove it. A pairing copied from the desktop app is listed as **Sidelight**, and removing it cuts off both.

### Back up

**Back up `/data` and `/state` together,** with the server stopped. Do it before you upgrade or change the team. The
second file holds your keys and Apple sign-ins, so keep both private.
If you use S3, back up the bucket at the same time.

```sh
docker compose stop
(umask 077; docker compose cp api:/data - > ~/sidelight-data.tar; docker compose cp api:/state - > ~/sidelight-state.tar)
docker compose start
```

**Keep a copy of your `.env` file with them.** Without its settings, a restored server refreshes nothing.

- **S3 doesn't replace the `/data` backup.** The list of managed apps is only in `/data`, on purpose: another server using the
  same bucket must not start changing your devices.
- **If `/data` is lost,** refreshes stop. With `/state` intact, choose **Install** for the exact version on the device, with the same
  install options, and the server takes the app back if its record matches. If the IPA was lost too, import the same file first.
- **If `/state` is lost, the server can't refresh or update the apps it already installed.** You also have to pair every device and sign in
  again. To manage such an app again, you'd have to delete it from the device with its data, or confirm replacing it.
- **If `tailscale-state` is lost,** create a new auth key and start again. Check that the server's name, and so its address, is the same. The
  devices stay paired.
- **`docker compose down --volumes` deletes all of them.**

**To restore a backup,** [get the server's files](#set-up-once) on the new server, add your `.env` file, and run `docker compose pull`.
That gets the newest version, which can read an older one's backup. To go back to an older version, put its number in `.env` first, such as
`SIDELIGHT_VERSION=1.5.0`, and restore a backup made with that version or an older one.
If you use Tailscale's container, put a new auth key in place first, as the backup doesn't hold its sign-in.
Then unpack both files **before you start it for the first time:**

```sh
docker compose run --rm -T --entrypoint tar api -xpf - -C / < ~/sidelight-data.tar
docker compose run --rm -T --entrypoint tar api -xpf - -C / < ~/sidelight-state.tar
docker compose up -d --no-build --wait
```

Your token, library, devices and Apple sign-ins are as they were. Don't run the old server as well, or both will refresh the same apps.

### Update the server

1. **Wait until nothing is queued or running** on the page, then [back up](#back-up).
2. **If you ever set anything with `export`,** put it in the [settings file](server-store.md#settings-file) first. A new terminal has forgotten it.
3. Get the new version and start it:

   ```sh
   curl -fsSL https://github.com/second-light/sidelight/releases/latest/download/sidelight-server.tar.gz | tar xz
   docker compose pull
   docker compose up -d --no-build --wait
   ```

Your settings, library and devices stay as they are. Your `.env` file isn't in the download, so it isn't replaced.

`docker compose pull` gets the newest release. To stay on one version, put its number, such as `SIDELIGHT_VERSION=1.5.0`, in the
[settings file](server-store.md#settings-file).

### Build it yourself

Get the code instead of the download, and use `docker compose build` wherever this guide says `docker compose pull`:

```sh
git clone https://github.com/second-light/sidelight.git
cd sidelight
echo SIDELIGHT_VERSION=local >> .env
docker compose build
```

That line names your own images `local`, so a published one never replaces them.

**If the build can't find an address such as `github.com`** although the server itself can, Docker is using a DNS server that its containers can't
reach. This happens in WSL with mirrored networking. Add your network's own DNS server to `/etc/docker/daemon.json`, for example
`{"dns": ["192.168.1.1"]}`, and restart Docker.

To update, wait and [back up](#back-up) as above, then run `git pull`, `docker compose build` and
`docker compose up -d --no-build --wait`.

### Upgrade from three images

Earlier builds had separate `sidelight-api` and `sidelight-worker` images. The new server uses the same storage.

1. **Wait until nothing is queued or running.** The new server doesn't read unfinished work from `/jobs`.
2. Stop the old version with the same Compose files you started it with, and don't add `--volumes`.
3. **Back up the `library`, `worker-state` and `jobs` volumes together,** and the S3 bucket if you use one.
4. Get the new version with `git pull`, then run `docker compose pull`. Drop `-f compose.worker.yaml` from your commands, because that file is gone.
5. Put the settings you used in the [settings file](server-store.md#settings-file), leaving out any you didn't use.
   `SIDELIGHT_ALLOW_DEVICE_WRITES=1` has to be there, or refreshes stop. `SIDELIGHT_TEAM_ID` and `SIDELIGHT_DEVICE_ADDRESS` must be **exactly
   as they were before,** as the server needs the same team setting to recognize your device. Keep it until every app has been refreshed
   or updated once. `SIDELIGHT_LIBRARY` and `SIDELIGHT_PORT` go there too.
6. Start with `docker compose up -d --no-build --wait`. Check that your token, library, device and refresh dates are as before.
   The command that prints the token is now `docker compose exec api sidelight-server token`.

**You can't go back by starting the old images on the upgraded storage.** Stop the new server and restore all the backups first. Anything
changed since then is lost.

## Limits

- **One owner token, with full access.** There are no separate users.
- **One job at a time** across all devices. A long install makes the others wait.
- **A device can't be renamed.** You can [remove it](#remove-a-device) and add it again, which means setting it up from the start.
- One copy of each library app on a device. The same app can be on several devices.
- iPhone and iPad need a computer with USB, once. The desktop app enrolls only a device that already trusts that computer, with no
  other iPhone or iPad plugged in. It connects straight to the server, so it won't work through a system proxy or an address that
  redirects.
- An Apple TV can be paired on the web page only if the server receives its announcements. `--for-server` works on macOS and Linux only.
- The desktop app can copy only an Apple TV pairing that was made with a code. The copy is shared, so the TV can't remove just one of them.
- An app can be [up to 1 GB, or about 100 MB through a Tailscale relay](#big-apps).
- Signing in and signing use the same outside [Anisette servers](apple-changes.md) as the desktop app, so the server isn't
  fully self-contained.
- An app being in the library doesn't mean that Apple or the device will accept it.

[See everything the server and the desktop app can do](server-and-desktop.md).

## What has been tested

**Nothing here has been tried with a real iPhone, iPad, Apple TV, Apple ID or Tailscale network.** The tests below use stand-ins for all
of them, with their own temporary storage. Those without a note need the images built first, in a copy of
the code, with `docker compose --env-file /dev/null build`.

| Command | What it checks |
| --- | --- |
| `python3 tools/test-store.py` | The library, access rules and storage across restarts |
| `python3 tools/test-worker.py` | Setup steps, sign-in replies, and installs, updates and refreshes with a stand-in for signing and devices. Add `--browser` to include the web page. That needs Chrome, Node.js and `playwright` |
| `node --test tools/test-library.mjs` | Which versions the library page shows as one app, and which is the latest. It needs no images |
| `python3 tools/test-store-migration.py` | An upgrade from the three old images, which must still be on the computer |
| `python3 tools/test-compose.py --docker` | The Compose files, and switching between the two ways to connect, with a stand-in for Tailscale |
| `python3 tools/test-tv-discovery.py` | Finding, choosing and cancelling a stand-in Apple TV on a Docker network, and a refused pairing. It also needs the Rust image that `apps/sidelight-server/Dockerfile` names, so `docker pull` it first |
| `tools/test-enrollment.sh` | The [offline rehearsal](server-enrollment.md#rehearse-without-a-device) of USB pairing. It needs no images |

Before relying on the server, check these yourself on each kind of device, with a test app **and your computer off**:

1. Install version A and open it.
2. Save something in the app, update to version B, and check that it's still there.
3. Refresh B and check that its expiry date moves later.
4. Restart the server and let one automatic refresh happen.
5. With several devices, switch one off and check that the others still refresh.
6. Pair an iPhone or iPad through the server's Tailscale address. That uses a special connection that hasn't been tried through Tailscale yet.
7. From a device or person your access rules leave out, check that the server's page doesn't open.
8. From a device that can open the page, check that `http://` and the server's Tailscale name with `:8081` at the end doesn't open.
9. If you copied an Apple TV pairing from the desktop app, check that both can still refresh their own apps on that TV, and try both at about the same time.

If you also use the desktop app, check that the server hasn't changed it:

1. With no server set up, the desktop app starts, installs and refreshes as usual, and shows no server errors.
2. After pairing, its devices, Apple sign-ins and Auto Refresh list are the same as before. They are also unchanged after
   a pairing that is cancelled or fails.
3. With the server switched off, the desktop app still starts, installs and refreshes.
4. With both running, each refreshes a different app, and neither changes the other's.

The [architecture decisions](adr/README.md) explain the design.
