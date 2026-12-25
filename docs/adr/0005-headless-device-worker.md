# 0005: A headless worker does the device work

- Status: Accepted. Partly superseded by [0010](0010-one-rust-server.md). Not yet proved on a physical device
- Date: 2026-12-24
- Supersedes [0004](0004-separate-device-operations.md)
- Changed by [0006](0006-apple-sign-in-through-the-web.md), which lets the API pass an Apple sign-in to the worker,
  and [0009](0009-setup-through-the-web.md), which allows setup from the web page
- Changed by [0011](0011-several-devices.md), which allows several devices, and [0012](0012-full-signing-features.md), which allows
  replacing an app, sharing the signing key and revoking a certificate when a person confirms it
- Changed by [0013](0013-deployment-managed-tailscale.md), which lets the deployment provide the Tailscale connection

> The separate worker container, the `/jobs` volume and the table of who holds what below are history. The rules about proof, uncertain
> results, retries and one refresher for each app still apply.

## Context

The goal is a Linux server that installs, updates and refreshes apps by itself, **with every desktop computer switched
off**. The desktop app helps once: it asks for consent over USB and hands off to the server. After that, people use the web
page, or later an iOS app.

Record 0004 kept device work out of the store until a physical trial had passed. That left a library whose files still
had to be installed from a desktop, which is not the product.

## Decision

**Add a third container, the worker.** It signs apps and is the only part that contacts the device. The web and API
services keep the boundary set in 0004: no pairing record, Apple credentials, signing keys or Tailscale identity.

| Service | Holds | Never holds |
| --- | --- | --- |
| Web | Static files | Anything private |
| API | IPAs, owner token, list of operations and installations | Device trust, Apple session, signing keys |
| Worker | Its own pairing, Tailscale node, Apple session and signing keys, under `/state` | The owner token, access to the library's storage |

**The API and worker share only a private `/jobs` volume.** The API writes work there and the worker writes results. The
worker needs no listening port.

**The desktop app enrolls the device through the API.** The owner starts a receiver on the server, which shows a one-time
code. In Settings they enter the server's HTTPS address, the owner token and the code. The app then relays the device's pairing
service over `POST /api/v1/enrollment`, an authenticated HTTP/1.1 upgrade to `sidelight-enrollment-v1`. The API passes those
bytes to the receiver through a socket in `/jobs` and stores nothing. The server creates and keeps its own pairing key, so no
key or trust record is copied from the computer.

**The worker reuses Sidelight's own code** for signing, the device connection and the Tailscale helper, through
[`sidelight-enroll`](../../apps/sidelight-enroll) and [`sidelight-cli`](../../apps/sidelight-cli). It uses no desktop
app, its settings or its saved sign-in.

**The signing key stays in the worker.** When the desktop app installs SideStore or AltStore, it gives them its signing certificate
and key so that they can sign apps too. The server never does, because an app from the library shouldn't be able to take the key
that signs all the others.

**The desktop app stays complete without a server.** Setting up a server is optional and nothing in the app waits for one.
Enrollment doesn't change the app's own pairings, Apple sign-ins or refresh list, or switch off any of its actions. The two
can run side by side.

**Each installed app has one automatic refresher.** The desktop and server don't share a list, so neither can see what the
other manages. The server won't take over an app unless it can prove that it installed it. The owner chooses which one looks
after each app.

**One enrolled device, one operation at a time.** This keeps two operations from changing the same app at once.

**Success means checked on the device.** Before changing anything, the worker confirms that it reached the enrolled
device. It reports success only after confirming the app and its new expiry date there.

**An unclear result is never retried automatically.** If the connection drops while the device is being changed, the
operation becomes `uncertain`. The owner checks the device first, because repeating a change blindly could make things
worse.

**The server can take back only what it can prove it installed.** Before each change, the worker
[saves a private record](../../apps/sidelight-enroll/src/unix/proof.rs) of what it is about to send. If the answer to a first
install is lost, or the API loses its list, the owner can choose Install again for the same IPA. The worker then compares the
record with the device: identity, team, version, install options, installed copy and signing profile. On an exact match that hasn't expired, it
reports the app as installed without writing anything. Otherwise it leaves the app alone.

