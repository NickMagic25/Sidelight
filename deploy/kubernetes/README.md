# Run the private Sidelight server on Kubernetes

Run one Deployment with one Pod and one persistent volume. The Service sends traffic to the web container on port 8081. Caddy sends API requests to `127.0.0.1:8080` in the same Pod. The worker has no TCP listener. It shares a private jobs directory with the API for operations, account requests and enrollment.

The library works before you enroll a device. For server installs, enroll one iPhone or iPad over USB from the desktop app. Once the worker can reach it over Tailscale, use the web page with the computer switched off. [The desktop can also run independently](../../docs/server-and-desktop.md).

## Prepare images and storage

Run these examples from the repository root. Use the same private namespace and cluster context for every command. Limit access to the namespace, including Pod exec, Secrets, storage and backups, to trusted operators.

1. Build all three Linux images from one revision for your nodes' CPU architecture.

   ```sh
   docker compose -f compose.yaml -f compose.worker.yaml build
   ```

2. Import `sidelight-web:local`, `sidelight-api:local` and `sidelight-worker:local` into the container runtime on **every eligible node**. The default pull policy is `Never`. Docker's image cache may be separate from the cluster's. For a private registry, use a site Kustomize overlay to replace all three image references with immutable private digests and set `imagePullPolicy: IfNotPresent` on each container **including the init container**. Configure `imagePullSecrets` if needed.
3. Check the [claim](base/storage.yaml) before applying. It requests 20 GiB from the default StorageClass. Allow for archives, in-flight transfers and the unpacked app. Use a dedicated Linux filesystem with working file locks, hard links, atomic rename, directory sync, Unix sockets, POSIX modes and `fsGroup` support. Choose `ReadWriteOncePod` if supported. Keep a single writer with either access mode.

The Pod runs as UID and GID 65532 without Linux capabilities or a service account token. The init container needs write access to the volume root through group 65532. It creates or tightens the private directories to mode 0700 and stops on links, files or unexpected ownership. It does not recursively rewrite existing files. Use a driver that preserves private files on remount. `fsGroupChangePolicy: OnRootMismatch` limits repeated permission changes where Kubernetes manages the group.

| Directory | Mounted by | Contents |
| --- | --- | --- |
| `/data` | API | Owner token, management history, local archives or S3 staging and writer identity |
| `/jobs` | API and worker | Job files, `accounts.sock`, `setup.sock` and the temporary `enroll.sock` |
| `/state` | Worker | Enrollment, Tailscale identity, Apple sessions, signing keys, installed app records and disk-backed temporary space |

Web mounts only temporary memory at `/tmp`. All application roots are read-only.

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
kubectl exec deployment/sidelight -c api -- /sidelight-api token
kubectl port-forward service/sidelight 8787:80
```

Open [the local page](http://127.0.0.1:8787/) while port forwarding runs. Sign in as **sidelight** with the token as the password. Native clients send `Authorization: Bearer <token>`. Only GET and HEAD for `/healthz` and `/api/v1/openapi.json` are public. The web readiness check calls the proxied health path. The API probes run `/sidelight-api healthcheck` on loopback. The worker liveness probe watches a heartbeat even before enrollment.

The default token is generated once at `/data/api-token`. For a managed token, mount an existing Secret read-only in **api** only, with a group-readable file (mode 0440) containing 64 random hexadecimal characters. Set `SIDELIGHT_TOKEN_FILE` in that container to its absolute file path. Keep this setting across upgrades and restart after rotation. Never store credential values in YAML, image layers, URLs or logs.

### Private HTTPS gateway

For enrollment and access from another machine, use a private gateway you control with a trusted certificate and a stable HTTPS origin such as `https://store.example`. Point it at `Service/sidelight` port 80. Limit inbound access to the gateway and health probes. Restrict the internal plaintext hop to a trusted network or protect it with transport encryption. The manifests create no Ingress and impose no cluster-specific network policy.

- Preserve the original `Host` including any nonstandard port, `Origin`, `Sec-Fetch-Site`, `Authorization` and `X-Sidelight-Client`. Keep absent headers absent. Browser account requests require a matching HTTPS origin or local loopback. Forwarded scheme headers cannot satisfy this check.
- Pass HTTP/1.1 `POST /api/v1/enrollment` with `Connection: Upgrade` and `Upgrade: sidelight-enrollment-v1`. Support the 101 response and three simultaneous bidirectional streams for at least three minutes. Allow this custom protocol explicitly if the gateway only supports WebSocket by default. Use the final address without redirects.
- Allow raw uploads up to 1 GiB and transfers up to 30 minutes. Allow over three minutes for account operations. Disable request and response buffering, caching and retries for these routes. **Never log request or response bodies, authorization headers, pairing codes or sign-in URLs.** Apply the same rule to tracing, error reports and gateway plugins.
- Allow outbound DNS and HTTPS from the Pod for API source downloads, optional S3, Apple, Anisette and Tailscale. Allow the worker's Tailscale connectivity to the device. The Pod shares one network namespace. No worker port or additional Service is required.

## Set up an iPhone or iPad

