# Pair an Apple TV from the web page

Use this optional setup if you want **Find Apple TVs** to work from a container. You need a Linux server with an interface
on the TV’s network. If that isn't available, [copy the pairing from the desktop app](../docs/server-worker.md#copy-the-pairing-from-the-desktop-app)
or [use a pairing file](../docs/server-worker.md#if-the-server-cant-find-the-apple-tv). All of these let the server manage the TV over Tailscale once paired.

The **server** listens for Bonjour, even if you open the page on a different computer. Tailscale handles HTTPS and later
device connections. Initial discovery and pairing use the local network. A browser on the same Wi-Fi, a route to a distant
subnet or an mDNS reflector alone won't give the container a directly connected address on the TV’s subnet.

## Before attaching a network

- Choose a trusted LAN. The server accepts a directly connected TV with a private IPv4 address or an IPv6 unique local
  address. Keep the container’s LAN subnet distinct from its other networks. Allow multicast DNS (UDP 5353) and direct
  TCP connections to the TV’s advertised pairing services. Guest Wi-Fi with client isolation can prevent both.
- Use the Tailscale overlays below. They bind the API to loopback and the web listener to loopback in Docker or the
  primary Pod IP in Kubernetes. Keep the web listener off the extra LAN. Avoid host networking or publishing ports.
- These examples use an **existing** network and its address allocation. Changing the attachment can restart Sidelight.
  Wait for active operations to finish and keep the same project, volumes or claim, credentials and storage settings.

## Docker Compose

Start with [Connect the server to Tailscale](../docs/server-worker.md#connect-the-server-to-tailscale). On Linux, choose a
multicast-capable Docker network attached to the TV’s LAN, such as an existing
[macvlan network](https://docs.docker.com/engine/network/drivers/macvlan/). A regular Docker bridge is isolated from LAN
Bonjour. Use a Compose release that supports [`gw_priority`](https://docs.docker.com/reference/compose-file/services/#gw_priority).

From the repository root, keep the auth key file setting from the guide, replace the example network name and check the configuration.

```sh
export SIDELIGHT_TV_LAN=sidelight-tv-lan
export COMPOSE_FILE=compose.yaml:compose.tailscale.yaml:compose.apple-tv.yaml
docker network inspect "$SIDELIGHT_TV_LAN"
docker compose config --quiet
```

Check that the network exists and its subnet includes the TV. Compose only checks the configuration.
For S3, append `:compose.s3.yaml` to `COMPOSE_FILE` before running the check. Keep these settings for the
[startup commands](../docs/server-worker.md#1-start-the-server), with `SIDELIGHT_ALLOW_WEB_SETUP=1` during setup.
[`compose.apple-tv.yaml`](../compose.apple-tv.yaml) attaches the LAN to **network**, which holds the shared network
for **tailscale**, **api** and **web**. The storage network remains the default route. Tailscale Serve still handles HTTPS.

## Kubernetes

Follow the [Operator setup](kubernetes/README.md) for `tailscale` or `tailscale-s3`. The cluster needs
[Multus](https://github.com/k8snetworkplumbingwg/multus-cni/blob/master/docs/how-to-use.md) or a compatible plugin and a
`NetworkAttachmentDefinition` in Sidelight’s namespace. It must connect the Pod to the TV’s subnet, provide an address
and leave the primary interface’s default route in place. Make sure every node eligible to run the Pod has this network.

1. In [the Apple TV component](kubernetes/apple-tv/kustomization.yaml), replace `sidelight-tv-lan` with the attachment’s
   name. If you already use the networks annotation, preserve the other entries in its list.
2. In the chosen overlay’s `kustomization.yaml`, append `- ../apple-tv` under the existing `components:` key. Keep
   the Tailscale access component. For [tailscale](kubernetes/tailscale/kustomization.yaml) the result is

   ```yaml
   components:
     - access
     - ../apple-tv
   ```

   For [tailscale-s3](kubernetes/tailscale-s3/kustomization.yaml) keep `- ../tailscale/access` as the first item.
3. Render and deploy that overlay as in the Kubernetes guide. Check that the Pod template has the network annotation
   and the web container still binds to `status.podIP`. Allow web setup while pairing.

## Pair and check

On the Apple TV, keep **Settings → Remotes and Devices → Remote App and Devices** open. In the authenticated web page,
add an **Apple TV**, open its setup and choose **Find Apple TVs**. Pick the name, choose **Show code on TV**, enter the
six digits and choose **Pair** within three minutes of starting the search. If interrupted, reopen setup to see if the
pairing was saved.

[Check the connection](../docs/server-worker.md#check-the-connection) using the TV’s Tailscale address. On Kubernetes
that address must have a matching egress Service. After pairing all TVs, turn off web setup. You can remove the extra
LAN by dropping the Compose file or Kustomize component and redeploying with the same storage. Check the connection
again after removing it.

If the list is empty, check whether the container can see `_remotepairing-manual-pairing._tcp.local.` while the TV is
on the pairing screen. It also uses `_remotepairing._tcp.local.` after pairing. Check that the advertised address belongs
to the attached subnet. A successful Tailscale connection to the web page only verifies the browser’s route.

For an offline check, `python3 tools/test-tv-discovery.py` uses Docker, the local server image and a synthetic Bonjour
responder to exercise discovery, selection, cancellation and a refused pairing. It cannot verify your LAN or a real TV.
