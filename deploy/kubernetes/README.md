# Run the private Sidelight server on Kubernetes

One Pod runs two images. The Service sends traffic to **web** on port 8081. Caddy forwards API requests to **api** on `127.0.0.1:8080`. This Rust server owns the library, enrollment, signing and scheduled operations. The init container uses the same server image.

The library works before you pair anything. Each iPhone, iPad or Apple TV has its own pairing and managed apps. The server runs one device operation at a time. [The desktop can also run independently](../../docs/server-and-desktop.md).

For private HTTPS and device access, use the **Tailscale operator**. Its proxies run separately from the two Sidelight containers. To keep a previous installation's per-device Tailscale sign-ins and your own gateway, choose **embedded**. For Docker, see [the Compose instructions](#docker-alternative).

A [Helm chart](../../charts/sidelight/README.md) now covers the same options and is intended to replace these manifests.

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
| `/state` | api | Pairings, embedded Tailscale identities, Apple sessions, signing files, exports and disk-backed temporary space |

The image sets `HOME=/state`, `XDG_CONFIG_HOME=/state/config`, `TMPDIR=/state/tmp` and `SIDELIGHT_ENROLL_SOCKET_PATH=/state/enroll.sock`. The first pairing uses `/state/enrollment`. New devices use `/state/devices/<id>`. Web mounts only temporary memory at `/tmp`. All application roots are read-only.

