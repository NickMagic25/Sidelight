# Run the Sidelight library in Docker

Keep several builds of an app, give other clients one authenticated download link and switch that link back to an older IPA when needed. The web page and the server run in separate containers. The web proxy serves both the page and the API at one address, including for native clients. See also the [Kubernetes deployment](../deploy/kubernetes/README.md).

**The same server can also install, update and refresh apps on your iPhones, iPads and Apple TVs, with every desktop computer switched off.** You [set up each device once](server-worker.md). This page covers the library, which works without any device. See the [architecture decisions](adr/README.md) for why.

## Start locally

Get this branch with `git clone --branch sidelight-server/self-hosted-store https://github.com/NickMagic25/Sidelight.git` or use an existing checkout of the branch. Run these commands from the repository root with Docker and Compose available.

```sh
docker compose build
docker compose up -d --no-build --pull never --wait
docker compose exec api sidelight-server token
```

Open [the library](http://127.0.0.1:8787/). In the browser's sign-in dialog, enter **sidelight** as the username and the printed token as the password. To let several people sign in with their own accounts, [connect an identity provider](users.md). Select **Import IPA** or drop a trusted `.ipa` or `.tipa` file on the page. Other formats aren't accepted.

The token grants full access, including deletion, and control of every device you add. Keep it out of messages, URLs, logs and source control. Browsers can retain a Basic sign-in across tabs. Use a private browsing session on a shared computer and close all its private windows afterwards.

- To change the local port, set `SIDELIGHT_PORT` in your environment before starting Compose. Only the web port is published, on loopback.
- Check health with `docker compose ps` and storage problems with `docker compose logs api`.
- Stop with `docker compose down` to keep the volume. **Adding `--volumes` deletes both named volumes: the token, any local archives, device pairings, Apple sign-ins and signing keys.**
- Use the same Compose project name, storage settings and file arguments for subsequent commands. Rebuild the local images with `docker compose build` after changing branches. No registry or public image is required.

## Install, update and refresh on your devices

[Set up a device](server-worker.md) once, then use **Install**, **Update** and **Refresh** in the library or call the API. The server signs the app, sends it to the device and renews it before it expires. A computer is needed once for each device, to pair it. The desktop app also keeps working on its own, and you can [use both](server-worker.md#using-the-desktop-app-as-well). Until a device is ready, the page says what is missing.

You can still download an IPA and use it with another tool.

## Share and roll back downloads

Import each release separately. Every distinct archive has its own SHA-256 ID, even if two carry the same version and build number. Uploading an identical file returns a duplicate warning.

1. Select a build and choose **Set as default**. Copy its download link for a client you trust. Use a private HTTPS origin reachable from that client. A loopback link points to the computer on which it is opened.
2. The link refers to a bundle ID and contains no token. Clients must sign in. New imports leave the existing choice alone.
3. For rollback, open an older build under **Other copies of this app** and choose **Set as default** again. The same link now serves the older bytes. Both builds remain available by archive ID. This changes downloads only. To put an older build on the device, use [**Update**](server-worker.md#everyday-use).
4. To stop distributing a default, choose **Clear default**. The link then returns 404. To delete a chosen archive, first change or clear the default. An IPA that the server manages on any device can't be deleted until you choose **Stop managing** there. Deletion only removes that version from the library.

## Choose storage

Run **one server per library**. Many clients can use that process. A private directory or a private bucket holds both the files and the metadata. [ADR 0003](adr/0003-immutable-ipa-storage.md) explains the single-writer design and when a PostgreSQL service would be useful. Switching storage does not migrate files. Retain the original volume or bucket until the replacement has been verified.

### Docker volume or local path

Compose creates the named volume `library` by default. For a bind mount, create a dedicated private directory writable by UID and GID 65532 and set `SIDELIGHT_LIBRARY` to its absolute path before starting. These commands prepare a new empty directory on Linux.

```sh
sudo install -d -m 0700 -o 65532 -g 65532 /srv/sidelight-library
export SIDELIGHT_LIBRARY=/srv/sidelight-library
docker compose up -d --no-build --pull never --wait
```

Both choices mount at `/data`. Keep that folder private. It contains `catalog/library/`, the generated `api-token`, `operations.json`, the list of apps the server manages, and `sources.json`, the list of apps it follows. Use storage supporting file locks, hard links, atomic renames and directory sync. Stop the API before backing up the entire volume. For local recovery restore to a new directory, preserve ownership and modes, and verify both version downloads and the chosen default before switching clients.

### Limit temporary signing space

For automatic updates, put the signing helper's working files on a separate, quota-limited disk. The helper needs space
for a copy of the archive, the unpacked app, and any repacked file. A job gets a private directory that the server
removes when the helper exits. The original download, job request and finished export still need space on the normal
library and state volumes.

The server accepts up to 100,000 IPA entries and 150,000 files and directories after unpacking. Unpacked data
must fit within both 4 GiB and the larger of 64 MiB or 50 times the archive size. The helper budgets 1 GiB
of free space beyond its estimated needs and caps the exported IPA at 2 GiB. Separately uploaded tweaks are
outside the IPA extraction limits. Use a disk quota to bound temporary space for the whole job, including tweaks.

When a signed bundle names an executable, it must name a regular file directly inside that bundle. Check the
spelling, including case, if a previously accepted IPA or framework stops working. Export preserves safe relative
links inside the payload. The helper skips links that point outside a tweak when copying it into the app.

- **In Compose**, set `SIDELIGHT_STAGING_DIR` to the absolute path of an existing, private directory owned by
  `65532:65532` with mode `0700`. Set a disk quota on the host first, then append
  [compose.staging.yaml](../compose.staging.yaml) to your Compose files. The bind mount alone does not set a quota.
- **In Kubernetes**, add the [staging component](../deploy/kubernetes/staging/kustomization.yaml) to your Kustomize
  overlay. It requests a separate 10 GiB ephemeral claim. Use a StorageClass that enforces capacity and supports
  the Pod's group permissions. Adjust the request for your workload.

Both options mount the working disk at `/staging` for the API container only. At startup, the server locks
`/staging/.sidelight-jobs` and clears interrupted signing jobs. Without a separate mount, the helper works
under the job's private directory in `/state/tmp` and shares that disk's free space. Keep either location private.

### S3-compatible storage

S3 uses the same [followed-app retention settings](server-worker.md#limit-what-followed-apps-keep) as local storage.
Set `SIDELIGHT_FOLLOWED_APP_MAX_MB=-1` and `SIDELIGHT_FOLLOWED_TOTAL_MAX_MB=-1` to keep release counts
without limiting their combined size.

Use an existing private bucket and a dedicated prefix with consistent listing. Grant the API credentials list access for the prefix and read, write and delete access to its objects. Put the access key ID and secret access key in separate files outside the checkout, one value per file. On Linux, [Compose file secrets](https://docs.docker.com/compose/how-tos/use-secrets/) must be readable by the container user. For example, keep the files owned by UID 65532 with mode 0400 inside a private directory. Do not put credential values in environment variables.

Set the following variables, replacing the example host, region, bucket and paths. The endpoint is the service origin. The API uses path-style requests.

```sh
export SIDELIGHT_S3_ENDPOINT=https://s3.example.org
export SIDELIGHT_S3_REGION=garage
export SIDELIGHT_S3_BUCKET=private-apps
export SIDELIGHT_S3_PREFIX=sidelight
export SIDELIGHT_S3_ACCESS_KEY_FILE=/etc/sidelight/access-key
export SIDELIGHT_S3_SECRET_KEY_FILE=/etc/sidelight/secret-key
docker compose -f compose.yaml -f compose.s3.yaml up -d --no-build --pull never --wait
docker compose -f compose.yaml -f compose.s3.yaml exec api sidelight-server token
```

The [S3 overlay](../compose.s3.yaml) sets the API's storage options and mounts both secrets. Use both `-f` arguments for future commands. Keep HTTPS enabled. The test-only `SIDELIGHT_S3_ALLOW_HTTP=true` option exists for an isolated disposable object server.

The bucket holds the original IPAs, records and default choices. The local volume still holds the list of apps [the server manages](server-worker.md#back-up), so back it up together with `/state`. It also holds the token, a writer ID and temporary transfers. Keep this volume across restarts or provide a managed token. A fresh disk with no managed token generates a new password. Allow transfers to finish, then stop the old API cleanly before starting its replacement. Back up the bucket separately with writes stopped.

- The API checks for another writer under `<prefix>/writers/` before it repairs incomplete changes. This is a safeguard against accidental overlap. Never run two replicas, clone an active staging disk or share the prefix with another application.
- After a crash restart with the same data volume so the writer ID matches. If the volume was lost, first verify that every process using this prefix is stopped. Back up the prefix. Inspect the writer ID reported at startup and remove only the confirmed stale marker with the bucket administrator's tools. Never delete the whole prefix to clear a marker.
- If startup reports a damaged record, keep the original intact and restore from a known-good backup. The server refuses to hide missing archives.

### Kubernetes

The [Kubernetes guide](../deploy/kubernetes/README.md) deploys the web page and server together in one Pod:

```sh
kubectl apply -k deploy/kubernetes      # library on a local volume
kubectl apply -k deploy/kubernetes/s3   # library in S3 instead
```

Read the guide first, because the images, storage and secrets have to be ready. Your private gateway must preserve the `Host`,
`Origin`, `Upgrade` and `Authorization` headers. If your cluster restricts outbound traffic, allow the Pod to use DNS and make
outbound HTTPS connections. Its Tailscale connections may need more.

If you write your own manifests, use one replica with a `Recreate` strategy, dedicated writable storage at `/data` and `/state`, and UID and
GID 65532. Prefer `ReadWriteOncePod` where it's supported, and check that the filesystem provides the operations listed above.

Use a [mounted Secret](https://kubernetes.io/docs/concepts/configuration/secret/) with a readable token file and set `SIDELIGHT_TOKEN_FILE` to its path. This avoids remount issues on PVCs where [fsGroup changes permissions](https://kubernetes.io/docs/tasks/configure-pod-container/security-context/) and the API rejects a group-accessible generated token. Point an HTTP readiness probe at `/healthz` on port 8080, or run `/usr/local/bin/sidelight-server healthcheck` as an exec probe in the API container. Neither probe needs the token.

### Managed access token

Supply a file containing 64 random hexadecimal characters via a read-only secret mount and set `SIDELIGHT_TOKEN_FILE` to its path inside the API container. Missing or invalid managed secrets prevent startup. To rotate the token, replace the file and recreate the API with the same setting. Keep the setting in place to avoid reverting to a generated token.

## Two images

| Image | Responsibilities | Configuration |
| --- | --- | --- |
| `sidelight-server:local` | One Rust program with the HTTP API on port 8080. Owns the library, Apple sign-ins, signing and device work. | Mount persistent storage at `/data` and `/state`. The process runs as UID and GID 65532. |
| `sidelight-web:local` | Static browser client and same-origin reverse proxy on port 8080. Has no access to either storage. | `SIDELIGHT_API_UPSTREAM` defaults to `api:8080`. Use a trusted API service name and port. |

The server image starts a separate process for signing and device work, and includes the Tailscale helper and `sidelight-cli`. A native client can use the server without the web image. To run the server alone, use separate named volumes. This example makes a **new** server that is independent of the Compose one.

```sh
docker compose build api
docker run -d --name sidelight-server-only -p 127.0.0.1:8788:8080 \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  -v sidelight-server-only-data:/data -v sidelight-server-only-state:/state \
  sidelight-server:local
docker exec sidelight-server-only sidelight-server token
```

Build the web image separately with `docker build -t sidelight-web:local apps/sidelight-web`. Compose puts the two services on a private network. The API also has a network for outbound connections: to S3, app downloads, Apple and Tailscale. Only the web service publishes a port, on this computer's loopback address. With [`compose.tailscale.yaml`](../compose.tailscale.yaml), both services and the Tailscale sidecar join the namespace held by `network`. No port is published. The page then opens only at its Tailscale address, not at `127.0.0.1:8787`. When using a different orchestrator, give the web container a writable temporary filesystem at `/tmp` if its root is read-only.

To move local builds between trusted hosts without a registry, run `docker image save -o sidelight-images.tar sidelight-server:local sidelight-web:local` on the build host and `docker image load -i sidelight-images.tar` on the target. Use images matching the target architecture. Transfer the Compose files separately. The archive contains no library data.

### Preview the web page from a phone

If you already run Tailscale on your Mac, you can try the two local images in a separate empty project. From the
repository root, with the default settings and port 8787 free, run

```sh
docker compose -f compose.yaml -p sidelight-preview up -d --no-build --wait
docker compose -f compose.yaml -p sidelight-preview exec api sidelight-server token
tailscale serve status
```

Keep the token private. If HTTPS port 8443 is unused, [serve the page on your tailnet](https://tailscale.com/docs/reference/tailscale-cli/serve).

```sh
tailscale serve --bg --https=8443 http://127.0.0.1:8787
```

On a phone connected to Tailscale, open the HTTPS address that Serve prints. Sign in as `sidelight` with the token
as the password. The Mac must stay awake. This only connects the browser to the server. The preview uses the default
embedded device network and leaves web setup and device writes off. For an always-on server with a tagged identity
and outbound device access, use [the sidecar or operator](server-worker.md#connect-the-server-to-tailscale).

To stop this preview, remove just the route you created, then stop the project. Its volumes are retained.

```sh
tailscale serve --https=8443 off
docker compose -f compose.yaml -p sidelight-preview down
```

### Remote access

**The easiest way is Tailscale.** [Connect the server to Tailscale](server-worker.md#connect-the-server-to-tailscale) gives it a private
HTTPS address, and the same connection reaches your devices. The rest of this section is for a gateway of your own.

Put a trusted HTTPS gateway in front of the web proxy. Route both `/` and `/api/*` to that proxy.
Only the web service needs to be reachable. The default HTTP listener is for local use.

- Preserve the original `Host` including any port, `Origin`, `Sec-Fetch-Site`, `Authorization` and `X-Sidelight-Client` headers.
  With [an identity provider](users.md), also preserve `X-Sidelight-User`, `Cookie`, `Set-Cookie`, `Accept` and `Sec-Fetch-Mode`, and don't log the query of
  `/api/v1/auth/callback`, which holds a sign-in code.
  A different host can cause the API to reject Apple sign-in and setup with HTTP 403.
- Preserve the API path, upload size and transfer timeouts. [Pairing an iPhone or iPad](server-worker.md#pair-an-iphone-or-ipad)
  needs HTTP/1.1 upgrades for `/api/v1/enrollment`.
- Keep the proxy-to-API network private. [HTTP Basic](https://developer.mozilla.org/en-US/docs/Web/HTTP/Guides/Authentication)
  sends reusable credentials, and Apple sign-in goes through the same gateway. Disable logging of credentials and request
  and response bodies.

## Contract for web and native clients

[OpenAPI 3.0.3](../apps/sidelight-server/openapi.json) is embedded in the server image and available at [`/api/v1/openapi.json`](http://127.0.0.1:8787/api/v1/openapi.json). Only `GET` and `HEAD` on this schema and [`/healthz`](http://127.0.0.1:8787/healthz) and the static sign-in page (`/signin`, `/signin.js`, `/handoff.js`, `/app.css` and `/icon.png`) are public, plus the sign-in and link routes marked so below. Both containers and external monitors can check library readiness without a token. An HTTP 200 means ready and HTTP 503 means temporarily unavailable. Use authenticated `/api/v1/devices` for device status.

All other requests, including the web assets, require authentication. A native client sends `Authorization: Bearer <token>` to private endpoints. The web client uses the browser's Basic sign-in. The API checks [browser origin](https://pkg.go.dev/net/http#CrossOriginProtection.Check) on writes and requires `X-Sidelight-Client: web` for Basic writes. Caddy [checks access](https://caddyserver.com/docs/caddyfile/directives/forward_auth) via `GET /api/v1/session` before serving files.

**With [an identity provider](users.md),** the web client uses a session cookie instead, with the same rules for writes, and Basic is refused. It also sends the `id` of the `user` it got from `GET /me` as `X-Sidelight-User`. The API answers 409 `person_changed` if someone else is signed in by now, or if a write leaves it out. Bearer clients don't need it. The owner token still works as
a Bearer token, with admin rights, but sees only devices without an owner. A user gets 403 for anything only admins can do, and the same answer for someone else's device as for one that doesn't exist.

| Under `/api/v1` | Response |
| --- | --- |
| `GET /capabilities` | Read the upload limit and check `install`, `refresh`, `update` and `export` before offering each action. `webSetup` says whether devices can be paired through this server, and `takeOver` whether it can [take over an app](#take-over-an-app-from-the-desktop). |
| `GET /me` | `mode` (`token` or `oidc`), `role` (`admin` or `user`) and `user`, which is `null` for the owner token. |
| `GET /auth/login`, `GET /auth/callback` | Public. The browser's way to the identity provider and back. 404 without one. `/auth/login?switch=1` asks the provider to sign in again, for someone who wants another account. |
| `POST /auth/logout` | End this browser session, its desktop token and the management it approved. Linked computers stay linked. Returns 204. |
| `POST /auth/desktop-token` | Browser sessions only. Returns `token` and `expiresAt` for [setting up a device](users.md#add-your-own-device). **Never log the reply.** |
| `GET /auth/link` | Public. `version` and `mode`, which says [how an app links](#link-an-app). |
| `POST /auth/link/approve` | Browser sessions only. The page's answer after a person approved a computer. Returns a one-time `code`. |
| `POST /auth/link/token`, `POST /auth/manage/token` | Exchange a `code` and its `verifier` for a token. The first is public. The second needs the link token. **Never log the request or reply.** |
| `DELETE /auth/manage` | With the link token. Ends that computer's management at once. |
| `POST /auth/link/owner`, `POST /auth/manage/owner` | The same with the owner token, on a server without an identity provider. **Never log the reply.** |
| `GET /links` | Your own linked computers, with `id`, `name`, `createdAt`, `expiresAt` and `lastUsedAt`, which is right to the day. `current` marks the one that asks. |
| `DELETE /links/{id}` | End a link and its management at once. Returns 204, or 404 if it isn't yours. A link token can end only its own. |
| `GET /users` | Admins only. A `users` array of everyone who has signed in, with `role`, `lastSignInAt`, `deviceCount` and `signedIn`, which counts linked computers too. |
| `DELETE /users/{id}/sessions` | Admins only. Sign that person out everywhere, linked computers included. Returns 204. |
| `DELETE /users/{id}` | Admins only. [Remove that person](users.md#when-someone-leaves) and all their devices. Returns 204, or 409 `busy` while any work is running. They are already signed out then, so send it again later. It can't be undone, so ask first. |
| `GET /apps` | An `apps` array with a row for each immutable archive, newest first. `platform` is `ios` or `tvos`, and is missing if the server can't tell. `hasIcon` says whether the next route has a picture. Older servers send neither. |
| `GET /apps/{id}/icon` | The app's icon as a PNG, at most 1024 pixels wide. 404 `no_icon` if there is none. |
| `POST /apps` | Send the raw IPA as `application/octet-stream`. Returns 201 with metadata. An identical upload returns 409. |
| `GET /apps/{id}` | Metadata for an archive. The ID is the lowercase SHA-256 digest of the original bytes. |
| `GET /apps/{id}/ipa` | Original file with byte range support. Check the downloaded digest before reuse. |
| `PUT /apps/{id}/default` | Select this version for all clients using the bundle link. Returns 204. |
| `DELETE /apps/{id}/default` | Clear this choice. Returns 409 if it is no longer selected. |
| `GET /bundles/{bundleId}/ipa` | Download the chosen release. Use the ETag with `If-Range` to avoid joining bytes from different versions. |
| `DELETE /apps/{id}` | 204 after removing that archive. Other versions and installed apps are untouched. |
| `GET /sources` | The apps this server follows. |
| `POST /sources` | Preview, import, follow or check a [public link](server-worker.md#get-apps-from-a-link), stop following it, or turn its updates on or off for one device. Send JSON with an `action`. With several devices, include `deviceId` when changing device updates. |
| `POST /setup` | Read or run the [setup steps](server-worker.md#2-set-up-a-device) for a device. Send its `deviceId`. Steps run only if the server allows web setup. When `network` is `external`, skip `link`. **The reply can hold a one-time code or sign-in link, so never log it.** |
| `POST /accounts` | Manage the server's Apple sign-ins, look up teams, certificates, App IDs and what's on a device, or revoke a certificate, which needs `"confirm": true`. Send JSON with an `action`. Allow over 3 minutes for a reply. **The request can hold an Apple password or code, so never log it.** |
| `GET /devices` | A `devices` array, which can be empty, with `id`, `name`, `platform` (`ios` or `tvos`), `ready` and `reason`. With an identity provider, everyone gets only their own. Admins also get devices without an owner, with `unowned` set to `true`. |
| `POST /devices` | Add a place for a device. Send JSON with `name` and `platform`. Returns 201. Pair it next. |
| `DELETE /devices/{deviceId}` | [Remove a device](server-worker.md#remove-a-device) and everything the server keeps about it. Returns 204, 404 if it's already gone, or 409 while any work is queued or running. It can't be undone, so ask first. After a 503 or a lost reply, send the same request again. It finishes an interrupted removal, and 404 means the device is gone. |
| `PUT /devices/{deviceId}/owner` | Admins only, with an identity provider. Give a device to someone with `{"userId":"…"}`. Only for your own devices and ones without an owner. Returns 204, 404 for an unknown device or person, or 409 while any work is running. A name the person already uses gets a number. Giving it to someone else ends its automatic updates from sources, but not its refreshes. |
| `POST /devices/{deviceId}/tv-setup` | [Pair an Apple TV](server-worker.md#pair-an-apple-tv) that the server can find on its network. See [the steps](#pair-an-apple-tv-through-the-api). Needs web setup. **A request can hold the TV's code, so never log it.** |
| `POST /devices/{deviceId}/tv-pairing` | Send an Apple TV's [pairing file](server-worker.md#pair-an-apple-tv), up to 16384 bytes. Needs web setup. A saved pairing is never replaced. **The file gives access to the TV, so never log it.** |
| `POST /enrollment` | Used by the desktop app to [pair an iPhone or iPad](server-worker.md#pair-an-iphone-or-ipad). An HTTP/1.1 upgrade to `sidelight-enrollment-v1` that works only while the server is waiting for a device. Otherwise it returns 409. |
| `POST /operations` | Start work. Returns 409 if the server is busy or the device isn't ready. Send JSON with `action` (`install`, `update`, `refresh` or `export`), `deviceId`, `appId` and optionally `autoRefresh`. An install or export can include `options`. See [confirmations](#options-and-confirmations). Returns 202 with the operation. |
| `GET /operations` | `operations`, most recent first, and `installations`, the apps this server manages. |
| `GET /operations/{id}` | One operation. |
| `GET /operations/{id}/ipa` | The signed file from a successful `export`, as `application/octet-stream`. Returns 404 after the operation's `exportUntil`, 15 minutes after signing. |
| `GET /assets` | The [signing files](server-worker.md#add-signing-files) on the server, without their contents. |
| `POST /assets` | Add one as `multipart/form-data`. Returns 201, or 422 if the file can't be used. **The request can hold a certificate and its password, so never log it.** |
| `DELETE /assets/{id}` | Returns 204, or 409 while a managed app or running job uses it. |
| `PUT /installations/{appId}?deviceId=` | Send `{"autoRefresh": true}` or `{"autoRefresh": false}`. Returns the installation. |
| `DELETE /installations/{appId}?deviceId=` | Stop managing the app on that device. Returns 204. The app stays on the device. |

### Link an app

A linked app has a **link token** for 30 days of everyday work. For anything sensitive it also needs a **management token**, for an hour at most. Send either as
`Authorization: Bearer <token>`. [ADR 0017](adr/0017-link-the-desktop-app.md) says why there are two.

| Answer | Meaning |
| --- | --- |
| 401 | The token has ended. Forget it. If it was the link, offer to link again |
| 403 `manage_required` | The person may do this, but the app has to unlock management first |
| 403 `forbidden` | Their role doesn't allow it, or no linked app may do it. Unlocking won't help |

**With an identity provider** (`"mode":"oidc"`):

1. Listen on a random port of `127.0.0.1`. Make a `state` and a `verifier` of 64 lowercase hex characters each. The `challenge` is the SHA-256 of the verifier's
   text, as base64url without padding.
2. Open `https://server/#link?port=…&state=…&challenge=…&name=…`, or `#manage?port=…&state=…&challenge=…&link=…` with the link's `id`. A name has up to 60 characters.
3. The browser comes back to `/callback` with `code` and `state`, or `error=denied` and `state`. Ignore anything with another state.
4. Send `{"code":"…","verifier":"…"}` to `/auth/link/token` within two minutes, or to `/auth/manage/token` with the link token. Any attempt uses the code up, and a bad one gets 400 `code_invalid`.

**With the owner token** (`"mode":"token"`), ask for it, send it once as the bearer token with `{"name":"…"}` to `/auth/link/owner` or `{"linkId":"…"}` to
`/auth/manage/owner`, and don't save it.

A person can link 10 computers. After that, linking gets 409 `too_many_links`.

### Take over an app from the desktop

An install can name the copy that a desktop put on the device:

```json
{"action":"install","deviceId":"…","appId":"…","takeOver":{"installedBundleId":"org.example.app.ABCDE12345","teamId":"ABCDE12345","udid":"…","transferId":"…"}}
```

It counts as `confirmReplace`, for this one run. The server checks all of it before it changes anything, and otherwise ends the operation with
[one of four codes](server-worker.md#if-something-needs-you). If it already manages the app on that device, it answers 409 `already_managed`. **Never log the request,** because it holds the device's ID.

**Send a `transferId`,** which is optional: 64 random lowercase hex characters that you save before you send the request. It isn't secret.

- The operation returns it, and so does the installation it creates, also after later refreshes and updates. The operations for those don't have it.
- **If the reply is lost,** look for it in `GET /operations`. The history keeps the last 100 operations, and the transfer of every app the server still manages.
  Look in `installations` too.
- The same request with an ID the server still has in its history gets that operation back, and nothing is installed twice. The same ID with another device, app, `takeOver`, `options` or `autoRefresh` gets
  409 `transfer_conflict`, also after the operation has ended. For that, `operations.json` keeps a SHA-256 of the request, and drops the device's ID when the operation ends.
- If an older server dropped the operation and still manages the app, the same request gets 409 `already_managed`.
- **Don't send an old request again.** Once its operation has left the history and the app isn't managed any more, the server takes the ID for a new one. The desktop sends each
  request once and then only looks.

### Options and confirmations

`autoRefresh` defaults to true for an install signed with an Apple Account. Apps signed another way can't be refreshed. An update or refresh keeps the current choice unless you send one.

On first install, use `"options":{"removedAddons":["Share.appex"]}` to leave out one [add-on](server-worker.md#choose-which-add-ons-to-keep).
Use exact entries from this release's `addons` array. The list is optional and limited to 64 entries, 255 UTF-8 bytes each and
8192 bytes in total. A known empty list is `[]`. The API omits it for older uploads, unsupported folder names or oversized lists.
To leave out everything, including new extensions in future versions, send `"options":{"stripAddons":true}` on its own.
`singleProfile` is a separate option that registers only the main app. The OpenAPI document lists every option. Omit `options` on update and refresh.
An update with individual exclusions stops with `addons_unconfirmed` when this version has no usable list.
Use web and server images from the same build.

**Three choices need a person's answer each time.** Never save the answer or send it automatically.

- `"confirmReplace": true` lets one install replace [an app the server didn't install](server-worker.md#replace-an-app-the-server-didnt-install).
  Without it, the operation stops with `replace_confirmation_required`. `takeOver` stands in for it, but only for the app it names.
- `"confirmShareKey": true` lets one operation [write the signing key into the app](server-worker.md#give-an-app-your-signing-key). With the
  `shareKey` option, **send it with every install, export and update**, or the operation stops with `share_key_confirmation_required`.
  A refresh needs it only after stopping with that code.
- `"confirm": true` on the `revoke` account action [revokes a certificate](server-worker.md#revoke-a-certificate).

### Pair an Apple TV through the API

The TV has to be on its Remote App and Devices screen. Send these to `tv-setup` in order, and wait up to 60 seconds for each reply.

| Send | Reply |
| --- | --- |
| `{"action":"discover"}` | `{"status":"choose","setupId":"…","devices":[{"id":"0","name":"Living Room"}]}` |
| `{"action":"select","setupId":"…","id":"0"}` | `{"status":"code","setupId":"…"}`. The TV now shows a code |
| `{"action":"code","setupId":"…","code":"123456"}` | `{"status":"ok"}`. The pairing is saved |

- **Let a person choose the TV,** even if there is only one in the list.
- The whole exchange has 3 minutes, and other device work waits. If the person gives up, send `{"action":"cancel","setupId":"…"}`.
- A failed step answers HTTP 200 with `{"status":"error","code":"…"}`. Start again with `discover`. With `busy`, wait a moment first.
- **If a reply is lost,** send `{"action":"status","deviceId":"…"}` to `POST /setup`. When `enrolled` is true, the pairing was saved.
- With `no_devices` or `discovery_failed`, offer the pairing file and `tv-pairing` instead.

### Operations and errors

An operation has `id`, `action`, `deviceId`, `appId`, `bundleId`, `status`, `createdAt`, `automatic`, `autoRefresh` and sometimes `options`, `code` and `exportUntil`. Its `status` is `queued`, `running`, `succeeded`, `needs_attention` or `uncertain`. **Never retry an `uncertain` operation automatically.** Ask the user to [check the device first](server-worker.md#if-something-needs-you). An installation has `appId`, `bundleId`, `installedBundleId`, `deviceId`, `autoRefresh` and sometimes `expiresAt`, `options`, `nextRefreshAt` and `attention`. Times use RFC 3339.

The API uses JSON with `error.code` and `error.message` for application errors. A failed binary range can return plain HTTP 416. An interrupted request can lose its response after the server commits the change. A late write may still complete. After a lost selection or deletion response, check `GET /api/v1/apps?settled=1` and honor `Retry-After` on 503 before deciding whether to retry. If unsure, sending the exact same file again cannot create a duplicate.

For Swift, decode `uploadedAt` with `JSONDecoder.DateDecodingStrategy.iso8601`, use `Int64` for byte counts and keep the token in Keychain. A first client can fetch its capabilities with the following function. Pass a trusted HTTPS base URL ending in `/api/v1/`.

```swift
import Foundation

struct Capabilities: Decodable {
    let version: String
    let uploadLimitBytes: Int64
    let install, refresh, update: Bool
    let reason: String
}

func capabilities(api: URL, token: String) async throws -> Capabilities {
    var request = URLRequest(url: api.appendingPathComponent("capabilities"))
    request.setValue("Bearer " + token, forHTTPHeaderField: "Authorization")
    let (data, response) = try await URLSession.shared.data(for: request)
    guard (response as? HTTPURLResponse)?.statusCode == 200 else {
        throw URLError(.badServerResponse)
    }
    return try JSONDecoder().decode(Capabilities.self, from: data)
}
```

## Limits

- One upload is limited to 1 GiB, and the API accepts up to two at a time. An upload or download has a 30-minute deadline. Make room for temporary files as well as stored versions. Browsers assemble downloads in memory. Prefer a native file download task for large archives.
- Up to four downloads run at once. Each S3 download, including a range request, stages and verifies the whole object before sending bytes. The deadline also covers this step. A HEAD request uses metadata only.
- The server reads the main app's XML or binary Info.plist with bounded inspection. Names, bundle identifiers and versions are supplied by the file. Importing an IPA establishes neither signature validity nor installability. Only import apps from sources you trust.
- Icons come from the PNG files that Info.plist names, up to 1 MiB each to read and 256 KiB to keep. Apple TV apps usually keep theirs in a compiled asset catalog, which the server doesn't read. The library page then shows the icon of the same app for iPhone, or a letter.
- Apps stored by an older version get their platform and icon once, in the background after the first start. The server reads each file again for this, so an S3 library is downloaded once. If storage is out of reach, it tries again later.

## Verify locally

Build the images first. Run `python3 tools/test-store.py` from the repository root to exercise the API alone and behind the proxy with synthetic archives. It creates its own randomly named Compose project on a loopback port, replaces both containers, checks persistence and removes only its test project and volume. It doesn't contact a real device. For the S3 path, first run `docker pull dxflrs/garage:v2.1.0@sha256:4c9b34c113e61358466e83fd6e7d66e6d18657ede14b776eb78a93ee8da7cf6a`, then `python3 tools/test-store-s3.py`. The test creates a private single-node Garage bucket with random credentials, starts twice with fresh API volumes, compares the original IPA bytes and verifies that rollback and deletion survive. It removes its own project after the run.

Run `cargo test --locked -p sidelight-server` for the server's own tests, and `node --test tools/test-library.mjs` for how the page groups and orders versions.
