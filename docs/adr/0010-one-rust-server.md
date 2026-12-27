# 0010: One Rust server image beside the web image

- Status: Accepted. Not yet proved on a cluster or with a real device
- Date: 2026-12-24
- Supersedes [0007](0007-one-deployment.md), and the split between API and worker in [0001](0001-separate-web-and-api.md) and
  [0005](0005-headless-device-worker.md)

## Context

The server had three images: web, a Go API and a worker. The worker's signing and device code was already Rust, shared with the
desktop app. The API and worker always had to match, shared a volume and passed work to each other through files and sockets.
That was a lot of machinery between two halves of one program, and every signing feature had to be described in both languages.

## Decision

**Two images.** `sidelight-web` stays as it is. [`sidelight-server`](../../apps/sidelight-server/src/main.rs) replaces the Go API and the worker with
one Rust program.

**Signing and device work run in a separate process.** The server starts a helper from the same build for each job. A crash or
hang there doesn't take the library down. Tailscale keeps its own [small Go helper](../refresh-from-anywhere.md), as in the desktop app.

**The server is its own program.** It shares Rust crates with the desktop app and `sidelight-cli`, but neither of them contains the server
or needs it.

**The HTTP API stays at `/api/v1`.** Existing replies keep their shape. Device actions now say which device they are for, as
described in [0011](0011-several-devices.md).

**What stays the same:** one owner token, the two public paths in [0002](0002-authenticate-every-route.md), unchanged IPAs in a folder or
bucket as in [0003](0003-immutable-ipa-storage.md), one running copy, and a desktop app that needs no server.

**An upgrade keeps the same storage.** The new server mounts the existing library at `/data` and the worker's storage at `/state`, under
their old volume names. The `/jobs` volume is no longer used. The owner waits until nothing is queued or running, stops the old
version and backs up all three volumes together before starting the new one. The first device keeps its ID, so its apps should keep
their refresh schedule.

**Starting an old image on upgraded storage isn't supported.** Going back means restoring the backup of all three volumes. Changes made
since that backup are lost.

## Alternatives considered

- **Keeping three images.** The strongest separation, and it already works. Every new feature would still cross two languages and a
  private protocol.
- **One image for everything, web included.** One fewer to run, but the page's files would sit beside the signing keys for no gain.
- **Calling the signing code inside the server process.** Less code, but one bad app file could stop the whole server.

## Tradeoffs

- **The wall between uploads and secrets gets thinner.** Before, the container that accepted uploads couldn't read the Apple session,
  signing keys or device pairings. Now it can. The signing helper runs as the same user with the same storage, so a separate process
  limits crashes, not access. A serious bug in handling uploads could reach those secrets.
- A rewrite can bring back bugs that were already fixed. The existing tests describe the behaviour to keep.
- Without a backup from before the upgrade, there is no way back to the old images.

## Revisit when

- Untrusted people can upload files. Then run the part that reads uploads as a different user, without access to `/state`.
