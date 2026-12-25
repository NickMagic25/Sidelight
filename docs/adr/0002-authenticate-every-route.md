# 0002: Authentication on every route

- Status: Accepted
- Date: 2026-12-24

## Context

The library holds private app files, and anyone who can write to it can choose what other clients download. Public
exceptions, such as a health check or a schema, are easy to add and easy to forget.

Native apps can attach a token to each request. A browser loading a page, its scripts and its images can't do that
without help, but it does support HTTP Basic sign-in.

## Decision

**Nothing is served without the token.** That covers pages, scripts, images, health, the schema and unknown paths. The
[API checks the token](../../apps/sidelight-api/auth.go) before it looks at the route. The
[web service](../../apps/sidelight-web/Caddyfile) asks the API to check each request for a static file before serving it.
The API health check signs in. The web health check verifies that the API challenges an anonymous request.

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

- **Leaving health and the schema public.** Convenient for monitoring, but it adds exceptions and tells strangers what
  is running.
- **A sign-in page with session cookies.** Better sign-out, but it adds session storage, expiry and a public page.
- **User accounts or an outside identity provider.** Right for several people, too much for one owner.
- **Trusting the private network alone.** Any other device or program on that network would then have full access.

## Tradeoffs

- The token gives full access, including deletion. There are no separate users, read-only tokens, expiry dates or record
  of who did what.
- Replacing the token means restarting the API and signing in again on every client.
- Browsers decide how long to remember a Basic sign-in, so the page can't promise a complete sign-out. Use a private window on a shared computer and close every private window when finished.
- The API doesn't limit repeated wrong guesses. The token is too long to guess, but a gateway open to more people should
  limit request rates anyway.
- Monitoring tools need the token, or must treat a 401 as a sign that the service is up.

## Revisit when

- A second person needs access, or a client should be able to download but not delete.
- One lost device must be cut off without signing out the others.
- The service will be reachable from the public internet.
