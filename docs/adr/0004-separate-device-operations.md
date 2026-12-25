# 0004: Device operations stay out of the store

- Status: Superseded by [0005](0005-headless-device-worker.md)
- Date: 2026-12-24

> Kept for its history. The web and API services still never contact a device, but the server now has a worker that does.
> Statements below that device work is unavailable no longer apply.

## Context

The long-term aim is a server that can install, refresh and update apps while the owner's computer is off. The server
would need a pairing the device trusts, a network route to it, and an Apple account or certificate for
signing.

Whether an independent Linux server can do the first two is still unproved. The
[enrollment experiment](../server-enrollment.md) has an offline rehearsal, but no result from a physical device.

## Decision

**The web and API services never contact a device.** They hold no pairing records, Apple credentials or signing keys, and
need no USB access. They also need no Tailscale identity.

**The API says plainly what it can't do.** `capabilities` reports install, refresh and update as unavailable, the device
list is empty, and a valid request to `POST /api/v1/operations` returns 501. Nothing is queued. The
[request shape](../../apps/sidelight-api/http.go) is reserved so that clients can be designed around it.

## Proposed device worker

If the experiment succeeds, a separate worker would carry out device operations. It alone would hold the pairing and the
route to the device, and would fetch IPAs from the API like any other client. A fault or break-in in the web or API
service would then not directly expose the device's trust.

**Enrollment.** The experiment has a Mac relay one USB-connected device's pairing service, so that the server creates a
pairing of its own. The Mac's trust record is not copied.

**Connectivity.** The worker would open connections outward to the device. The physical trial should compare the available routes.

| Option | What to know |
| --- | --- |
| A Tailscale helper run by the worker | What the experiment uses, building on [Refresh from anywhere](../refresh-from-anywhere.md). It works as an ordinary process, with no change to the host's network |
| A Tailscale [sidecar container](https://tailscale.com/docs/kubernetes) | Keeps the network identity outside the worker's image. In userspace mode, the worker has to connect through its proxy |
| [Egress managed by the Tailscale Kubernetes operator](https://tailscale.com/docs/kubernetes-operator/egress) | Uses the operator's existing features. It must be shown to carry every port the device's services use |

The experiment accepts only untagged Tailscale nodes that belong to the device's owner. A sidecar or operator proxy with a
tagged identity would fail that check, so choosing one means deciding how else to confirm the right device.

How people reach the web page is a separate choice. A reverse proxy, a sidecar or an operator-managed ingress can all
provide a private HTTPS address without changing either image, and none of them gives the server access to a device.

## Alternatives considered

- **Putting device access in the API.** Fewer parts, but the service that accepts uploads would also hold device trust and
  signing secrets.
- **Copying the Mac's pairing record to the server.** Quicker, but it shares one identity between two machines and
  wouldn't show that the server can work on its own.
- **Accepting jobs now and running them later.** Clients would show progress for work that nothing can do.

## Tradeoffs

- The original library release had no worker. [ADR 0005](0005-headless-device-worker.md) added server-side installation and refresh.
- A worker will add a third component, with its own secrets, updates and monitoring.
- The reserved request may have to change once real device work shows what it needs.

## Revisit when

- **The physical trial passes**, with the Mac off, the device on another Wi-Fi network, and its identity and all three
  services confirmed. Write a new record for the worker and its connection. Installing, updating and renewing still need
  their own tests and the owner's approval.
- **The trial fails.** Record which step failed. An unreachable device and a refused pairing call for different answers.
- Device jobs need to survive restarts. See when [PostgreSQL would earn its cost](0003-immutable-ipa-storage.md#revisit-when).
