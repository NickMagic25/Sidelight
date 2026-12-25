# Run the private Sidelight server on Kubernetes

One Pod runs two images. The Service sends traffic to **web** on port 8081. Caddy forwards API requests to **api** on `127.0.0.1:8080`. This Rust server owns the library, enrollment, signing and scheduled operations. The init container uses the same server image.

The library works before you pair anything. Add iPhones, iPads and Apple TVs individually. Each has its own pairing, Tailscale connection and managed apps. The server runs one device operation at a time. [The desktop can also run independently](../../docs/server-and-desktop.md).

## Upgrading from the separate API and worker

1. Wait until all operations finish and nothing is queued. Stop the old deployment and take a consistent, encrypted backup of the whole claim, including `data`, `state` and `jobs`, and any S3 data. For Compose, stop the old stack with its original configuration and keep its volumes. Retain your existing token and team settings.
2. Reuse the same claim or the same Compose project and volumes. Move worker settings to **api**. Keep the original `SIDELIGHT_TEAM_ID` and `SIDELIGHT_DEVICE_ADDRESS` values, including an empty value if you used one. The first launch identifies the previous device by its saved pairing and team setting. Keep the old jobs storage offline. The server mounts only `/data` and `/state` and does not process pending files in `/jobs`.
3. Check that the original token works, then verify library defaults, device pairing and refresh schedules before resuming changes. For rollback, stop the new server and restore the pre-upgrade backup and settings before starting the old images. Never run both versions against the same storage.

## Prepare images and storage

Run these examples from the repository root. Use the same private namespace and cluster context for every command. Limit access to the namespace, including Pod exec, Secrets, storage and backups, to trusted operators.

1. Build both Linux images from one revision for the CPU architecture of your nodes.

   ```sh
   docker compose build
   ```

2. Import `sidelight-web:local` and `sidelight-server:local` into the container runtime on **every eligible node**. The default pull policy is `Never`. Docker's image cache may be separate from the cluster's. For a private registry, use a site Kustomize overlay to replace both image references with immutable private digests and set `imagePullPolicy: IfNotPresent` on each container **including the init container**. Configure `imagePullSecrets` if needed.
3. Check the [claim](base/storage.yaml) before applying. It requests 20 GiB from the default StorageClass. Allow for archives, in-flight transfers and the unpacked app. Use a dedicated Linux filesystem with working file locks, hard links, atomic rename, directory sync, Unix sockets, POSIX modes and `fsGroup` support. Choose `ReadWriteOncePod` if supported. Keep a single writer with either access mode.

The Pod runs as UID and GID 65532 without Linux capabilities or a service account token. The init container needs write access to the volume root through group 65532. It creates or tightens the private directories to mode 0700 and stops on links, files or unexpected ownership. It does not recursively rewrite existing files. Use a driver that preserves private files on remount. `fsGroupChangePolicy: OnRootMismatch` limits repeated permission changes where Kubernetes manages the group.

| Directory | Mounted by | Contents |
| --- | --- | --- |
| `/data` | api | Owner token, library and operation history, local archives or S3 staging and writer identity |
| `/state` | api | Pairings, Tailscale identities, Apple sessions, signing files, exports and disk-backed temporary space |

The image sets `HOME=/state`, `XDG_CONFIG_HOME=/state/config`, `TMPDIR=/state/tmp` and `SIDELIGHT_ENROLL_SOCKET_PATH=/state/enroll.sock`. The first pairing uses `/state/enrollment`. New devices use `/state/devices/<id>`. Web mounts only temporary memory at `/tmp`. All application roots are read-only.

## Choose one library backend

**Local library.** Keep the IPAs on the claim.

```sh
kubectl apply -k deploy/kubernetes
```

