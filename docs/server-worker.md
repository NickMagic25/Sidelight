# Install and refresh from the server

The Linux server installs, updates and refreshes apps on your iPad **with every desktop computer switched off**. A
separate container, the worker, signs each app and sends it to the device over Tailscale.

You need the Sidelight desktop app once, to introduce the iPad to the server over USB. After that, use the web page or the
API, and leave the computer off.

**The server is optional.** The desktop app works by itself without one, and keeps working as before if you add one. You can
[use both](#using-the-desktop-app-as-well), each looking after its own apps.

> **Not yet proved on a real device.** The automated tests use stand-ins for the device, Apple and Tailscale. Use a test
> iPad and an app you can afford to lose until you have seen an install, an update and a refresh work with your computer off.

## What you need

- A Linux server that stays on, with Docker and Compose, and the [library](server-store.md) running on it. Docker Desktop on
  the computer you use for setup won't do, because it stops with that computer.
- **An HTTPS address for the library** with a certificate your computer trusts. [Set this up first](server-store.md#two-images).
  Enrollment sends the owner token and the pairing through it, so plain HTTP isn't accepted.
- An iPad with iPadOS 17.4 or later, Developer Mode on, and the Tailscale app signed in and connected.
- For enrollment only, a computer with a USB cable and the Sidelight desktop app [built from this branch](../BUILDING.md).
  Released versions don't have this step.
- An Apple ID to sign apps with.

## Set up once

Run the server commands from the repository root on the server, in a private terminal that isn't being recorded. If your
library uses S3, add `-f compose.s3.yaml` after `-f compose.yaml` in every Compose command.

### 1. Build and start the worker

```sh
docker compose -f compose.yaml -f compose.worker.yaml build
docker compose -f compose.yaml -f compose.worker.yaml up -d --no-build --pull never
```

This also rebuilds the library's images, which need to match the worker. The worker isn't ready for work yet, and can't
change anything on an iPad until step 5.

### 2. Enroll the iPad

This gives the server **its own** pairing with the iPad. Pairing can allow more than refreshing apps, so enroll only with a
server you control. The computer's own trust record isn't copied.

1. **On the computer**, plug in only this iPad, unlock it and tap Trust if asked. In Sidelight, open
   **Settings → Self-hosted library → Set up iPad**.
2. **On the server**, start the receiver. Replace `store.example` with the host name from your HTTPS address, without
   `https://` or a port. It prints a one-time code and waits three minutes.

   ```sh
   docker compose -f compose.yaml -f compose.worker.yaml exec worker \
     sidelight-enroll receive /state/enrollment store.example
   ```

3. **In Sidelight**, enter the HTTPS address, the [owner token](server-store.md#start-locally) and the one-time code. Check
   the address and iPad shown, then press **Allow pairing**. The token is used for this step and isn't saved.
4. **On the iPad**, approve the prompt to trust the server.
5. Wait until both the app and the server say the pairing is saved, then unplug the iPad. Closing the window during pairing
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

Open the link this prints and sign in **as the same Tailscale user as the iPad**. The server gets its own node, which must
not have a tag.

```sh
docker compose -f compose.yaml -f compose.worker.yaml exec worker \
  sidelight-enroll link /state/enrollment
```

Now check the connection. Enter the iPad's address from the Tailscale app when asked. This installs nothing.

```sh
docker compose -f compose.yaml -f compose.worker.yaml exec worker \
  sidelight-enroll probe /state/enrollment
```

**Shut down the computer you used for enrollment and run the check again.** Go on only if it still passes.

### 4. Sign in to Apple

The server keeps its own sign-in. Nothing is copied from Sidelight on a desktop. The password isn't shown as you type it.

```sh
docker compose -f compose.yaml -f compose.worker.yaml exec worker sidelight-cli account login
```

Then print the ID of the team that will sign your apps:

```sh
docker compose -f compose.yaml -f compose.worker.yaml exec worker \
  grep -o '"team_id": *"[A-Z0-9]*"' /state/config/Sidelight/accounts.json
```

This shows the first team Apple listed when you signed in. If your account has several, check that it's the one you want.
Don't print or share the rest of that file, because it holds the Apple session.

### 5. Allow device changes

Set these before starting Compose, and keep the first three for later runs. The third is your permission for the server to
change apps on the iPad. The fourth lets it create a signing certificate, which a new server needs for its first install.

```sh
export SIDELIGHT_DEVICE_ADDRESS=100.64.0.1   # the iPad's Tailscale address
export SIDELIGHT_TEAM_ID=ABCDE12345
export SIDELIGHT_ALLOW_DEVICE_WRITES=1
export SIDELIGHT_ALLOW_NEW_CERTIFICATE=1     # for the first install only
docker compose -f compose.yaml -f compose.worker.yaml up -d --no-build --pull never --wait
```

Open the library. The iPad should be shown as ready. If not, the page gives the reason.

The first install also registers the iPad and the app's ID with your Apple team. Once it has worked, run
`unset SIDELIGHT_ALLOW_NEW_CERTIFICATE` and the same `up` command again. The server never revokes a certificate.

Set the other three again before any later `up` command, or the server stops changing apps.

**Changing the team or enrolling again counts as a new device.** Refreshes pause for apps installed before that, and the page
marks them **Paused**. [Back up first](#keep-it-safe).

- **If you didn't mean to change it,** put the earlier team ID or `/state` backup back. Refreshes then carry on by themselves.
- **If you did,** choose **Stop managing** for the earlier copy, then **Install** the app again. A different team makes a second,
  separate copy that starts empty.

## Everyday use

| Action | When it's offered | What it does |
| --- | --- | --- |
| **Install** | The server isn't managing this app yet | Signs the chosen version and installs it. **Refresh automatically** is on unless you turn it off |
| **Update** | Another version of the app is managed | Installs the chosen version in its place. This can be an older version |
| **Refresh** | This exact version is managed | Renews it so that it keeps opening |
| **Stop managing** | The app is managed | Ends refreshes and lets you delete that IPA from the library. The app stays on the iPad until it expires |

The server does one thing at a time. With **Refresh automatically** on, it normally renews an app 2 days before it expires. For profiles with fewer than 6 days left, it schedules renewal after two thirds of the remaining time. The
library shows when that is. If a refresh doesn't work:

- **The iPad, Apple or the worker can't be reached:** it tries again within the hour. Once the app has expired, it tries every
  6 hours, so an iPad that was away is still renewed when it comes back.
- **Apple returns the same expiry date:** it waits until 2 days before that date, then tries within the hour.
- **Something needs you,** such as an ended Apple sign-in: refreshes for that app pause. Fix it, then choose **Refresh**.

**Going back to an older version isn't always safe.** iPadOS may refuse it, and the older app may not be able to read data
saved by the newer one. Back up anything important first. **Set as default** is different: it only changes which file
other clients download, and never touches the iPad.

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
| `queued`, `running` | Work is waiting or under way | Wait. Keep the iPad on Wi-Fi with Tailscale on |
| `succeeded` | The app and its new expiry date were checked on the iPad | Nothing |
| `needs_attention` | The server stopped because it needs a person | Read the reason on the page, fix it, then start the action again |
| `uncertain` | The connection was lost while the iPad was being changed, so the result isn't known | **Look at the iPad first.** Open the app and check its version, then follow the steps below |

The server never retries an uncertain operation by itself, and stops refreshing that app automatically until you act. Once
you've looked at the iPad:

- **After a refresh,** choose **Refresh** again.
- **After an update,** choose **Update** for the version you want, even if it's already there.
- **After a first install,** choose **Install** again for the same version, whether or not the app is there. If it is, the
  server checks that it's exactly the copy it sent and starts managing it, without installing it again.

**The server takes back an app only if it can prove it's the same copy.** Before each install, it saves a record of what it's
sending in `/state`. The IPA, iPad, team, version and signing profile must all match, and the app must not have expired. If
anything differs, it leaves the app alone and says so. You don't need to delete the app.

**Refresh** and **Update** use the same records, but less strictly. They go ahead only if the server put the version now on the
iPad there. An expired app can still be refreshed.

An automatic refresh also stops if the iPad omits the installed copy identifier or the app was reinstalled since the server last handled it, even at the same version. Choosing
**Refresh** yourself confirms that the server should replace that copy. If the iPad continues to omit the identifier, each
renewal needs manual confirmation.

Common reasons for needing attention:

- **The iPad can't be reached.** Join a Wi-Fi network and turn Tailscale on. Mobile data alone
  [isn't enough](refresh-from-anywhere.md).
- **Apple ended the sign-in.** Repeat the `account login` command from step 4, then start the action again.
- **The Tailscale sign-in ran out.** It lasts 180 days by default. Renew the server's node or turn off its key expiry in the
  Tailscale admin console.
- **The app on the iPad isn't one the server can recognize as its own** (`app_conflict`, or `version_mismatch` after a refresh).
  The server changes nothing. What to do depends on what happened:
  - **An automatic refresh stopped, and the version is the same:** choose **Refresh** if the server should look after the app.
  - **An update from the server ended as `uncertain`:** choose **Update** on the version that's on the iPad.
  - **Something else installed or updated it:** choose **Stop managing** if it's offered, and keep using whatever installed it.
- **The app is too big for the connection.** Installing or signing again can send up to 100 MB through a Tailscale relay, or
  1 GB over a direct connection. A refresh that only renews the profile isn't limited.
- **Apple limits.** A free Apple ID's apps last 7 days, with at most 3 apps on a device.
  [More about the limits](troubleshooting.md#limits-of-a-free-apple-id).

## Keep it safe

| Storage | Holds | If someone copies it |
| --- | --- | --- |
| Worker `/state` | The iPad pairing, Tailscale node, Apple session, signing keys and records of the apps it installed | They may be able to reach your iPad and use your Apple session |
| `/jobs` | Current work and app files, shared by the API and worker | They can see what you install |
| API `/data` | The owner token, the list of apps the server manages and, without S3, your IPAs | They can use the library and install apps on your iPad |

- Keep all three private and encrypt their backups. Never put them in Git, an image or a support request.
- Run one worker for each `/state`. Never start a copy of it on another server.
- **Back up `/data` and `/state` together,** before you upgrade, change the team or enroll again. Stop the API and worker first.
- **S3 doesn't replace the `/data` backup.** The list of managed apps is only in `/data`, on purpose: another server using the
  same bucket must not start changing your iPad.
- **If `/data` is lost,** refreshes stop. With `/state` intact, choose **Install** for the exact version on the iPad, and the
  server takes the app back if its record matches. If the IPA was lost too, import the same file first.
- **`docker compose down --volumes` can delete the pairing, sign-ins and install records.** You would have to enroll again.
- **If `/state` is lost, the server can't refresh or update the apps it already installed.** The records are in
  `/state/enrollment/apps`. The server could install such an app again only after it was deleted from the iPad, along with its
  data, so keep that backup.
- Anyone with the owner token can install apps on the iPad. Use [private HTTPS](server-store.md#two-images) for any access
  from another machine.
- Enroll only through an HTTPS address and gateway you control. They handle the token and the pairing traffic.
- Deleting the server's files doesn't make the iPad forget the server.

## Limits

- One iPad per server. iPhone and Apple TV aren't supported here.
- Enrollment needs a computer with a USB port, once. The iPad can't be enrolled while plugged into the server.
- The desktop app enrolls only an iPad that already trusts that computer, with no other iPad plugged in. It connects straight
  to the server, so it won't work through a system proxy or an address that redirects.
- The library doesn't look for new versions. Import each IPA yourself, then choose **Update**.
- Signing in and signing use the same outside [Anisette servers](apple-changes.md) as the desktop app, so the server isn't
  fully self-contained.
- An IPA being in the library doesn't mean that Apple or the iPad will accept it.

## What has been tested

The [offline rehearsal](server-enrollment.md#rehearse-without-a-device) covers enrollment with stand-in streams, and
`python3 tools/test-store.py` covers the library. Neither uses a real device, Apple account or Tailscale network.

To exercise all three local images, run `python3 tools/test-worker.py`. It gives the worker no network, checks that the real executor rejects an invalid enrollment, then substitutes a stand-in for signing and device delivery to test install, update, profile expiry, restart and opt-out. Its disposable volumes are separate from your library.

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
