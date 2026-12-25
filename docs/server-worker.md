# Install and refresh from the server

The Linux server installs, updates and refreshes apps on your iPhone or iPad **with every desktop computer switched off**. A
separate container, the worker, signs each app and sends it to the device over Tailscale.

You need the Sidelight desktop app once, to introduce the device to the server over USB. After that, use the web page or the
API, and leave the computer off.

**The server is optional.** The desktop app works by itself without one, and keeps working as before if you add one. You can
[use both](#using-the-desktop-app-as-well), each looking after its own apps.

> **Not yet proved on a real device.** The automated tests use stand-ins for the device, Apple and Tailscale. Use a test
> device and an app you can afford to lose until you have seen an install, an update and a refresh work with your computer off.

## What you need

- A Linux server that stays on, with Docker and Compose or Kubernetes, and the [library](server-store.md) running on it. Docker Desktop on
  the computer you use for setup won't do, because it stops with that computer.
- **An HTTPS address for the library** with a certificate your computer trusts. [Set this up first](server-store.md#two-images).
  Enrollment sends the owner token and the pairing through it, so plain HTTP isn't accepted.
- An iPhone or iPad with iOS or iPadOS 17.4 or later, Developer Mode on, and the Tailscale app signed in and connected.
- For enrollment only, a computer with a USB cable and the Sidelight desktop app [built from this branch](../BUILDING.md).
  Released versions don't have this step.
- An Apple ID to sign apps with.

## Set up once

**On Kubernetes,** follow the [Kubernetes guide](../deploy/kubernetes/README.md) for the server commands and settings. The steps on
the computer, the device and the web page are the same as here.

Run the server commands from the repository root on the server, in a private terminal that isn't being recorded. If your
library uses S3, add `-f compose.s3.yaml` after `-f compose.yaml` in every Compose command.

### 1. Build and start the worker

```sh
docker compose -f compose.yaml -f compose.worker.yaml build
docker compose -f compose.yaml -f compose.worker.yaml up -d --no-build --pull never
```

This also rebuilds the library's images, which need to match the worker. The worker isn't ready for work yet, and can't
change anything on a device until step 5.

**Now choose how to do steps 2 to 4:** on the web page, described next, or [in a terminal](#2-enroll-the-iphone-or-ipad). Both end
in the same place.

### Steps 2 to 4 on the web page

This is off unless you allow it. While it's on, **anyone with the owner token can pair a device with the server and connect the
server to Tailscale**, so turn it off again when you finish. Someone still has to approve the pairing on the device itself.

```sh
export SIDELIGHT_ALLOW_WEB_SETUP=1
docker compose -f compose.yaml -f compose.worker.yaml up -d --no-build --pull never
```

Open the library at its HTTPS address and choose **Set up device**. Keep the page open during each step, because reloading it
cancels the step.

1. **Pair over USB.** Pairing can allow more than refreshing apps, so use only a server you control. On the computer, plug in only
   this device, unlock it and tap Trust if asked. In Sidelight, open **Settings → Self-hosted library → Set up iOS device**. On the
   page, choose **Get a code**. In Sidelight, enter the address shown on the page, the [owner token](server-store.md#start-locally)
   and the code within three minutes, press **Allow pairing**, then approve the prompt on the device.
2. **Connect to Tailscale.** Choose **Connect to Tailscale**, then **Open Tailscale**, and sign in **as the same Tailscale user as the
   device**. Don't give the server a tag. If the page later says this sign-in ended or needs approval, fix what it says and choose
   **Connect again**.
3. **Check the connection.** Unplug the device and keep it on Wi-Fi. Enter its address from the Tailscale app and choose **Check
   connection**. This installs nothing. If it passes, the server saves the address. **Then shut down the computer and
   check again.** Go on only if it still passes. After you reload the page, this step no longer shows as done, but the address is
   still saved.
4. **Sign in with an Apple Account.** Read [step 4](#4-sign-in-to-apple) first. It explains who can see your password and how several
   accounts work.

Then turn web setup off with `unset SIDELIGHT_ALLOW_WEB_SETUP` and go to [step 5](#5-allow-device-changes), which can only be done
where the server is deployed. You don't need to set the device's address there.

### 2. Enroll the iPhone or iPad

This gives the server **its own** pairing with the device. Pairing can allow more than refreshing apps, so enroll only with a
server you control. The computer's own trust record isn't copied.

1. **On the computer**, plug in only this device, unlock it and tap Trust if asked. In Sidelight, open
   **Settings → Self-hosted library → Set up iOS device**.
2. **On the server**, start the receiver. Replace `store.example` with the host name from your HTTPS address, without
   `https://` or a port. It prints a one-time code and waits three minutes.

   ```sh
   docker compose -f compose.yaml -f compose.worker.yaml exec worker \
     sidelight-enroll receive /state/enrollment store.example
   ```

3. **In Sidelight**, enter the HTTPS address, the [owner token](server-store.md#start-locally) and the one-time code. Check
   the address and device shown, then press **Allow pairing**. The token is used for this step and isn't saved.
4. **On the device**, approve the prompt to trust the server.
5. Wait until both the app and the server say the pairing is saved, then unplug the device. Closing the window during pairing
   requests cancellation and keeps the result visible.

If it's cancelled or times out, run the receiver again for a new code. If the app says the result is unknown, look at the
server first: when it says the pairing was saved, carry on to
[Tailscale](#3-connect-the-server-to-tailscale). The server never replaces a saved pairing.

**If the receiver says it `cannot create private enrollment socket`,** an earlier one may still be running, or was cut off
and left its socket file behind. A running receiver stops by itself after three minutes and removes the file, so wait and try
again. If the message stays, check that the library shows no work in progress. Then restart the worker, which ends any
receiver still running, and remove only that file:

```sh
docker compose -f compose.yaml -f compose.worker.yaml restart worker
docker compose -f compose.yaml -f compose.worker.yaml exec worker rm -f /jobs/enroll.sock
```

If you can't use the desktop app, there is a [manual way with a Mac and SSH](server-enrollment.md#supervised-trial).

### 3. Connect the server to Tailscale

Open the link this prints and sign in **as the same Tailscale user as the device**. The server gets its own node, which must
not have a tag.

```sh
docker compose -f compose.yaml -f compose.worker.yaml exec worker \
  sidelight-enroll link /state/enrollment
```

Now check the connection. Enter the device's address from the Tailscale app when asked. This installs nothing.

```sh
docker compose -f compose.yaml -f compose.worker.yaml exec worker \
  sidelight-enroll probe /state/enrollment
```

**Shut down the computer you used for enrollment and run the check again.** Go on only if it still passes.

### 4. Sign in to Apple

Open the library over HTTPS and choose **Apple Account** to sign in with your Apple ID. The page refuses this over plain HTTP,
except at `localhost`. If Apple asks for a code, type it within three minutes, or ask for a text instead. If the code is wrong,
the page says so and you can try again. When Apple ends the sign-in later, sign in again the same way.

**Your Apple password passes through your gateway and the web and API containers** on its way to the worker. They don't keep it.
Sign in only on a server you control, over HTTPS. Nothing is copied from Sidelight on a desktop, and its sign-ins don't change.

If you'd rather keep the password out of the web and API containers, sign in from a terminal instead. It isn't shown as you
type it.

```sh
docker compose -f compose.yaml -f compose.worker.yaml exec worker sidelight-cli account login
```

**If you use several accounts or teams,** the one you select is used for new installs. An app already installed keeps the team that
signed it, so switching doesn't affect its refreshes. Stay signed in to every account that has apps on the device: signing out
of one stops refreshes for its apps. If your account has several teams, choose one under **Details** before the first
install.

### 5. Allow device changes

Set these before starting Compose. `SIDELIGHT_ALLOW_DEVICE_WRITES` is your permission for the server to change apps on the
device. `SIDELIGHT_ALLOW_NEW_CERTIFICATE` lets it create a signing certificate, which each Apple team needs for its first
install.

```sh
export SIDELIGHT_DEVICE_ADDRESS=100.64.0.1   # the device's Tailscale address. Leave this out if you used the web page
export SIDELIGHT_ALLOW_DEVICE_WRITES=1
export SIDELIGHT_ALLOW_NEW_CERTIFICATE=1     # for the first install only
docker compose -f compose.yaml -f compose.worker.yaml up -d --no-build --pull never --wait
```

Open the library. The device should be shown as ready. If not, the page gives the reason.

The first install also registers the device and the app's ID with your Apple team. Once it has worked, run
`unset SIDELIGHT_ALLOW_NEW_CERTIFICATE` and the same `up` command again. The server never revokes a certificate.

Set the others again before any later `up` command, or the server stops changing apps. If you set the device's address here, it's
used instead of the one the page saved.

**To make the server sign for one team only,** also set `SIDELIGHT_TEAM_ID` to its 10-character ID. This is optional. It
overrides the team selected on the page, for every app. If you set it, keep it set.

**Adding, changing or removing `SIDELIGHT_TEAM_ID`, or enrolling again, counts as a new device.** Refreshes pause for apps installed before that, and the page
marks them **Paused**. [Back up first](#keep-it-safe).

- **If you didn't mean to change it,** put the earlier setting or `/state` backup back. Refreshes then carry on by themselves.
- **If you did,** choose **Stop managing** for the earlier copy, then **Install** the app again. A different team makes a second,
  separate copy that starts empty.

## Everyday use

| Action | When it's offered | What it does |
| --- | --- | --- |
| **Install** | The server isn't managing this app yet | Signs the chosen version and installs it. **Refresh automatically** is on unless you turn it off |
| **Update** | Another version of the app is managed | Installs the chosen version in its place. This can be an older version |
| **Refresh** | This exact version is managed | Renews it so that it keeps opening |
| **Stop managing** | The app is managed | Ends refreshes and lets you delete that IPA from the library. The app stays on the device until it expires |

Before the first install, open **Install options** to choose a name, [add-ons](#choose-which-add-ons-to-keep), file sharing,
Game Mode, ProMotion or iPad full screen. The server keeps those settings for every update and refresh.
**You can't change them afterwards** while the app stays on the device. The original IPA in the library stays unchanged.

Open **Apps and profiles on the device** to see sideloaded apps, their expiry dates and the current, expired and replaced
profiles. The page shows the model, system version and Developer Mode when the device reports them. The list is read-only.
It includes apps installed outside the server. The server can manage only its own installations.

The server does one thing at a time. With **Refresh automatically** on, it normally renews an app 2 days before it expires. For profiles with fewer than 6 days left, it schedules renewal after two thirds of the remaining time. The
library shows when that is. If a refresh doesn't work:

- **The device, Apple or the worker can't be reached:** it tries again within the hour. Once the app has expired, it tries every
  6 hours, so a device that was away is still renewed when it comes back.
- **Apple returns the same expiry date:** it waits until 2 days before that date, then tries within the hour.
- **Something needs you,** such as an ended Apple sign-in: refreshes for that app pause. Fix it, then choose **Refresh**.

**Going back to an older version isn't always safe.** The device may refuse it, and the older app may not be able to read data
saved by the newer one. Back up anything important first. **Set as default** is different: it only changes which file
other clients download, and never touches the device.

### Choose which add-ons to keep

Under **Add-ons to keep**, uncheck the extensions, Watch apps or App Clips you don't use. For example, keep the widget
checked and uncheck a share extension to save an App ID. Leaving out a Watch app also removes its own extensions.

- The server matches folders by their exact names. A later update keeps any new or renamed add-ons. If an omitted
  folder goes away and then returns, the server still leaves it out.
- **Remove all add-ons** leaves out even new ones. You can still use this switch if no individual list is available,
  including for older uploads, ambiguous file names or very large lists. Uploading an existing file again doesn't
  replace its saved details.
- If you chose individual add-ons, the worker checks the names it unpacked against the library before signing.
  When the list is missing or the names disagree, the server leaves the installed copy alone. Choose a version with
  a readable list. A version that has no add-ons is fine.
- **Register only the main app** uses one provisioning profile for the app and every add-on you keep. An extension may
  need its own permissions to work, so leave this off unless you know the app supports it.

### When the app is in use

Installing an app closes it, so the server checks before it does that on its own:

- **An automatic update** waits until the app isn't in use, however long that takes. It looks again about every half hour.
- **An automatic refresh** usually renews the app without closing it, so it doesn't check. If the app has to be installed again, the
  refresh waits too, but only until 24 hours before the app runs out.
- **Anything you start yourself** goes ahead without checking.

While it waits, the page says the app is in use, or that the server couldn't check. You don't need to do anything except close the
app. To check, the server reads the device's activity log for a few seconds and keeps none of it. An app that's open but doing
nothing may not show up as in use.

### Expiry reminders

The page lists managed apps that expire in the next 48 hours. On a supported browser, turn on **Browser reminders**
to receive a notification while the tab is open and awake. Notifications omit app names. Closing the tab or signing
out turns them off. Server refreshes keep running when the browser is closed.

## Get apps from a link

Open **Sources** in the library and paste a public `https://` link to one of these:

- an `.ipa` or `.tipa` file
- a GitHub repository, for its latest stable release by default. To include test versions, turn on **Include GitHub pre-releases** before previewing the repository. This also applies to future checks for that subscription.
- an AltStore-style source

Choose the app and import it, then install it as usual. The link can't contain a password, a token or anything after a `?`.
Private repositories and addresses on your own network don't work. Following compares version numbers inside the IPA.
If a second beta or a final release uses the same version number, import that build manually. Automatic GitHub device
updates also require a numeric release tag matching that version, optionally starting with `v`.

**Follow this app** checks a GitHub repository or source every 6 hours and imports newer versions into the library. It doesn't
change your device. You can follow up to 64 apps. Old versions are never deleted by themselves, so check your storage now and then.

**To update the device automatically too,** install the followed version first, then choose **Set up device updates**.

- **Only do this for a publisher you trust.** The server checks that the file matches the source's checksum. It can't check what the
  app does.
- An automatic update waits while you're [using the app](#when-the-app-is-in-use).
- A version is only installed if the source gives a SHA-256 checksum and its number is plainly higher, such as `1.3` after `1.2`.
- The server queues an update when the worker is free. If the device is asleep or the app is in use, the server
  checks again after about 30 minutes. Turning off device updates or unfollowing the source cancels deferred attempts.
  An update already in progress can still finish. A result marked **uncertain** needs your attention.
- If an imported IPA can't be read or its add-ons can't be verified, the worker skips that version. The installed copy
  keeps its renewal schedule. The next verified release can still update it.
- If the source checksum or app identity doesn't match during import, device updates turn off for that app and the page says why.
  Check it, then turn them on again.

[ADR 0008](adr/0008-apps-from-links.md) explains these limits.

## Using the desktop app as well

Setting up a server doesn't change anything in the desktop app. Its devices, Apple sign-ins, Auto Refresh list and buttons
stay as they are, and it never waits for the server. The server doesn't know about apps installed from the desktop, and the
desktop doesn't know about apps installed by the server.

**Let only one of them refresh each app.** If both do, each can replace the other's signature, and neither knows what the
other did. The same goes for the desktop's automatic [App Updates](app-updates.md).

The server has only a partial safeguard. If a desktop with the same Apple team puts a **different version** over the server's
copy, the server leaves it alone. If it puts the **same version** there, automatic refreshes stop, but choosing **Refresh** or
**Update** yourself replaces that copy.

- **An app installed from the desktop is best left there.** With the same Apple team, the server won't take over the desktop's
  copy. With a different team, it installs a second, separate copy that starts empty. For that one, turn on refreshing on the
  server only.
- **To move an app to the desktop,** choose **Stop managing** on the server, then install it from the desktop with Auto
  Refresh on. With a different team, this also makes a second copy.

**If you use the same Apple ID on both,** they share Apple's limit on signing certificates. The server's certificate is named
**Sidelight Server**. The desktop never picks it by itself, but if it runs out of its own to replace, it may show
**Too many certificates** with the server's in the list. Don't choose **Sidelight Server** unless you're ready to install the
server's apps again, because they stop opening. A separate Apple ID for the server avoids this.

## If something needs you

| Status | What it means | What to do |
| --- | --- | --- |
| `queued`, `running` | Work is waiting or under way | Wait. Keep the device on Wi-Fi with Tailscale on |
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

- **The device can't be reached.** Join a Wi-Fi network and turn Tailscale on. Mobile data alone
  [isn't enough](refresh-from-anywhere.md).
- **Apple ended the sign-in.** Choose **Apple Account** on the page and sign in again with the account
  that signed the app, then start the action again.
- **The Tailscale sign-in ran out.** It lasts 180 days by default. If web setup is on, run **Check connection** in **Server setup**, then
  choose **Connect again**. Otherwise, run the `link` command from [step 3](#3-connect-the-server-to-tailscale) again. To stop it
  running out, turn off key expiry for the server's node in the Tailscale admin console.
- **The app on the device isn't one the server can recognize as its own** (`app_conflict`, or `version_mismatch` after a refresh).
  The server changes nothing. What to do depends on what happened:
  - **An automatic refresh stopped, and the version is the same:** choose **Refresh** if the server should look after the app.
  - **An update from the server ended as `uncertain`:** choose **Update** on the version that's on the device.
  - **Something else installed or updated it:** choose **Stop managing** if it's offered, and keep using whatever installed it.
- **The app can't be installed on this device** (`ipa_invalid`). The file may be damaged or made for another kind of device, such as
  an iPad-only app on an iPhone. Import a copy made for yours.
- **The app is too big for the connection.** Installing or signing again can send up to 100 MB through a Tailscale relay, or
  1 GB over a direct connection. A refresh that only renews the profile isn't limited.
- **Apple limits.** A free Apple ID's apps last 7 days, with at most 3 apps on a device.
  [More about the limits](troubleshooting.md#limits-of-a-free-apple-id).

## Keep it safe

| Storage | Holds | If someone copies it |
| --- | --- | --- |
| Worker `/state` | The device pairing, Tailscale node, Apple session, signing keys and records of the apps it installed | They may be able to reach your device and use your Apple session |
| `/jobs` | Current work and app files, shared by the API and worker | They can see what you install |
| API `/data` | The owner token, the lists of apps the server manages and follows, and, without S3, your IPAs | They can use the library and install apps on your device |

- Keep all three private and encrypt their backups. Never put them in Git, an image or a support request.
- Run one worker for each `/state`. Never start a copy of it on another server.
- **Back up `/data` and `/state` together,** before you upgrade, change the team or enroll again. Stop the API and worker first.
- **S3 doesn't replace the `/data` backup.** The list of managed apps is only in `/data`, on purpose: another server using the
  same bucket must not start changing your device.
- **If `/data` is lost,** refreshes stop. With `/state` intact, choose **Install** for the exact version on the device, with the same install options, and the
  server takes the app back if its record matches. If the IPA was lost too, import the same file first.
- **`docker compose down --volumes` can delete the pairing, sign-ins and install records.** You would have to enroll again.
- **If `/state` is lost, the server can't refresh or update the apps it already installed.** The records are in
  `/state/enrollment/apps`. The server could install such an app again only after it was deleted from the device, along with its
  data, so keep that backup.
- Anyone with the owner token can install apps on the device. Use [private HTTPS](server-store.md#two-images) for any access
  from another machine.
- Enroll only through an HTTPS address and gateway you control. They handle the token and the pairing traffic.
- Deleting the server's files doesn't make the device forget the server.

## Limits

- One iPhone or iPad per server. Apple TV isn't supported here.
- The desktop app can do more. See [what the server can do, compared with the desktop app](server-and-desktop.md).
- Enrollment needs a computer with a USB port, once. The device can't be enrolled while plugged into the server.
- The desktop app enrolls only a device that already trusts that computer, with no other iPhone or iPad plugged in. It connects straight
  to the server, so it won't work through a system proxy or an address that redirects.
- Signing in and signing use the same outside [Anisette servers](apple-changes.md) as the desktop app, so the server isn't
  fully self-contained.
- Only `.ipa` and `.tipa` files can be imported. Tweaks and other formats, such as `.deb` and `.dylib`, can't.
- The server never puts its signing key in an app. SideStore and AltStore get one when the desktop app installs them, so install
  those from the desktop.
- An app being in the library doesn't mean that Apple or the device will accept it.

## What has been tested

The [offline rehearsal](server-enrollment.md#rehearse-without-a-device) covers enrollment with stand-in streams, and
`python3 tools/test-store.py` covers the library. Neither uses a real device, Apple account or Tailscale network.

To exercise all three local images, run `python3 tools/test-worker.py`. It gives the worker no network, starts and cancels a real web setup step, previews a link without downloading it, reads a made-up Apple account and checks that the real executor rejects an invalid enrollment. It then substitutes a stand-in for signing and device delivery to test install, update, profile expiry, restart and opt-out. Its disposable volumes are separate from your library.

To include the web page, run `python3 tools/test-worker.py --browser` with Chrome, Node.js and the `playwright`
package available to Node. The browser opens the real proxy on loopback, gets and cancels a pairing code,
then uses a stand-in for Apple and the device. It tests the SMS option, a rejected code, the retry, install options,
an update and a refresh. It never needs your credentials.

For Kubernetes, `python3 deploy/kubernetes/test.py --docker` runs the three containers with one shared network and volume, as in the
Pod. It checks storage, sign-in rules, the start of an enrollment, and that web setup is off by default. It uses Docker, not a
cluster. The [Kubernetes guide](../deploy/kubernetes/README.md#maintenance-and-offline-checks) lists what it needs.

Before relying on the server, check these yourself with a test app **and your computer off**:

1. Install version A and open it.
2. Save something in the app, update to version B, and check that it's still there.
3. Refresh B and check that its expiry date moves later.
4. Restart the server and let one automatic refresh happen.

If you also use the desktop app, check that the server hasn't changed it:

1. With no server set up, the desktop app starts, installs and refreshes as usual, and shows no server errors.
2. After enrolling, its devices, Apple sign-ins and Auto Refresh list are the same as before. They are also unchanged after
   an enrollment that is cancelled or fails.
3. With the server switched off, the desktop app still starts, installs and refreshes.
4. With both running, each refreshes a different app, and neither changes the other's.

[ADR 0005](adr/0005-headless-device-worker.md) explains the design.
