# 0003: Immutable IPAs in a folder or a bucket

- Status: Accepted
- Date: 2026-12-24

## Context

The owner wants to keep several versions of an app, go back to an earlier one, and lose nothing when a container is
replaced. Some people will use a disk, others a Kubernetes volume or S3-compatible storage they already run.

The version written inside an IPA can't identify it. Two different files can carry the same version and build number,
and those labels come from whoever made the file.

## Decision

**A stored IPA never changes.** Its ID is the SHA-256 of its bytes. Uploading the same bytes again is refused as a
duplicate, and different bytes always become a separate entry. Deleting one version leaves the others alone.

**Files and metadata stay together.** The administrator chooses one storage backend.

- [A private folder](../../apps/sidelight-server/src/catalog/disk.rs) can use a Docker volume, a host path or a Kubernetes
  persistent volume claim (PVC).
- [An S3-compatible bucket](../../apps/sidelight-server/src/catalog/bucket.rs), under a prefix used for nothing else. The
  bucket holds the whole library, so a new API container can start from it with an empty data folder. The data folder
  still provides temporary space for uploads and downloads.

Each IPA has a small JSON record beside it, which also holds the app's icon. A newer server may rewrite the record once to
add details it reads from the IPA, but never the IPA. Startup checks that both files exist, the record identifies the right
archive and the lengths match. In a bucket, a record
without its file is reported and left out instead: a late write can bring one back after a deletion. It avoids reading
every IPA at startup. The bucket backend verifies the digest on
download. For a local file, the client should check the digest against the ID to detect same-length corruption.

**The owner chooses which version to hand out.** Each bundle ID can have one default, and
`GET /api/v1/bundles/{bundleId}/ipa` always serves it. [Uploading never changes the default](../../apps/sidelight-server/src/catalog/http.rs),
even if the new file claims a higher version. The default can't be deleted until another is chosen or it is cleared. A client that lost the response to a change can ask for a settled list. The API returns 503 while a selection or deletion is pending.

**One API process uses a folder.** It keeps the list of apps in memory and orders its own changes. A lock in the data
folder stops a second process from using the same folder.

**Several can use a bucket.** None of them owns it, and there is no lock to clear after a crash. Some S3-compatible servers
accept a conditional write and ignore the condition: Garage 2.1.0 and 2.6.0 both overwrote the object. So the servers
[rely only on listings that show finished writes](../../apps/sidelight-server/src/catalog/bucket.rs).

- An app exists once its record does, and the record is written after the file. Two servers adding the same app write the
  same file.
- Each app's default is an object of its own, so two servers choosing for different apps never undo each other. For the
  same app, the last choice wins.
- A server that needs an app for a device says so with an object under `uses/`. It renews it daily, and others ignore one
  that is 30 days old.
- To delete an app, a server first writes an object under `removing/`, then looks for uses and defaults. A server that wants
  the app writes its use or default first, then looks for deletions. Whichever order these happen in, at least one of them
  sees the other. A deletion that never finished is ignored after 15 minutes.
- Every server reads the listing again before a change, and once a minute.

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
  and back up. The IPAs would still need a disk or bucket, and backups of the two would have to match.
- **SQLite.** No extra service, but it still allows only one machine to write in practice, and a library kept in a bucket
  would need its database stored and backed up somewhere else.

## Tradeoffs

- Every version takes its full size. Nothing you add is removed automatically, only older versions of
  [apps you follow](0008-apps-from-links.md), to stay within your limits. A version the server manages on a device can't be
  deleted until the owner stops managing it.
- One installation can't run as several replicas, even with a bucket, because its data folder has one user. An upgrade must
  stop the old process before starting the new one, which means a short outage.
- Sharing a bucket needs up-to-date object listings and clocks that roughly agree. Limits on followed apps count the shared
  library, so the servers [should have the same ones](../server-store.md#several-servers-on-one-bucket).
- Servers sharing a bucket trust each other. One with wrong or stolen credentials can change what the others hand out.
- A volume shared over a network must support file locks for the lock to work.
- Downloads from a bucket are first copied to local disk and checked against the ID, so they start later and need spare
  space.
- The generated owner token stays in the local data folder. With a bucket and a disposable data folder,
  supply a [managed token file](0002-authenticate-every-route.md) or each new folder gets a new token.
- The list of apps managed on a device stays in the data folder too, even with a bucket.
  [0005](0005-headless-device-worker.md#decision) explains why. Losing it stops their refreshes until the owner recovers them.
- Neither choice is a backup. Back up the volume or bucket separately.

## Revisit when

Consider storing metadata in PostgreSQL and keeping IPAs in the chosen backend when any of these needs arise.

- One installation has to run as several replicas, for example to avoid the outage during upgrades.
- There are several users with permissions, or a history of changes that people need to search.
- Device work outgrows [one operation at a time](0011-several-devices.md).
- The library is large enough that reading every record at startup, or holding the list in memory, is measurably slow.

A large total size in gigabytes isn't a reason by itself, because a database wouldn't hold the IPAs.
