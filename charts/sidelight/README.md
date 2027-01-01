# Sidelight Helm chart

Runs the private Sidelight server: one Pod with the web and API containers, a Service and a persistent volume claim.
Every setting is described in [values.yaml](values.yaml). To set up devices afterwards, follow the
[server guide](../../docs/server-worker.md).

## What the cluster needs

- **Storage** with working file locks, hard links, atomic renames, directory sync, Unix sockets, POSIX modes and `fsGroup`.
  Prefer `ReadWriteOncePod`.
- **Node disk space** or a second StorageClass, with S3. See [Storage](#storage).
- **A private HTTPS gateway** that keeps the `Host`, `Origin`, `Sec-Fetch-Site`, `Authorization` and `X-Sidelight-Client`
  headers. It has to pass the `sidelight-enrollment-v1` upgrade, uploads up to 1 GiB and transfers up to 30 minutes,
  without buffering, caching or retries.
- **Logs without secrets.** Never log bodies, authorization headers or cookies.
- **Outbound DNS and HTTPS** from the Pod, and a route to your devices.

## Install

Build both images from this checkout, tag them for a registry your cluster can reach and push them. Set `api.image` and
`web.image` to match. The images published with each release may not have S3 yet.

```sh
docker compose --env-file /dev/null build
for part in server web; do
  docker tag ghcr.io/second-light/sidelight-$part:latest registry.example.com/sidelight-$part:s3
  docker push registry.example.com/sidelight-$part:s3
done
```

The chart's defaults, `sidelight-server:local` and `sidelight-web:local`, only work if you import images with those names
into every node.

```sh
helm upgrade --install sidelight charts/sidelight --namespace sidelight --create-namespace -f my-values.yaml
```

## Storage

The chart always needs one claim. It holds the pairings, Apple sign-ins, signing keys, the list of apps the server
manages and the token, so losing it means setting up every device again.

| | Claim | Temporary disk |
| --- | --- | --- |
| Without `s3` | 20 GiB: all of the above, the library and temporary files | |
| With `s3` | 2 GiB: only the above | 20 GiB: temporary files |

- Change the sizes with `persistence.size` and `scratch.size`. A claim can grow if its StorageClass allows it, but
  never shrink. If you already have a larger one, set `persistence.size` to its size or the upgrade is refused.
- The temporary disk is the node's own by default (an `emptyDir`). To use any StorageClass instead, set
  `scratch.storageClassName`. Each Pod then gets a new volume, which Kubernetes deletes with the Pod.
- With the node's own disk, that much space must be free. The limit doesn't reserve it, and a Pod that goes over is evicted. If your
  namespace has a quota on temporary storage, set `ephemeral-storage` in `api.resources` too.
- Finished exports are temporary files as well. With `s3`, a new Pod doesn't have them, so download them before an upgrade
  or export again.
- Several releases can share one bucket and prefix, each with its own claim.
  [How that works](../../docs/server-store.md#several-servers-on-one-bucket).

## Your own certificates

To [sign with your own certificate](../../docs/server-worker.md#use-your-own-certificate) instead of an Apple ID, mount it from a Secret. Nothing
has to be uploaded, and the key stays off the claim.

```yaml
certificates:
  - name: work
    existingSecret: sidelight-certificate
```

The Secret needs one key ending in `.p12`, at least one ending in `.mobileprovision`, and the `.p12`'s password in a key named `password`. Leave out
`password` if it has none.

With the External Secrets Operator, store the two files as base64, because most secret stores only hold text. `decodingStrategy: Base64` turns them
back into files:

```yaml
externalSecrets:
  enabled: true
  items:
    - name: sidelight-certificate
      spec:
        refreshInterval: 1h
        secretStoreRef: {kind: ClusterSecretStore, name: my-store}
        target: {name: sidelight-certificate, creationPolicy: Owner}
        data:
          - secretKey: certificate.p12
            remoteRef: {key: apps/sidelight-certificate, property: p12, decodingStrategy: Base64}
          - secretKey: password
            remoteRef: {key: apps/sidelight-certificate, property: password}
          - secretKey: any-app.mobileprovision
            remoteRef: {key: apps/sidelight-certificate, property: profile, decodingStrategy: Base64}
```

- The Pod doesn't start until the Secret exists.
- A changed Secret reaches the running server within a few minutes, without a restart. Keep the same `name` when you renew a certificate, so apps
  that use it still find it.
- If a certificate can't be used, the server still starts. Look for `The mounted certificate` in the `api` container's log.

## Choose access

These are off by default and independent of each other.

| Setting | Use |
| --- | --- |
| `gatewayRoutes` | Gateway API. With Envoy Gateway, also enable `backendTrafficPolicy` or pairing an iPhone or iPad fails |
| `tailscale.ingress` | Private HTTPS from the Tailscale operator |
| `ingress` | Any other ingress controller. It must pass the `sidelight-enrollment-v1` upgrade |
| `tailscale.egress` | Outbound connections to your devices through the operator. Otherwise the server uses its embedded connections |

With `tailscale.egress` or a Multus network annotation, web listens only on the Pod IP, so `kubectl port-forward` can't
reach it.

A route in another namespace needs a `ReferenceGrant` for the Service. The chart doesn't create one.

## Change settings

Use `helm upgrade` instead of `kubectl set env`, which the next upgrade may revert. To pair a device, set
`devices.allowWebSetup` to `true`, then back to `false`. Each change to the server restarts it, so wait for active
operations to finish.

Only one server can use a claim, so an upgrade stops the old Pod before starting the new one. Expect a short outage. Set
`replicaCount: 0` to stop it for a backup.

`helm uninstall` keeps the claim unless `persistence.retain` is `false`. Installing again with the same release name and
namespace picks it up.

## Test

```sh
python3 charts/sidelight/tests/render_test.py
```

This renders the chart offline and needs Helm and PyYAML.
