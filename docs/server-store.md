# Run the Sidelight library in Docker

Keep several builds of an app, give other clients one authenticated download link and switch that link back to an older IPA when needed. The web client and API run together in separate containers. The web proxy serves both the page and the API at one address, including for native clients. See also the [Kubernetes deployment](../deploy/kubernetes/README.md).

**The server can also install, update and refresh apps on your iPhone or iPad, with every desktop computer switched off.** That is done by a third container, the worker, which you [set up once](server-worker.md). This page covers the library, which also works without the worker. The web and API containers never store your Apple sign-in, the device's pairing or a Tailscale login. See the [architecture decisions](adr/README.md) for why.

## Start locally

Get this branch with `git clone --branch sidelight-server/self-hosted-store https://github.com/NickMagic25/Sidelight.git` or use an existing checkout of the branch. Run these commands from the repository root with Docker and Compose available.

```sh
docker compose build
docker compose up -d --no-build --pull never --wait
docker compose exec api /sidelight-api token
```

Open [the library](http://127.0.0.1:8787/). In the browser's sign-in dialog, enter **sidelight** as the username and the printed token as the password. No separate login page is served. Select **Import IPA** or drop a trusted `.ipa` or `.tipa` file on the page. Other formats aren't accepted.

The token grants full access, including deletion. Keep it out of messages, URLs, logs and source control. Browsers can retain a Basic sign-in across tabs. Use a private browsing session on a shared computer and close all its private windows afterwards.

- To change the local port, set `SIDELIGHT_PORT` in your environment before starting Compose. Only the web port is published, on loopback.
- Check health with `docker compose ps` and storage problems with `docker compose logs api`.
- Stop with `docker compose down` to keep the volume. **Adding `--volumes` deletes the named volume, including its generated token and any local archives.**
- Use the same Compose project name, storage settings and file arguments for subsequent commands. Rebuild the local images with `docker compose build` after changing branches. No registry or public image is required.

## Install, update and refresh on the device

[Set up the worker](server-worker.md) once, then use **Install**, **Update** and **Refresh** in the library or call the API. The server signs the app, sends it to the device and renews it before it expires. The desktop app is needed once, to enroll the iPhone or iPad over USB. It also keeps working on its own, and you can [use both](server-worker.md#using-the-desktop-app-as-well). Until the worker is ready, the library shows these actions as unavailable.

You can still download an IPA and use it with another tool.

## Share and roll back downloads

Import each release separately. Every distinct archive has its own SHA-256 ID, even if two carry the same version and build number. Uploading an identical file returns a duplicate warning.

1. Select a build and choose **Set as default**. Copy its download link for a client you trust. Use a private HTTPS origin reachable from that client. A loopback link points to the computer on which it is opened.
2. The link refers to a bundle ID and contains no token. Clients must sign in. New imports leave the existing choice alone.
3. For rollback, open an older build and choose **Set as default** again. The same link now serves the older bytes. Both builds remain available by archive ID. This changes downloads only. To put an older build on the device, use [**Update**](server-worker.md#everyday-use).
4. To stop distributing a default, choose **Clear default**. The link then returns 404. To delete a chosen archive, first change or clear the default. An IPA that the server manages on the device can't be deleted until you choose **Stop managing**. Deletion only removes that version from the library.

## Choose storage

Run **one API process per library**. Many clients can use that process. A private directory or a private bucket holds both the files and the metadata. [ADR 0003](adr/0003-immutable-ipa-storage.md) explains the single-writer design and when a PostgreSQL service would be useful. Switching storage does not migrate files. Retain the original volume or bucket until the replacement has been verified.

### Docker volume or local path

Compose creates the named volume `library` by default. For a bind mount, create a dedicated private directory writable by UID and GID 65532 and set `SIDELIGHT_LIBRARY` to its absolute path before starting. These commands prepare a new empty directory on Linux.

```sh
sudo install -d -m 0700 -o 65532 -g 65532 /srv/sidelight-library
export SIDELIGHT_LIBRARY=/srv/sidelight-library
docker compose up -d --no-build --pull never --wait
```

Both choices mount at `/data`. Keep that folder private. It contains `catalog/library/`, the generated `api-token`, `operations.json`, the list of apps the server manages, and `sources.json`, the list of apps it follows. Use storage supporting file locks, hard links, atomic renames and directory sync. Stop the API before backing up the entire volume. For local recovery restore to a new directory, preserve ownership and modes, and verify both version downloads and the chosen default before switching clients.

### S3-compatible storage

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
docker compose -f compose.yaml -f compose.s3.yaml exec api /sidelight-api token
```

The [S3 overlay](../compose.s3.yaml) sets the API's storage options and mounts both secrets. Use both `-f` arguments for future commands. Keep HTTPS enabled. The test-only `SIDELIGHT_S3_ALLOW_HTTP=true` option exists for an isolated disposable object server.

The bucket holds the original IPAs, records and default choices. The local volume still holds the list of apps [the server manages](server-worker.md#keep-it-safe), so back it up together with the worker's `/state`. It also holds the token, a writer ID and temporary transfers. Keep this volume across restarts or provide a managed token. A fresh disk with no managed token generates a new password. Allow transfers to finish, then stop the old API cleanly before starting its replacement. Back up the bucket separately with writes stopped.

- The API checks for another writer under `<prefix>/writers/` before it repairs incomplete changes. This is a safeguard against accidental overlap. Never run two replicas, clone an active staging disk or share the prefix with another application.
- After a crash restart with the same data volume so the writer ID matches. If the volume was lost, first verify that every process using this prefix is stopped. Back up the prefix. Inspect the writer ID reported at startup and remove only the confirmed stale marker with the bucket administrator's tools. Never delete the whole prefix to clear a marker.
- If startup reports a damaged record, keep the original intact and restore from a known-good backup. The server refuses to hide missing archives.

### Kubernetes

The [Kubernetes guide](../deploy/kubernetes/README.md) deploys the web, API and worker together in one Pod:

```sh
kubectl apply -k deploy/kubernetes      # library on a local volume
kubectl apply -k deploy/kubernetes/s3   # library in S3 instead
```

Read the guide first, because the images, storage and secrets have to be ready. Your private gateway must preserve the `Host`,
`Origin`, `Upgrade` and `Authorization` headers. If your cluster restricts outbound traffic, allow the Pod to use DNS and make
outbound HTTPS connections. The worker's Tailscale connection may need more.

If you write your own manifests, use one replica with a `Recreate` strategy, a dedicated writable volume at `/data`, and UID and
GID 65532. Prefer `ReadWriteOncePod` where it's supported, and check that the filesystem provides the operations listed above.

Use a [mounted Secret](https://kubernetes.io/docs/concepts/configuration/secret/) with a readable token file and set `SIDELIGHT_TOKEN_FILE` to its path. This avoids remount issues on PVCs where [fsGroup changes permissions](https://kubernetes.io/docs/tasks/configure-pod-container/security-context/) and the API rejects a group-accessible generated token. Point an HTTP readiness probe at `/healthz` on port 8080, or run `/sidelight-api healthcheck` as an exec probe in the API container. Neither probe needs the token.

### Managed access token

Supply a file containing 64 random hexadecimal characters via a read-only secret mount and set `SIDELIGHT_TOKEN_FILE` to its path inside the API container. Missing or invalid managed secrets prevent startup. To rotate the token, replace the file and recreate the API with the same setting. Keep the setting in place to avoid reverting to a generated token.

## Two images

These two run the library. Device work adds a third, `sidelight-worker:local`, described in [Install and refresh from the server](server-worker.md).

| Image | Responsibilities | Configuration |
| --- | --- | --- |
| `sidelight-api:local` | Authenticated Go HTTP service on port 8080. Owns metadata and the original IPA bytes. | Mount persistent storage at `/data`. The process runs as UID and GID 65532. |
| `sidelight-web:local` | Static browser client and same-origin reverse proxy on port 8080. Has no access to library storage. | `SIDELIGHT_API_UPSTREAM` defaults to `api:8080`. Use a trusted API service name and port. |

Each image has its own build context. To build or run the API on its own locally, use a separate named volume. This example makes a **new** library that is independent of the Compose library.

```sh
docker build -t sidelight-api:local apps/sidelight-api
docker run -d --name sidelight-api-only -p 127.0.0.1:8788:8080 \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  -v sidelight-api-only-data:/data sidelight-api:local
docker exec sidelight-api-only /sidelight-api token
```

Build the web image separately with `docker build -t sidelight-web:local apps/sidelight-web`. Compose puts the two services on a private network. The API also has a network for outbound connections, to S3 and to download apps over HTTPS. Only the web service publishes a port, on this computer's loopback address. When using a different orchestrator, give the web container a writable temporary filesystem at `/tmp` if its root is read-only.

To move local builds between trusted hosts without a registry, run `docker image save -o sidelight-images.tar sidelight-api:local sidelight-web:local` on the build host and `docker image load -i sidelight-images.tar` on the target. Use images matching the target architecture. To include device operations, build the [worker](server-worker.md) and append `sidelight-worker:local` to the save command. Transfer the Compose files separately. The archive contains no library data.

For remote access, put a trusted HTTPS gateway in front of the web proxy. Route both `/` and `/api/*` to that proxy.
Only the web service needs to be reachable. The default HTTP listener is for local use.

- Preserve the original `Host` including any port, `Origin`, `Sec-Fetch-Site`, `Authorization` and `X-Sidelight-Client` headers.
  A different host can cause the API to reject Apple sign-in and setup with HTTP 403.
- Preserve the API path, upload size and transfer timeouts. [Enrollment](server-worker.md#2-enroll-the-iphone-or-ipad)
  needs HTTP/1.1 upgrades for `/api/v1/enrollment`.
- Keep the proxy-to-API network private. [HTTP Basic](https://developer.mozilla.org/en-US/docs/Web/HTTP/Guides/Authentication)
  sends reusable credentials, and Apple sign-in goes through the same gateway. Disable logging of credentials and request
  and response bodies.

## Contract for web and native clients

[OpenAPI 3.0.3](../apps/sidelight-api/openapi.json) is embedded in the API image and available at [`/api/v1/openapi.json`](http://127.0.0.1:8787/api/v1/openapi.json). Only `GET` and `HEAD` on this schema and [`/healthz`](http://127.0.0.1:8787/healthz) are public. Both containers and external monitors can check library readiness without a token. An HTTP 200 means ready and HTTP 503 means temporarily unavailable. Use authenticated `/api/v1/devices` for worker status.

All other requests, including the web assets, require authentication. A native client sends `Authorization: Bearer <token>` to private endpoints. The web client uses the browser's Basic sign-in. The API checks [browser origin](https://pkg.go.dev/net/http#CrossOriginProtection.Check) on writes and requires `X-Sidelight-Client: web` for Basic writes. Caddy [checks access](https://caddyserver.com/docs/caddyfile/directives/forward_auth) via `GET /api/v1/session` before serving files.

| Under `/api/v1` | Response |
| --- | --- |
| `GET /capabilities` | Read the upload limit and check `install`, `refresh` and `update` before offering each action. |
| `GET /apps` | An `apps` array with a row for each immutable archive, newest first. |
| `POST /apps` | Send the raw IPA as `application/octet-stream`. Returns 201 with metadata. An identical upload returns 409. |
| `GET /apps/{id}` | Metadata for an archive. The ID is the lowercase SHA-256 digest of the original bytes. |
| `GET /apps/{id}/ipa` | Original file with byte range support. Check the downloaded digest before reuse. |
| `PUT /apps/{id}/default` | Select this version for all clients using the bundle link. Returns 204. |
| `DELETE /apps/{id}/default` | Clear this choice. Returns 409 if it is no longer selected. |
| `GET /bundles/{bundleId}/ipa` | Download the chosen release. Use the ETag with `If-Range` to avoid joining bytes from different versions. |
| `DELETE /apps/{id}` | 204 after removing that archive. Other versions and installed apps are untouched. |
| `GET /sources` | The apps this server follows. |
| `POST /sources` | Preview, import, follow or check a [public link](server-worker.md#get-apps-from-a-link), stop following it, or turn its device updates on or off. Send JSON with an `action`. |
| `POST /setup` | Read or run the worker's [setup steps](server-worker.md#steps-2-to-4-on-the-web-page). Steps run only if the worker allows web setup. **The reply can hold a one-time code or sign-in link, so never log it.** |
| `POST /accounts` | Manage the server's Apple sign-ins, and look up teams, certificates, App IDs and what's on the device. Send JSON with an `action`. Returns 501 with no worker. Allow over 3 minutes for a reply. **The request can hold an Apple password or code, so never log it.** |
| `GET /devices` | A `devices` array with `id`, `name`, `ready` and `reason`. Empty when no worker is set up. |
| `POST /enrollment` | Used by the desktop app to [enroll an iPhone or iPad](server-worker.md#2-enroll-the-iphone-or-ipad). An HTTP/1.1 upgrade to `sidelight-enrollment-v1` that works only while the server is waiting for a device. Otherwise it returns 409. |
| `POST /operations` | Start work on the device. Returns 409 if the server is busy or the device isn't ready, and 501 with no worker. Send JSON with `action` (`install`, `update` or `refresh`), `deviceId`, `appId` and optionally `autoRefresh`. A first install can include `options`. Returns 202 with the operation. |
| `GET /operations` | `operations`, most recent first, and `installations`, the apps this server manages. |
| `GET /operations/{id}` | One operation. |
| `PUT /installations/{appId}` | Send `{"autoRefresh": true}` or `{"autoRefresh": false}`. Returns the installation. |
| `DELETE /installations/{appId}` | Stop managing the app and allow its IPA to be deleted. Returns 204. The app stays on the device. |

`autoRefresh` defaults to true for an install. An update or refresh keeps the current choice unless you send one.

On first install, use `"options":{"removedAddons":["Share.appex"]}` to leave out one [add-on](server-worker.md#choose-which-add-ons-to-keep).
Use exact entries from this release's `addons` array. The list is optional and limited to 64 entries, 255 UTF-8 bytes each and
8192 bytes in total. A known empty list is `[]`. The API omits it for older uploads, unsupported folder names or oversized lists.
To leave out everything, including new extensions in future versions, send `"options":{"stripAddons":true}` on its own.
`singleProfile` is a separate option that registers only the main app. Omit `options` on update and refresh.
An update with individual exclusions stops with `addons_unconfirmed` when this version has no usable list.
Use matching web, API and worker builds so all three understand the same settings.

An operation has `id`, `action`, `deviceId`, `appId`, `bundleId`, `status`, `createdAt`, `automatic`, `autoRefresh` and sometimes `code`. Its `status` is `queued`, `running`, `succeeded`, `needs_attention` or `uncertain`. **Never retry an `uncertain` operation automatically.** Ask the user to [check the device first](server-worker.md#if-something-needs-you). An installation has `appId`, `bundleId`, `installedBundleId`, `deviceId`, `expiresAt`, `autoRefresh` and sometimes `nextRefreshAt` and `attention`. Times use RFC 3339.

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

## Verify locally

Build the images first. Run `python3 tools/test-store.py` from the repository root to exercise the API alone and behind the proxy with synthetic archives. It creates its own randomly named Compose project on a loopback port, replaces both containers, checks persistence and removes only its test project and volume. It doesn't contact a real device. For the S3 path, first run `docker pull dxflrs/garage:v2.1.0@sha256:4c9b34c113e61358466e83fd6e7d66e6d18657ede14b776eb78a93ee8da7cf6a`, then `python3 tools/test-store-s3.py`. The test creates a private single-node Garage bucket with random credentials, starts twice with fresh API volumes, compares the original IPA bytes and verifies that rollback and deletion survive. It removes its own project after the run.

Run `go test -race ./...` in `apps/sidelight-api` for the API and catalog tests.
