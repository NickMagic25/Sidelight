# 0009: Finish the server's setup on the web page

- Status: Accepted. Not yet proved with a real device or Tailscale network
- Date: 2026-12-24
- Changes [0005](0005-headless-device-worker.md): enrollment and Tailscale no longer have to be started in a terminal
- Changed by [0010](0010-one-rust-server.md), where the worker's settings belong to the server, and
  [0011](0011-several-devices.md), where each device is set up separately
- Extended by [0014](0014-pair-apple-tv-on-the-web-page.md), which pairs an Apple TV from the page. With
  [0013](0013-deployment-managed-tailscale.md), the page has no Tailscale step

## Context

Starting enrollment, linking Tailscale and checking the connection need commands inside the worker's container. That is hard for
people who run containers through a web interface, and awkward on Kubernetes.

## Decision

**The owner can allow setup from the web page** with `SIDELIGHT_ALLOW_WEB_SETUP=1` on the worker. It is off by default. The page can
then start enrollment, link the server to Tailscale, check the connection and save the address that passed.

**Two permissions stay with the deployment.** `SIDELIGHT_ALLOW_DEVICE_WRITES` and `SIDELIGHT_ALLOW_NEW_CERTIFICATE` can only be set
where the server is configured, not on the page.

**Setup can't replace what's there.** A server that already has a pairing refuses another one. The one-time code and Tailscale
link are shown only to the page that started the step, and the link must be on Tailscale's own site. Like Apple sign-in, setup
needs HTTPS or `localhost`.

**The commands stay.** They do the same job with web setup off. If `SIDELIGHT_DEVICE_ADDRESS` is set, it is used instead of the
address saved by the page.

## Alternatives considered

- **Commands only.** Someone with just the owner token then can't pair a device. That is why this is still the default.
- **Always allowing web setup.** Simpler, but it widens what a leaked token can do on every server, including finished ones.
- **Allowing all permissions on the page.** One place for everything, but then the token alone could let itself change apps.

## Tradeoffs

- **While web setup is on, the owner token can start a pairing and link the server to a Tailscale account.** Pairing still needs
  someone to approve it on the device. Turn web setup off when finished.
- With commands, the one-time code came from a separate, more trusted place than the page. Shown on the page, it no longer
  proves that the person has access to the server itself.

## Revisit when

- There is a separate administrator sign-in, so that setup doesn't share a token with everyday use.