**Refresh and Update need a record too.** The worker replaces an app only if its records say it put that version there. This
check is looser, so an expired app can still be renewed. A scheduled refresh also stops if the installed copy has changed, even
at the same version. A refresh the owner asks for counts as consent to replace it.

**The list of managed apps stays in the API's data folder,** even when the library is in a bucket. Authority over a device
must not follow a bucket to another installation that happens to use it.

**Automatic refreshes retry only when that is safe.** An unreachable device, worker or Apple service is retried within the hour,
or every 6 hours once the app has expired. An unchanged expiry date waits until renewal is due. Anything unclear or needing a
person pauses that app. A changed device or team pauses its apps until the earlier one returns.

**The worker stops rather than guesses.** It doesn't replace an app it wasn't managing, uninstall apps or revoke
certificates. Anything needing a person becomes `needs_attention`. Device changes are off until the owner sets
`SIDELIGHT_ALLOW_DEVICE_WRITES=1`.

**An installed version is pinned.** Refreshing can require signing the original IPA again, so the library keeps that IPA
while the server manages the installation. Choosing **Stop managing** releases it and leaves the app on the device.

## Alternatives considered

- **Leaving installation to the desktop app.** It already works, but needs a computer switched on, which is what this
  project sets out to remove.
- **Putting device work in the API container.** One fewer container, but the service that accepts uploads would then hold
  the device's trust and the Apple session.
- **Running the desktop app on the server without a screen.** It expects a window for its questions, and a hidden
  question would stall a refresh unnoticed.
- **Copying the desktop's pairing or Apple session.** Quicker to set up, but the server would share another computer's
  identity and couldn't be removed separately.
- **Enrollment over SSH.** It keeps the web and API services out of the exchange, but asks people to set up SSH and use a
  terminal on both computers. It stays as a [manual fallback](../server-enrollment.md) from a Mac.
- **PostgreSQL or a message queue for operations.** Not worth another service for one device and one operation at a time.
  [0003](0003-immutable-ipa-storage.md#revisit-when) says when that changes.

## Tradeoffs

- **The owner token now reaches the device.** Whoever has it can upload an app and install it. See
  [0002](0002-authenticate-every-route.md#tradeoffs).
- `/state` is the most sensitive data in the system. A copy may give access to the device, the Apple account session and
  the signing keys.
- **HTTPS has to work before enrollment.** The encryption ends at the server's gateway, so the gateway, web proxy and API must
  all be trusted while a device is enrolled. With SSH, only the two ends were.
- Any gateway in front must pass HTTP/1.1 upgrades on the enrollment path.
- **Nothing enforces the one-refresher rule on the desktop's side.** The [guide](../server-worker.md#using-the-desktop-app-as-well)
  explains it, but someone can still install over the server's copy from the desktop. The worker refuses to replace a different
  version. If a desktop with the same team put the same version there, scheduled refreshes stop, but a refresh or update the
  owner asks for replaces it.
- **A shared Apple ID shares its certificate limit.** The server's certificate has its own name, `Sidelight Server`
  ([`execute.rs`](../../apps/sidelight-enroll/src/unix/execute.rs)), so the desktop never picks it by itself at the limit.
  Someone can still choose it from the desktop's list of other tools' certificates.
- **Recovery needs both halves.** The API's data and the worker's state have to be backed up together. Without the worker's
  records, the server can't refresh, update or take back its own apps, and each has to be deleted before it can install it again.
- The device needs Wi-Fi and Tailscale switched on when work is due. The server can't renew an app it can't reach.
- Apple can end the sign-in or refuse to sign. Someone then has to act before the app expires.
- Tests use stand-ins. Nothing here shows that Apple, Tailscale and a real device accept the whole sequence.

## Revisit when

- **The physical trial has a result.** Record it here. If it fails, note the first step that failed: an unreachable device
  and a refused pairing need different fixes.
- Moving an app from the desktop to the server with its data becomes important.
- A second device is needed. The state layout, operations and one-at-a-time rule all assume one.
- Enrollment must work without a desktop, for example with the device plugged into the server.
- ~~The Tailscale connection should move to a sidecar or the Kubernetes operator.~~ Decided in
  [0013](0013-deployment-managed-tailscale.md). The pairing and the device's own ID confirm the device.
