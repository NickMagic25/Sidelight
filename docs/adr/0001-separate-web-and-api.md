# 0001: Separate web and API services

- Status: Accepted. Partly superseded by [0010](0010-one-rust-server.md)
- Date: 2026-12-24

> The web page and HTTP API are still separate images, for the reasons below. The API is no longer a Go program: since 0010, one
> Rust server holds the API and the device work.

## Context

The library needs a web page now and should be usable from a native iOS app later. If the web page had its own private
way in, the iOS app would need a second interface, and the two would drift apart.

Sidelight's code for Apple accounts, signing and devices is written in Rust. Storing and serving files needs none of it.

## Decision

Build two independently deployable images.

- **sidelight-api** runs a Go service that owns the stored files, their metadata and every rule
  about them. It has its own Go module and doesn't depend on the desktop app.
- **sidelight-web** [serves static files with Caddy](../../apps/sidelight-web/Caddyfile) and passes `/api/*` to the API. It
  has no access to storage.

All clients use the same HTTP API under `/api/v1`, described by an [OpenAPI document](../../apps/sidelight-server/openapi.json)
built into the API image. It uses JSON and raw file bodies, with no cookies and no HTML to parse. An iOS app can call the
API with the web service stopped.

Clients read `GET /api/v1/capabilities` to learn what the server can do. Install, update and refresh are available only
while the separate [device worker](0005-headless-device-worker.md) is ready.

Browsers see one origin, so the API needs no CORS rules.

## Alternatives considered

- **One image that serves both.** Simpler to run, but every change to the page would replace the process that owns the
  storage, and the API could not be deployed alone.
- **Pages rendered by the server.** Less browser code, but the iOS app would still need a separate API.
- **Reusing the desktop app's Rust code.** This would share a language, but the library needs none of its Apple or
  device code. Work that does need it belongs in the [worker](0005-headless-device-worker.md).

## Tradeoffs

- There are two images to build and keep compatible. The page reports a reply it doesn't understand as a possible
  version mismatch.
- The repository gains Go code beyond its existing Tailscale helper.
- Uploads made in a browser pass through one extra proxy.
- Once an iOS app is released, `/api/v1` has to stay compatible with copies people haven't updated.

## Revisit when

- A change would break existing clients. Add `/api/v2` beside `/api/v1` instead of changing what v1 means.
- The iOS app needs something the API can't offer cleanly, such as uploads that resume after a break.
- Running two services proves to be a real burden for people hosting this at home.