Follow the [device prerequisites and USB approval steps](../../docs/server-worker.md#what-you-need). Pair only with a server you control. Start with device writes and new certificates disabled. All the settings below belong to **worker**. Each change recreates the Pod, so finish any active setup or operation first. Keep desired settings in your site overlay for future applies.

**Optional web setup.** While enabled, anyone with the owner token can start pairing and link the server to Tailscale. The default is `0`. Enable it only for setup.

```sh
kubectl set env deployment/sidelight --containers=worker SIDELIGHT_ALLOW_WEB_SETUP=1
kubectl rollout status deployment/sidelight
```

1. Sign in over private HTTPS, choose **Set up device** and get a code. Enter the HTTPS address, owner token and one-time code in the desktop app within three minutes with the device connected over USB. Confirm the pairing on the device. The receiver cannot replace an existing pairing.
2. Link the worker from the web UI using the same Tailscale user as the device. Keep the pairing code, setup ID and login URL private. Stay in the initiating session to see the result.
3. Probe the device's Tailscale IP and save it from the web UI. Turn off the computer and repeat the probe. A nonempty `SIDELIGHT_DEVICE_ADDRESS` pins the address at deployment and prevents changing it in the browser. Leave it empty to use the saved address.
4. Close web setup when finished. The operator controls device changes and signing certificates separately.

```sh
kubectl set env deployment/sidelight --containers=worker SIDELIGHT_ALLOW_WEB_SETUP=0
kubectl rollout status deployment/sidelight
```

**Terminal alternative.** Web setup may stay disabled. Start the receiver in a private terminal, complete USB pairing from the desktop app, then link and probe. Replace `store.example` with the HTTPS hostname. Repeat the probe with the desktop off.

```sh
kubectl exec -it deployment/sidelight -c worker -- sidelight-enroll receive /state/enrollment store.example
kubectl exec -it deployment/sidelight -c worker -- sidelight-enroll link /state/enrollment
kubectl exec -it deployment/sidelight -c worker -- sidelight-enroll probe /state/enrollment
```

For terminal setup, set `SIDELIGHT_DEVICE_ADDRESS` to the verified IP on the worker, for example with `kubectl set env deployment/sidelight --containers=worker SIDELIGHT_DEVICE_ADDRESS=100.64.0.1`.

**Apple sign-in and permissions.** Use **Apple Account** over private HTTPS. The gateway, web and API handle the password in transit. For terminal sign-in directly on the worker, use `kubectl exec -it deployment/sidelight -c worker -- sidelight-cli account login`. Leave `SIDELIGHT_TEAM_ID` empty for the selected team, or pin a specific ten-character team ID. [Changing that pin affects existing installations](../../docs/server-worker.md#5-allow-device-changes).

Only the operator can enable device writes. Allow creation of a signing certificate only if needed for the first install, then return that permission to `0` after the operation finishes.

```sh
kubectl set env deployment/sidelight --containers=worker SIDELIGHT_ALLOW_DEVICE_WRITES=1
kubectl rollout status deployment/sidelight
```

If needed, run `kubectl set env deployment/sidelight --containers=worker SIDELIGHT_ALLOW_NEW_CERTIFICATE=1` before the first install. Wait for rollout, complete the install, then run `kubectl set env deployment/sidelight --containers=worker SIDELIGHT_ALLOW_NEW_CERTIFICATE=0`.

## Docker alternative

Use the [same images and worker settings](../../docs/server-worker.md). For a combined local deployment, build as above and start from the repository root.

```sh
docker compose -f compose.yaml -f compose.worker.yaml up -d --no-build --pull never --wait
docker compose -f compose.yaml -f compose.worker.yaml exec api /sidelight-api token
```

Add `-f compose.s3.yaml` before `-f compose.worker.yaml` for [S3](../../docs/server-store.md#s3-compatible-storage). Omit the worker overlay for the library alone. Compose publishes only web on `127.0.0.1:8787`. The API uses its own outbound network for HTTPS source downloads and optional S3. For optional web setup, set `SIDELIGHT_ALLOW_WEB_SETUP=1` in the environment before `up`. Unset it and rerun `up` when finished. Keep any other intended worker settings in place across recreations.

## Maintenance and offline checks

- Wait for idle, stop the Deployment and back up the entire claim and any S3 data together. Encrypt backups. Keep the claim when upgrading. Never run a second copy against the same state or prefix. Recreate upgrades briefly interrupt service. Check any uncertain operation on the device before retrying.
- If initialization fails, inspect `kubectl logs deployment/sidelight -c prepare-storage` and verify storage ownership and private modes. Do not recursively grant group permissions or delete the claim to fix a mount error.
- For offline checks, use Python 3 with PyYAML and standalone Kustomize. The second command also needs Compose, the three local images and a Docker engine supporting volume subpaths. It uses disposable storage, no external network, no cluster and no real credentials or device.

```sh
python3 deploy/kubernetes/test.py
python3 deploy/kubernetes/test.py --docker
```

The Docker exercise checks the rendered init command, shared network namespace, storage mounts, probes, authenticated routes, account socket and the HTTP 101 enrollment response. It cannot verify your cluster's volume driver, gateway or physical device. Also run [the Compose tests](../../docs/server-store.md#verify-locally) and `python3 tools/test-worker.py` for the paired Docker flow.