**S3 library.** Keep the claim for private state and temporary files. Use a dedicated `sidelight` prefix in a private bucket with consistent listing. Grant list access to that prefix and read, write and delete access to its objects. Follow the [single-writer and recovery guidance](../../docs/server-store.md#s3-compatible-storage). Changing the backend does not migrate existing IPAs.

Create Secret `sidelight-s3` in the same namespace before applying the S3 variant. Use your secret manager or the following example with credential files outside the checkout. Replace the non-secret example values. The endpoint must be an HTTPS origin with no path or embedded credentials. Only the API mounts the two credential files.

```sh
kubectl create secret generic sidelight-s3 \
  --from-literal=endpoint=https://s3.example.org \
  --from-literal=region=garage --from-literal=bucket=private-apps \
  --from-file=access-key=/etc/sidelight/access-key \
  --from-file=secret-key=/etc/sidelight/secret-key
kubectl apply -k deploy/kubernetes/s3
```

## Connect privately

Check startup, then read the owner token in a private terminal. Anyone with this token controls the library, accounts and enabled device operations.

```sh
kubectl rollout status deployment/sidelight
kubectl exec deployment/sidelight -c api -- /usr/local/bin/sidelight-server token
kubectl port-forward service/sidelight 8787:80
```

Open [the local page](http://127.0.0.1:8787/) while port forwarding runs. Sign in as **sidelight** with the token as the password. Native clients send `Authorization: Bearer <token>`. Only GET and HEAD for `/healthz` and `/api/v1/openapi.json` are public. The web readiness check calls the proxied health path. The API probes run `/usr/local/bin/sidelight-server healthcheck` on loopback.

The default token is generated once at `/data/api-token`. For a managed token, mount an existing Secret read-only in **api** only, with a group-readable file (mode 0440) containing 64 random hexadecimal characters. Set `SIDELIGHT_TOKEN_FILE` in that container to its absolute file path. Keep this setting across upgrades and restart after rotation. Never store credential values in YAML, image layers, URLs or logs.

### Private HTTPS gateway

For enrollment and access from another machine, use a private gateway you control with a trusted certificate and a stable HTTPS origin such as `https://store.example`. Point it at `Service/sidelight` port 80. Limit inbound access to the gateway and health probes. Restrict the internal plaintext hop to a trusted network or protect it with transport encryption. The manifests create no Ingress and impose no cluster-specific network policy.

- Preserve the original `Host` including any nonstandard port, `Origin`, `Sec-Fetch-Site`, `Authorization` and `X-Sidelight-Client`. Keep absent headers absent. Browser writes require a matching HTTPS origin or local loopback. Forwarded scheme headers cannot satisfy this check.
- Pass HTTP/1.1 `POST /api/v1/enrollment` with `Connection: Upgrade` and `Upgrade: sidelight-enrollment-v1`. Support the 101 response and three simultaneous bidirectional streams for at least three minutes. Allow this custom protocol explicitly if the gateway only supports WebSocket by default. Use the final address without redirects.
- Allow raw uploads up to 1 GiB and transfers up to 30 minutes. Allow over three minutes for account operations. Disable request and response buffering, caching and retries for these routes. **Never log request or response bodies, authorization headers, pairing codes or sign-in URLs.** Apply the same rule to tracing, error reports and gateway plugins.
- Allow outbound DNS and HTTPS from the Pod for API source downloads, optional S3, Apple, Anisette and Tailscale. Allow the server's Tailscale connectivity to each device. All containers in this Pod share one network namespace.

## Set up devices

Read the [device guide](../../docs/server-worker.md) before pairing. Only pair with a server you control. Start with device writes and new certificates disabled. The following settings belong to **api**. Each change recreates the Pod, so finish active work first. Keep the settings in your site overlay for future applies.

**Optional web setup.** While enabled, anyone with the owner token can enroll devices and link them to Tailscale. Enable it only during setup.

```sh
kubectl set env deployment/sidelight --containers=api SIDELIGHT_ALLOW_WEB_SETUP=1
kubectl rollout status deployment/sidelight
```

1. Sign in over private HTTPS. Choose the first device or **Add device**, select the platform and give the new device a distinct name.
2. For **iPhone or iPad**, get a code under **Device setup**. Enter the HTTPS address, owner token and one-time code in the desktop app within three minutes with the device connected over USB. Approve pairing on the device.
3. For **Apple TV**, run `sidelight-cli apple-tv pair --for-server TV.sltv` or `sidelight-enroll pair-tv TV.sltv` on a Mac or Linux computer on the TV’s LAN. Approve the fresh pairing on the TV. Upload that private file (up to 16,384 bytes) to the selected TV in **Device setup** and delete the local copy after success. Anyone with the file can access the TV.
4. Link the selected device’s server connection with the same Tailscale user as the device. Keep the pairing code, setup ID and login URL private. Stay in the initiating session to see the result. A saved pairing cannot be replaced.
5. Probe and save the device’s Tailscale IP. Repeat with the desktop off. A nonempty `SIDELIGHT_DEVICE_ADDRESS` pins **only the first device’s address**. Leave it empty to use the saved address. Set up each additional device separately.
6. Close web setup when finished.

```sh
kubectl set env deployment/sidelight --containers=api SIDELIGHT_ALLOW_WEB_SETUP=0
kubectl rollout status deployment/sidelight
```

**Terminal alternative for the first iPhone or iPad.** Web setup may stay disabled. Start the receiver in a private terminal, complete USB pairing from the desktop app, then link and probe. Replace `store.example` with the HTTPS hostname. The image already points the receiver at the server's enrollment socket.

```sh
kubectl exec -it deployment/sidelight -c api -- sidelight-enroll receive /state/enrollment store.example
kubectl exec -it deployment/sidelight -c api -- sidelight-enroll link /state/enrollment
kubectl exec -it deployment/sidelight -c api -- sidelight-enroll probe /state/enrollment
```

Repeat the probe with the desktop off. Set `SIDELIGHT_DEVICE_ADDRESS` to the verified IP on **api**, for example with `kubectl set env deployment/sidelight --containers=api SIDELIGHT_DEVICE_ADDRESS=100.64.0.1`.

**Apple sign-in and permissions.** Use **Apple Account** over private HTTPS. The gateway, web and API handle the password in transit. For terminal sign-in directly on the server, use `kubectl exec -it deployment/sidelight -c api -- sidelight-cli account login`. Leave `SIDELIGHT_TEAM_ID` empty for the selected team, or pin a specific ten-character team ID.

Only the operator can enable device writes. Allow creation of a signing certificate only if needed for the first install, then return that permission to `0` after the operation finishes.

```sh
kubectl set env deployment/sidelight --containers=api SIDELIGHT_ALLOW_DEVICE_WRITES=1
kubectl rollout status deployment/sidelight
```

If needed, run `kubectl set env deployment/sidelight --containers=api SIDELIGHT_ALLOW_NEW_CERTIFICATE=1` before the first install. Wait for rollout, complete the install, then run `kubectl set env deployment/sidelight --containers=api SIDELIGHT_ALLOW_NEW_CERTIFICATE=0`.

## Docker alternative

Build as above, then start from the repository root.

```sh
docker compose up -d --no-build --pull never --wait
docker compose exec api /usr/local/bin/sidelight-server token
```

Add `-f compose.yaml -f compose.s3.yaml` after `docker compose` for [S3](../../docs/server-store.md#s3-compatible-storage). Compose publishes only web on `127.0.0.1:8787`. The API uses a separate outbound network for source downloads, optional S3 and device services. The volume names remain `library` and `worker-state`. For optional web setup, set `SIDELIGHT_ALLOW_WEB_SETUP=1` in the environment before `up`. Unset it and rerun `up` when finished. Preserve your other settings across recreations.

## Maintenance and offline checks

- Wait for idle, stop the Deployment and back up the entire claim and any S3 data together. Encrypt backups. Keep the claim when upgrading. Never run a second copy against the same state or prefix. Recreate upgrades briefly interrupt service. Check any uncertain operation on the device before retrying.
- If initialization fails, inspect `kubectl logs deployment/sidelight -c prepare-storage` and verify storage ownership and private modes. Avoid recursively granting group permissions or deleting the claim.
- Render both variants with Python 3, PyYAML and standalone Kustomize. Add `--compose` to check both Compose models. The `--docker` option includes those checks and exercises the Pod layout with both local images, Compose and a Docker engine supporting volume subpaths.

```sh
python3 deploy/kubernetes/test.py
python3 deploy/kubernetes/test.py --docker
python3 tools/test-store.py
python3 tools/test-worker.py
```

These tests use disposable storage and synthetic inputs. The Pod exercise checks initialization, shared networking, mounts, probes, authenticated routes, account listing and the HTTP 101 enrollment response. The device test uses the real setup helper and simulates device operations. Add `--browser` to that test with Node, Playwright and Chrome available. With the previous API and worker images still tagged locally, run `python3 tools/test-store-migration.py` to test an upgrade on freshly generated volumes. See the [library tests](../../docs/server-store.md) for the S3 fixture.

Local tests cannot verify the cluster's volume driver, gateway, Apple account or physical devices.
