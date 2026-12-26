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

## Let people sign in

Set `auth.oidc` to use your identity provider instead of the owner token. [Sign-in and users](../../docs/users.md) covers the
provider's side, the groups and what each role can do.

```yaml
auth:
  oidc:
    enabled: true
    issuer: https://id.example.com/realms/home
    clientId: sidelight
    publicUrl: https://store.example.com
    existingSecret: sidelight-oidc # key client-secret
    adminGroups: [sidelight-admins]
    userGroups: [sidelight-users]
```

Create the Secret first, or render it with `externalSecrets`. Leave `existingSecret` empty only for a public client. Restart
the Pod after changing the client secret. The Pod must be able to reach the issuer address.

### Trust a private CA

Skip this if the provider's certificate comes from a public CA. Otherwise choose **one** source for the PEM bundle under
`auth.oidc.ca`. The server adds it to the public roots.

| Source | Set |
| --- | --- |
| A ConfigMap in the release namespace | `existingConfigMap` |
| A Secret in the release namespace | `existingSecret` |
| A [trust-manager](https://cert-manager.io/docs/trust/trust-manager/) `Bundle` that the chart renders | `trustManager.enabled` and `trustManager.sources` |

If trust-manager already puts a bundle in the release namespace, name its ConfigMap in `existingConfigMap`. To let the
chart render one:

```yaml
auth:
  oidc:
    ca:
      trustManager:
        enabled: true
        sources:
          - configMap: { name: home-ca, key: ca.crt }
```

- **trust-manager must already be installed,** with its `trust.cert-manager.io/v1alpha1` API.
- **You need permission to create a `Bundle`, which is cluster-wide.** Whoever installs or upgrades the chart needs it too.
- **ConfigMap and Secret sources are read from trust-manager's trust namespace,** `cert-manager` by default, not from the
  release namespace.
- The result is a ConfigMap in the release namespace only. If trust-manager is limited with `targetNamespaces`, include it.
- `Bundle` and ConfigMap share a name made from the namespace and release, so releases don't collide. If you set
  `trustManager.name`, it must be unique in the cluster.
- You don't need `useDefaultCAs`, because the server already trusts the public roots.

**A changed CA applies without a restart,** once Kubernetes has updated the mounted file, which can take a minute or more.
Keep the old and new CA in the bundle until the provider has switched. The Pod can't start while the ConfigMap or Secret is
missing.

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
