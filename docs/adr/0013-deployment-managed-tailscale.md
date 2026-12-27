# 0013: Let the deployment own the Tailscale connection

- Status: Accepted. Not yet proved with a real Tailscale network, cluster or device
- Date: 2026-12-25
- Changes [0005](0005-headless-device-worker.md) and [0011](0011-several-devices.md), where the server signs in to Tailscale once for each
  device and accepts only untagged nodes of the same user

## Context

The server made its own Tailscale connections: one sign-in for each device, each running out after 180 days by default. The web page still needed a
separate HTTPS gateway. People who already run Tailscale beside their containers had no way to use it, because the server refused
tagged nodes.

That refusal wasn't what proved the device's identity. The pairing and the device's own ID do that.

## Decision

**The recommended deployment brings one Tailscale connection for everything.** It carries the web page and API in over HTTPS, and the server's
connections out to the devices. There are still two Sidelight images. Tailscale's own containers are infrastructure beside them.

| Where | Page and API | Out to devices |
| --- | --- | --- |
| Docker | [Tailscale Serve](https://tailscale.com/kb/1312/serve) in a sidecar | The sidecar's SOCKS5 proxy, on loopback inside the containers' shared network |
| Kubernetes | The Tailscale operator's HTTPS Ingress | One [egress Service](https://tailscale.com/docs/kubernetes-operator/egress) for each device |

**`SIDELIGHT_NETWORK=external` selects it, with exactly one way out:** `SIDELIGHT_TAILSCALE_SOCKS5` or `SIDELIGHT_TAILSCALE_SERVICES`, a list
matching each device's Tailscale address to a Service. A missing or conflicting setting is refused. Sidelight sends device traffic
only to the configured proxy or Service. It never starts its own Tailscale helper in this mode.

**Docker keeps the network independent of the processes using it.** The `network` service reuses the pinned Tailscale image
to run only `sleep`, without credentials or volumes. The Tailscale sidecar, web and API share its network namespace. If the
sidecar owns the namespace instead, an automatic restart can leave the two Sidelight containers listening on the old loopback.
Compose's dependency restarts cover explicit Compose actions only. Replace all four together if the namespace owner changes.

**These nodes are tagged.** A tag belongs to the deployment, not to a person, and its sign-in doesn't run out by default. Docker has one node
for both directions. Kubernetes has separate ones, with separate tags.

**The device proves who it is, every time.** The server connects with the pairing it made for that device, then checks the device's ID and
kind before doing anything. A Tailscale address only says where to look.

**The tailnet's access rules decide who can connect.** The server no longer compares Tailscale users. The owner allows people to reach
the page, and the server's tag to reach only the chosen devices.

**The page can't choose a destination.** It accepts only a Tailscale address, never a host name or port, and Tailscale's own DNS addresses are
refused. The proxy isn't reachable from outside the containers.

**On Docker, only HTTPS leads in.** Tailscale's container can pass any port its access rules allow on to `127.0.0.1`. The page, API and proxy listen
on `127.0.0.2` instead, and no port is published on the host, so a rule that is too broad doesn't open them without HTTPS.

**Large apps are timed.** The server can't see whether Tailscale connected directly or through a relay. It sends an app over 100 MB, up to 1 GB, and
gives up before installing if it's going too slowly to be sent in 15 minutes.

**The earlier way stays,** as `embedded`. It is used when `SIDELIGHT_NETWORK` isn't set, so existing servers don't change. It still needs an
untagged node belonging to the device's user.

## Alternatives considered

- **Only the built-in connections.** Nothing else to run, but a sign-in for each device to renew, and a gateway to set up separately.
- **Accepting tags in the built-in connection.** Smaller, but it leaves the gateway and one node for each device.
- **An operator ProxyGroup for egress.** It spreads the load, but every port has to be listed, and the device chooses one of the ports it
  uses for each connection.
- **Giving the containers the host's network.** Simple, but it exposes the API and the proxy to the host.
- **Assuming a direct connection when the access rules allow one.** Rules say what is allowed, not which path is used.

## Tradeoffs

- **The tagged node can reach every device its rules allow.** Before, each connection could reach only its own user's devices. Tight rules now matter,
  because a new Tailscale network usually allows everything until its owner changes that.
- The Docker proxy uses Tailscale's network stack for [known peers](https://github.com/tailscale/tailscale/blob/v1.106.6/cmd/tailscaled/tailscaled.go#L772-L775).
  For an unknown address it can [try a system route](https://github.com/tailscale/tailscale/blob/v1.106.6/net/tsdial/tsdial.go#L645-L674).
  If the host also routes to the tailnet, block direct access to the tailnet ranges from the container networks so the host
  can't provide another identity. The pairing check applies in either case.
- **An app over 100 MB behind a relay uses the relay for a minute or more** each time before the server gives up.
- Tailscale's containers see the page's traffic after HTTPS ends, including the owner token and Apple password. They have to be trusted
  like any gateway.
- The auth key and the sidecar's saved state are new secrets to look after.
- On Kubernetes, adding a device also means adding a Service and an entry in the list.
- A device whose Tailscale address changes has to be checked again, and its Service updated.
- Turning on HTTPS in Tailscale publishes machine names in a public list of certificates.

## Revisit when

- Tailscale's containers can report the path they use. The size limit could then follow it.
- A real cluster has been tried. Tailscale's source shows that a standalone egress proxy forwards every port, but its guide doesn't promise it.
- iPhone and iPad pairing has been tried through Serve and the Ingress. It needs an HTTP/1.1 upgrade that is untested there.
