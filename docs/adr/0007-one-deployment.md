# 0007: Deploy the web, API and worker together

- Status: Superseded by [0010](0010-one-rust-server.md)
- Date: 2026-12-24

> Kept for its history. The server is still one Compose project or one Pod with one running copy, but it has two images and no
> `/jobs` volume.

## Context

[0001](0001-separate-web-and-api.md) and [0005](0005-headless-device-worker.md) split the server into three images. People
running it at home want one thing to start, stop and upgrade. The images also depend on each other: the API and worker share
the private `/jobs` volume, including a socket, and their versions must match.

## Decision

**Three images, deployed as one unit.** They are built from the same revision and upgraded together.

- **Docker:** [`compose.yaml`](../../compose.yaml) with `compose.worker.yaml` (removed since).
- **Kubernetes:** one Deployment with one Pod holding all three containers. The
  [Helm chart](../../charts/sidelight/README.md) keeps that shape.

**One copy runs at a time.** Its storage has one user, and there is one worker for each device. An upgrade stops the old copy
before starting the new one.

**The containers stay separate inside the unit.** Each mounts only what it needs, so the web container can't read the library,
and only the worker mounts `/state`.

**On Kubernetes, one storage volume holds everything that has to last,** in separate folders for the library, `/jobs` and `/state`.
With the library in a bucket, temporary files go to a disk that is deleted with the Pod, and the volume can be small. One claim is
simpler to back up as a whole. If the worker stops responding, only its container is restarted.

**The API can connect out, but nothing outside can connect to it directly.** It needs outbound HTTPS to download apps and use S3.
In Compose, only the web service publishes a port, on loopback.

**Leaving the worker out is still supported.** The library works alone, and an app can use the API without the web service.

## Alternatives considered

- **One image with all three programs.** One fewer choice, but the service that accepts uploads would run beside the Apple
  session and signing keys with nothing between them.
- **A Kubernetes Deployment for each service.** It looks more flexible, but the API and worker need the same volume and socket,
  so they would have to run on the same machine anyway.

## Tradeoffs

- Upgrading any part restarts all of it, with a short outage. Work in progress on the device can end as `uncertain`, so
  upgrade when nothing is running.
- It can't be scaled out. One owner and one device don't need it.
- Containers in one Pod share a network address, so the Pod protects them from each other less than Compose's separate networks
  do.

## Revisit when

- One server looks after several devices, or the library has to stay up during worker upgrades.
