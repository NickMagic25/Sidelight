# 0003: Immutable IPAs in a folder

- Status: Accepted
- Date: 2026-12-24

## Context

The owner wants to keep several versions of an app, go back to an earlier one, and lose nothing when a container is
replaced.

The version written inside an IPA can't identify it. Two different files can carry the same version and build number,
and those labels come from whoever made the file.

## Decision

**A stored IPA never changes.** Its ID is the SHA-256 of its bytes. Uploading the same bytes again is refused as a
duplicate, and different bytes always become a separate entry. Deleting one version leaves the others alone.

**Files and metadata stay together** in [a private folder](../../apps/sidelight-server/src/catalog/disk.rs), which can be a Docker
volume or a host path.

Each IPA has a small JSON record beside it, which also holds the app's icon. A newer server may rewrite the record once to
add details it reads from the IPA, but never the IPA. Startup checks that both files exist, the record identifies the right
archive and the lengths match. It avoids reading every IPA at startup. The client should check the digest against the ID to detect same-length corruption.

**The owner chooses which version to hand out.** Each bundle ID can have one default, and
`GET /api/v1/bundles/{bundleId}/ipa` always serves it. [Uploading never changes the default](../../apps/sidelight-server/src/catalog/http.rs),
even if the new file claims a higher version. The default can't be deleted until another is chosen or it is cleared. A client that lost the response to a change can ask for a settled list. The API returns 503 while a selection or deletion is pending.

**One API process writes to a library.** It keeps the list of apps in memory and orders its own changes. A lock in the
data folder stops a second process from using the same folder.

## What a rollback changes

Choosing an earlier default changes which file the next download gets. It doesn't contact a device, replace an installed
app or restore the app's data. Putting an older version on the device is a separate **Update** by the
[worker](0005-headless-device-worker.md). Whether iOS would install an older build over a newer one, and whether the app could still
read its data, are separate questions that this project hasn't tested. It also has nothing to do with downgrading iOS
itself.

## Alternatives considered

- **Overwriting a "latest" file.** Simple, but it destroys the version you would go back to.
- **Making the highest version the default.** Version labels are untrusted and don't always sort, and an upload could
  then change what every client downloads.
- **PostgreSQL from the start.** It would handle several writers and richer queries, but adds a service to run, upgrade
  and back up. The IPAs would still need a disk, and backups of the two would have to match.
- **SQLite.** No extra service, but it still allows only one machine to write in practice.

## Tradeoffs

- Every version takes its full size. Nothing you add is removed automatically, only older versions of
  [apps you follow](0008-apps-from-links.md), to stay within your limits. A version the server manages on a device can't be
  deleted until the owner stops managing it.
- The API can't run as several replicas. An upgrade must stop the old process before starting the new one, which means a
  short outage.
- A volume shared over a network must support file locks for the lock to work.
- The generated owner token stays in the data folder. A new folder without a
  [managed token file](0002-authenticate-every-route.md) gets a new token.
- The list of apps managed on a device stays in the data folder too.
  [0005](0005-headless-device-worker.md#decision) explains why. Losing it stops their refreshes until the owner recovers them.
- The library is not a backup. Back up the volume separately.

## Revisit when

Consider storing metadata in PostgreSQL and keeping the IPAs in the folder when any of these needs arise.

- More than one API process must write, for example to avoid the outage during upgrades.
- There are several users with permissions, or a history of changes that people need to search.
- Device work outgrows [one operation at a time](0011-several-devices.md).
- The library is large enough that reading every record at startup, or holding the list in memory, is measurably slow.

A large total size in gigabytes isn't a reason by itself, because a database wouldn't hold the IPAs.
