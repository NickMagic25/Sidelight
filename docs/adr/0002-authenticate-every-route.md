# 0002: Private application routes and public health and schema reads

- Status: Accepted. Partly superseded by 0016 when an identity provider is set up
- Date: 2026-12-24
- Changed by [0016](0016-sign-in-through-an-identity-provider.md), which adds users, sessions and a public sign-in page. Without an identity provider,
  everything here still applies, except that the static sign-in page is public

## Context

The library holds private app files and the worker can change an enrolled device. A health monitor only needs
readiness, and developers building clients need the API contract. Neither needs the owner's full-access credential.

Native apps can attach a token to each request. A browser loading a page, its scripts and its images can't do that
without help, but it does support HTTP Basic sign-in.

## Decision

**Only GET and HEAD on two exact paths are public.** The [API](../../apps/sidelight-server/src/auth.rs) and
[web proxy](../../apps/sidelight-web/Caddyfile) expose the same exceptions.

| Path | What a caller can learn |
| --- | --- |
| `/healthz` | HTTP 200 when the library is ready or HTTP 503 when its settings are unavailable |
| `/api/v1/openapi.json` | The static API contract compiled into the image |

Both containers check `/healthz` without reading a token. It reports library readiness independently of the optional
worker. Device status, installed apps and the operation history stay private. The schema contains no live data.

The API checks all other requests before routing, including writes, unknown paths and redirects.
The web service asks the API to authenticate each request for a page, script or image. Enrollment
requires a bearer token and an operator-started, one-time session.

**One owner token supports both clients.**

| Client | Header | Extra rule for writes |
| --- | --- | --- |
| iOS app, scripts | `Authorization: Bearer <token>` | None for a client that isn't a browser |
| Browser | HTTP Basic, user `sidelight`, token as the password | Must come from the same origin and carry `X-Sidelight-Client: web` |

Browsers attach Basic credentials by themselves, even to a request that another site triggered. The extra rule stops
another site from using a signed-in browser to upload, delete or change the default. Browser requests from another origin
can't write with a Bearer token either.

**The API creates the token** from 32 random bytes on first start and keeps it in a private file in its data folder. The
owner reads it with the `token` command. A deployment can supply its own secret file through `SIDELIGHT_TOKEN_FILE`
instead. If that file is missing or invalid, the API refuses to start.

**TLS is the deployment's job.** Both containers speak plain HTTP, and Compose publishes only the web port, on loopback.
Neither Bearer nor Basic hides the token from someone watching the network, so any access from another machine needs
HTTPS or an equally private, encrypted connection in front.

## Alternatives considered

- **Authenticating the probes.** This would distribute the full owner credential to monitoring infrastructure.
- **A sign-in page with session cookies.** Better sign-out, but it adds session storage, expiry and a public page. **Now optional** with
  [0016](0016-sign-in-through-an-identity-provider.md).
- **User accounts or an outside identity provider.** Right for several people, too much for one owner. An identity provider is **now optional** too.
- **Trusting the private network alone.** Any other device or program on that network would then have full access.

## Tradeoffs

- The token gives full access, including deletion. With the [device worker](0005-headless-device-worker.md) on, it also lets
  its holder install apps on the enrolled device and [manage its Apple sign-in](0006-apple-sign-in-through-the-web.md). There are no separate users, read-only tokens, expiry dates or record
  of who did what.
- Replacing the token means restarting the API and signing in again on every client.
- Browsers decide how long to remember a Basic sign-in, so the page can't promise a complete sign-out. Use a private window on a shared computer and close every private window when finished.
- The API doesn't limit repeated wrong guesses. The token is too long to guess, but a gateway open to more people should
  limit request rates anyway.
- Anyone who can reach the service can see that it is running and discover the API surface.

## Revisit when

- ~~A second person needs access~~ (done in [0016](0016-sign-in-through-an-identity-provider.md)), or a client should be able to download but not delete.
- One lost device must be cut off without signing out the others.
- The service will be reachable from the public internet.