For automatic updates, use the optional [staging component](staging/kustomization.yaml) to
[limit temporary signing space](../../docs/server-store.md#limit-temporary-signing-space). It works with each storage and network variant.

## Choose the deployment

Choose **one** directory. All four use the same claim and Deployment. Keep the selection for subsequent changes.

| Device network | Local IPAs | S3 library |
| --- | --- | --- |
| Tailscale operator | `deploy/kubernetes/tailscale` | `deploy/kubernetes/tailscale-s3` |
| Embedded | `deploy/kubernetes` | `deploy/kubernetes/s3` |

**S3 library.** Keep the claim for private state and temporary files. Use a dedicated `sidelight` prefix in a private bucket with consistent listing. Grant list access to that prefix and read, write and delete access to its objects. Follow the [single-writer and recovery guidance](../../docs/server-store.md#s3-compatible-storage). Changing the backend does not migrate existing IPAs.

Create Secret `sidelight-s3` in the same namespace before applying the S3 variant. Use your secret manager or the following example with credential files outside the checkout. Replace the non-secret example values. The endpoint must be an HTTPS origin with no path or embedded credentials. Only the API mounts the two credential files.

```sh
kubectl create secret generic sidelight-s3 \
  --from-literal=endpoint=https://s3.example.org \
  --from-literal=region=garage --from-literal=bucket=private-apps \
  --from-file=access-key=/etc/sidelight/access-key \
  --from-file=secret-key=/etc/sidelight/secret-key
```

### Configure the Tailscale operator

Skip this section for embedded networking. The operator provides [HTTPS Ingress](https://tailscale.com/docs/kubernetes-operator/ingress) to the web Service, including `/api`, and one [standalone egress proxy](https://tailscale.com/docs/kubernetes-operator/egress) per device. The Sidelight Pod runs without Tailscale credentials, host networking, a TUN device or extra capabilities.

1. [Install the operator](https://tailscale.com/docs/kubernetes-operator/install-operator) with support for standalone ingress and egress. Check that the `tailscale` IngressClass exists and allow the operator's proxy workloads in its own namespace. Enable MagicDNS and HTTPS certificates. Certificate names are public, so choose a non-sensitive label in [ingress.yaml](tailscale/access/ingress.yaml). It requests `sidelight`.
2. Let the operator's tag [own the two proxy tags](https://tailscale.com/docs/kubernetes-operator/reference/tags) before provisioning. Merge these examples into your policy, substituting your own operator tag, users and device IPs. Review existing grants and ACLs too. Any broad allow rule still grants access. Preserve other necessary access when narrowing it.

   ```json
   {
     "tagOwners": {
       "tag:sidelight-web": ["tag:k8s-operator"],
       "tag:sidelight-egress": ["tag:k8s-operator"]
     },
     "grants": [
       {"src": ["you@example.com"], "dst": ["tag:sidelight-web"], "ip": ["tcp:443"]},
       {"src": ["tag:sidelight-egress"], "dst": ["100.90.0.10", "100.90.0.11"], "ip": ["tcp:*"]}
     ]
   }
   ```

3. **Replace the examples in both files.** In [devices.yaml](tailscale/access/devices.yaml), set the [`tailscale.com/tailnet-ip` annotation](https://tailscale.com/docs/kubernetes-operator/egress/access-tailnet-service) on each `ExternalName` Service to the device's Tailscale IP. In [deployment.yaml](tailscale/access/deployment.yaml), map each IP to that Service's name in `SIDELIGHT_TAILSCALE_SERVICES`. Keep one entry and one Service per device, in the same namespace as Sidelight. Names must be single lowercase DNS labels starting with a letter. Remove unused examples. Keep at least one mapping.
4. Use addresses from `100.64.0.0/10` or `fd7a:115c:a1e0::/48` that your operator and network can route. Exclude the Tailscale DNS addresses `100.100.100.100` and `fd7a:115c:a1e0::53`. Omit both `spec.ports` and `tailscale.com/proxy-group`. Standalone proxies use [destination address translation](https://github.com/tailscale/tailscale/blob/v1.106.6/util/linuxfw/iptables_runner.go#L309-L312), preserving the port the device chooses. A shared egress ProxyGroup requires a list of ports in advance.
5. Restrict cluster access to the HTTP hop from the ingress proxy to web and the device routes from Sidelight to the egress proxies. Include DNS and health probes in your site policy. Tailnet rules see the proxy's tag, so other workloads able to use the egress proxies could also use its permissions. Restrict access to the proxy namespace, state Secrets and Service definitions.

The overlays set `SIDELIGHT_NETWORK=external` with only the Service map. The server uses the pairing to verify device identity. It won't fall back to a direct connection or start an embedded Tailscale node. If an IP changes, update both files and your grants, redeploy and check the new address. Update any pinned address too. With either external deployment, the server can't tell whether a connection uses a relay, so the [100 MB limit](../../docs/server-worker.md#apps-over-100-mb) applies.

For **Find Apple TVs**, set up the optional [second network interface](../APPLE-TV.md#kubernetes) before applying. The Pod needs an address on the TV's subnet as well as multicast DNS and a TCP path to its pairing services. A reflector alone is insufficient. The file-based pairing option works without this interface.

### Apply and inspect

Set the path from the table above. Review the rendered resources before applying them. Wait for active operations to finish before changing an existing installation.

```sh
overlay=deploy/kubernetes/tailscale
kubectl kustomize "$overlay"
kubectl apply -k "$overlay"
kubectl rollout status deployment/sidelight
```

For operator deployments, check the HTTPS address and each egress target. Substitute the names you configured.

```sh
kubectl get ingress sidelight
kubectl get service sidelight-tv sidelight-phone
```

The operator replaces each `pending.invalid` with a proxy Service DNS name. Keep GitOps from reverting that field. Wait for the actual Ingress address and certificate, then open the HTTPS URL, for example `https://sidelight.example.ts.net`. A healthy Deployment checks the app locally. Verify access from an authorized client and denial for an unauthorized client, then check each device separately.

When moving from embedded, keep the old connections until you have verified every device. Switching manifests alone doesn't delete old Ingress or egress Services. If reverting, restore the previous gateway and sign-ins, reapply your embedded overlay and retire the dedicated operator resources and permissions when unused. Preserve the claim.

## Connect privately

**For several people,** add the [oidc component](oidc/kustomization.yaml) to your overlay and follow [Sign-in and users](../../docs/users.md). They then sign in at your identity provider. The rest of this section describes the default, one owner token.

Read the owner token in a private terminal. Anyone with this token controls the library, accounts and enabled device operations.

```sh
kubectl exec deployment/sidelight -c api -- /usr/local/bin/sidelight-server token
```

- **Operator** deployments use the HTTPS address above. Web listens only on the primary Pod IP (`status.podIP`) to keep plaintext HTTP off secondary interfaces. The local port-forward path below requires a loopback listener and is unavailable in these overlays.
- **Embedded** deployments can run `kubectl port-forward service/sidelight 8787:80` and open [the local page](http://127.0.0.1:8787/) while forwarding runs.

Sign in as **sidelight** with the token as the password. Native clients send `Authorization: Bearer <token>`. Only GET and HEAD for `/healthz`, `/api/v1/openapi.json` and the static sign-in page (`/signin`, `/signin.js`, `/handoff.js`, `/app.css`, `/icon.png`) are public, plus GET for `/api/v1/auth/login` and `/api/v1/auth/callback`, which return 404 without an identity provider, GET and HEAD for `/api/v1/auth/link`, and POST for `/api/v1/auth/link/token`, which needs a one-time code. The web readiness check calls the proxied health path. The API probes run `/usr/local/bin/sidelight-server healthcheck` on loopback.

The default token is generated once at `/data/api-token`. For a managed token, mount an existing Secret read-only in **api** only, with a group-readable file (mode 0440) containing 64 random hexadecimal characters. Set `SIDELIGHT_TOKEN_FILE` in that container to its absolute file path. Keep this setting across upgrades and restart after rotation. Never store credential values in YAML, image layers, URLs or logs.

### Private HTTPS gateway

For embedded networking, supply a private gateway with a trusted certificate and a stable HTTPS origin such as `https://store.example`. Point it at `Service/sidelight` port 80. Only the operator variants include an Ingress. Limit inbound access to the gateway and health probes. Restrict the internal plaintext hop to a trusted network or protect it with transport encryption. Supply your own cluster network policies.

Verify these requirements through your actual gateway, including the operator's HTTPS proxy.

- Preserve the original `Host` including any nonstandard port, `Origin`, `Sec-Fetch-Site`, `Authorization` and `X-Sidelight-Client`. With an identity provider, also preserve `X-Sidelight-User`, `Cookie`, `Set-Cookie`, `Accept` and `Sec-Fetch-Mode`. Keep absent headers absent. Browser writes require a matching HTTPS origin or local loopback. Forwarded scheme headers cannot satisfy this check.
- Pass HTTP/1.1 `POST /api/v1/enrollment` with `Connection: Upgrade` and `Upgrade: sidelight-enrollment-v1`. Support the 101 response and three simultaneous bidirectional streams for at least three minutes. Allow this custom protocol explicitly if the gateway only supports WebSocket by default. Use the final address without redirects.
- Allow raw uploads up to 1 GiB and transfers up to 30 minutes. Allow over three minutes for account operations. Disable request and response buffering, caching and retries for these routes. **Never log request or response bodies, authorization headers, pairing codes, cookies or sign-in URLs, including the query of `/api/v1/auth/callback`.** Apply the same rule to tracing, error reports and gateway plugins.
- Allow outbound DNS and HTTPS from the Pod for source downloads, optional S3, Apple and Anisette. Allow the configured device routes. Tailscale needs outbound access from the operator proxies or, in embedded mode, from the Sidelight Pod.

## Set up devices

Read the [device guide](../../docs/server-worker.md) before pairing. Only pair with a server you control. Start with device writes and new certificates disabled. The following settings belong to **api**. Each change recreates the Pod, so finish active work first. Keep the settings in your site overlay for future applies.

**Optional web setup.** While enabled, anyone with the owner token, or any signed-in user, can enroll devices. Enable it only during setup.

```sh
kubectl set env deployment/sidelight --containers=api SIDELIGHT_ALLOW_WEB_SETUP=1
kubectl rollout status deployment/sidelight
```

1. Sign in over private HTTPS. Choose the first device or **Add device**, select the platform and give the new device a distinct name.
2. For **iPhone or iPad**, get a code under **Device setup**. Enter the HTTPS address, owner token (or a [desktop token](../../docs/users.md#add-your-own-device)) and one-time code in the desktop app within three minutes with the device connected over USB. Approve pairing on the device.
3. For **Apple TV**, follow [Find Apple TVs](../APPLE-TV.md#pair-and-check) and enter the six digits shown on the TV. If the Pod can't see the TV, [copy the pairing from the desktop app](../../docs/server-worker.md#copy-the-pairing-from-the-desktop-app), which then shares it with the server. For a separate pairing, run `sidelight-cli apple-tv pair --for-server TV.sltv` on a Mac or Linux computer on its LAN. Under **Use a pairing file instead**, upload that private file (up to 16,384 bytes). Delete it after success. Anyone with it can access the TV.
4. In **embedded mode**, link the selected server connection with the same Tailscale user as the device. Keep the pairing code, setup ID and login URL private. Operator deployments skip this step.
5. Enter the device’s Tailscale IP and choose **Check connection**. In operator mode, enter the exact IP in the map. A successful check saves the address. Repeat with the desktop off. A nonempty `SIDELIGHT_DEVICE_ADDRESS` pins **only the first device’s address**. Leave it empty to use the saved address. Set up each additional device separately.
6. Close web setup when finished.

```sh
kubectl set env deployment/sidelight --containers=api SIDELIGHT_ALLOW_WEB_SETUP=0
kubectl rollout status deployment/sidelight
```

**Removing a device.** Use [Remove device](../../docs/server-worker.md#remove-a-device) on the web page. With the operator, then delete its egress Service, its entry in the Service map and its address in the access rules. If it was the server's original first device, also clear `SIDELIGHT_DEVICE_ADDRESS`.

**Terminal alternative for the first iPhone or iPad.** This works only for the server's original first device. It refuses to run after you remove that device. Web setup may stay disabled. Start the receiver in a private terminal and complete USB pairing from the desktop app. Replace `store.example` with the HTTPS hostname. The image already points the receiver at the server's enrollment socket.

```sh
kubectl exec -it deployment/sidelight -c api -- sidelight-enroll receive /state/enrollment store.example
```

For embedded networking only, run `kubectl exec -it deployment/sidelight -c api -- sidelight-enroll link /state/enrollment`. Then check the address in either mode.

```sh
kubectl exec -it deployment/sidelight -c api -- sidelight-enroll probe /state/enrollment
```

Repeat the probe with the desktop off. The terminal probe doesn't save the address. Set `SIDELIGHT_DEVICE_ADDRESS` to the verified IP on **api**, for example with `kubectl set env deployment/sidelight --containers=api SIDELIGHT_DEVICE_ADDRESS=100.90.0.10`.

**Apple sign-in and permissions.** Use **Apple Account** over private HTTPS. The gateway, web and API handle the password in transit. For terminal sign-in directly on the server, use `kubectl exec -it deployment/sidelight -c api -- sidelight-cli account login`. Leave `SIDELIGHT_TEAM_ID` empty for the selected team, or pin a specific ten-character team ID.

Only the operator can enable device writes. Allow creation of a signing certificate only if needed for the first install, then return that permission to `0` after the operation finishes.

```sh
kubectl set env deployment/sidelight --containers=api SIDELIGHT_ALLOW_DEVICE_WRITES=1
kubectl rollout status deployment/sidelight
```

If needed, run `kubectl set env deployment/sidelight --containers=api SIDELIGHT_ALLOW_NEW_CERTIFICATE=1` before the first install. Wait for rollout, complete the install, then run `kubectl set env deployment/sidelight --containers=api SIDELIGHT_ALLOW_NEW_CERTIFICATE=0`.

## Docker alternative

For the recommended [Tailscale sidecar](../../docs/server-worker.md#connect-the-server-to-tailscale), configure the tailnet grants first. Use Compose with [`!reset` support](https://docs.docker.com/reference/compose-file/merge/#reset-value) and a private, non-ephemeral tagged auth key outside the checkout. The [sidecar](../../compose.tailscale.yaml) reads the key [from a file](https://github.com/tailscale/tailscale/blob/v1.106.6/cmd/containerboot/main.go#L14-L15) and keeps its node identity in `tailscale-state`. Protect and back up that volume with the other two.

From the repository root, keep these variables set for every Compose command. Append `:compose.s3.yaml` to `COMPOSE_FILE` for [S3](../../docs/server-store.md#s3-compatible-storage).

```sh
export COMPOSE_FILE=compose.yaml:compose.tailscale.yaml
export SIDELIGHT_TAILSCALE_AUTHKEY_FILE=/etc/sidelight/tailscale-authkey
docker compose build
docker compose up -d --no-build --wait
docker compose exec api /usr/local/bin/sidelight-server token
```

The [userspace sidecar](https://tailscale.com/docs/features/containers/docker/docker-params) and both Sidelight services join the namespace held by the unprivileged `network` service. This service runs only `sleep` using the same Tailscale image, so restarting the sidecar keeps all three on the same loopback. Follow the [Docker guide](../../docs/server-worker.md#connect-the-server-to-tailscale) to keep host routes separate from the sidecar. [Serve](../tailscale/serve.json) sends private HTTPS traffic to web on `127.0.0.2:8081`. The API uses `127.0.0.2:8080` and `SIDELIGHT_TAILSCALE_SOCKS5=127.0.0.2:1055` for device traffic. These binds avoid [userspace forwarding to 127.0.0.1](https://github.com/tailscale/tailscale/blob/v1.106.6/wgengine/netstack/netstack.go#L1816-L1820). Only allow HTTPS on TCP 443 to the node. No host ports are published. Open the assigned HTTPS name after checking that the node has signed in.

For embedded networking use `compose.yaml` alone or with `compose.s3.yaml`. It publishes only web on `127.0.0.1:8787`. Both modes keep the `library` and `worker-state` volumes. For web setup, set `SIDELIGHT_ALLOW_WEB_SETUP=1` before `up`. Unset it and rerun `up` when finished. Preserve your other settings across recreations.

## Maintenance and offline checks

- Wait for idle, stop the Deployment and back up the entire claim and any S3 data together. Encrypt backups. Keep the claim when upgrading. Never run a second copy against the same state or prefix. Recreate upgrades briefly interrupt service. Check any uncertain operation on the device before retrying.
- If initialization fails, inspect `kubectl logs deployment/sidelight -c prepare-storage` and verify storage ownership and private modes. Avoid recursively granting group permissions or deleting the claim.
- Render all four variants with Python 3, PyYAML and standalone Kustomize. The checks include both optional TV attachments. Add `--compose` to check Docker configurations with and without the TV LAN. The `--docker` option includes those checks and exercises both local-storage network modes using the two current images, Compose and a Docker engine supporting volume subpaths.

```sh
python3 deploy/kubernetes/test.py
python3 deploy/kubernetes/test.py --docker
python3 tools/test-store.py
python3 tools/test-worker.py
```

These tests use disposable storage and synthetic inputs. The Pod exercise checks initialization, shared networking, mounts, probes, authenticated routes, account listing and the HTTP 101 enrollment response. The device test uses the real setup helper and simulates device operations. Add `--browser` to that test with Node, Playwright and Chrome available. With the previous API and worker images still tagged locally, run `python3 tools/test-store-migration.py` to test an upgrade on freshly generated volumes. See the [library tests](../../docs/server-store.md) for the S3 fixture.

The Compose test switches a disposable project to a local stand-in for the sidecar and back. It restarts just the sidecar, then checks the private listeners, token continuity and authenticated page through the restored host port. In the Pod test, a second loopback address stands in for the primary Pod IP.

These tests don't run Tailscale, a Kubernetes cluster, an Apple account or physical devices. Verify your volume driver, policy, device routes and HTTPS proxy separately. In particular, check `Host`, `Origin` and the custom enrollment upgrade end to end through Serve or Ingress.
