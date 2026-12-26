# Sidelight Helm chart

Runs the private Sidelight server: one Pod with the web and API containers, a Service and a persistent volume claim.
The [Kubernetes guide](../../deploy/kubernetes/README.md) covers storage requirements, gateway requirements and device
setup, which are the same for both. Every setting is described in [values.yaml](values.yaml).

## Install

Build both images with `docker compose build`, then push them to a registry your cluster can reach. Set `api.image` and
`web.image`. The defaults, `sidelight-server:local` and `sidelight-web:local`, only work if you import the images into
every node.

```sh
helm upgrade --install sidelight charts/sidelight --namespace sidelight --create-namespace -f my-values.yaml
```

[gateway-s3.values.yaml](examples/gateway-s3.values.yaml) is a complete example with Envoy Gateway, the Tailscale
operator, S3 and External Secrets. All its names and addresses are placeholders.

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

The server allows one writer, so an upgrade stops the old Pod before starting the new one. Set `replicaCount: 0` to stop
it for a backup.

`helm uninstall` keeps the claim unless `persistence.retain` is `false`. Installing again with the same release name and
namespace picks it up.

## Move from the Kustomize manifests

1. Wait for active operations to finish and [back up](../../docs/server-worker.md#back-up).
2. Copy your settings into a values file, with `persistence.existingClaim: sidelight`. The S3 endpoint, region and bucket
   move from the Secret to `s3`. If you set `SIDELIGHT_TEAM_ID`, keep it in `api.env`.
3. Delete the old Deployment, Service, Ingress and egress Services. **Keep the claim.**
4. Install the chart in the same namespace, then check that the old token still works and check each device's connection.

## Test

```sh
python3 charts/sidelight/tests/render_test.py
```

This renders the chart offline and needs Helm and PyYAML.
