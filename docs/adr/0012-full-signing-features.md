# 0012: Offer the desktop's signing features on the server

- Status: Accepted. Not yet proved with a real Apple account or device
- Date: 2026-12-24
- Changes [0005](0005-headless-device-worker.md) and [0006](0006-apple-sign-in-through-the-web.md), which ruled out revoking
  certificates, replacing unknown apps and sharing the signing key

## Context

The server left out some desktop features on purpose, because it runs with nobody watching. People who don't have a computer
switched on need those features from the server too. The owner decided that the server should offer them.

The risk was never the feature itself. It was the server using it without anyone asking.

## Decision

**The server offers the desktop's signing features:** another identifier, version or icon, tweaks, entitlements, support for older iOS
versions, Liquid Glass, ElleKit, your own certificate, signing without an Apple certificate (ad hoc) or leaving the app as it came,
saving a signed app as a file, and giving the signing key to SideStore or AltStore.

**The desktop's rules apply here too.** Custom entitlements need **Register only the main app**. An ad hoc app can only be saved as a file. Apps
that use your own certificate, or are left as they came, aren't refreshed.

**Three actions need a person to confirm them.** Scheduled work never does any of them. Every install, saved
file, update or refresh that puts the signing key into an app needs its own confirmation. A refresh that only renews the profile doesn't.

| Action | What can go wrong |
| --- | --- |
| Replace an app the server doesn't recognize | The other copy is gone, and possibly its data |
| Give an app the signing key | That app can sign other apps as you. It can't be taken back without revoking the certificate |
| Revoke a certificate | Every app signed with it stops opening, on every device, including those from the desktop |

**Certificates, tweaks, entitlements and icons are uploaded once and chosen by name.** One that an operation still refers to can't be
deleted.

**A saved app can be downloaded for 15 minutes,** with the owner token. After that, the server refuses it and deletes the file.

## Alternatives considered

- **Keeping the limits.** Safest, but a server that sends people back to a computer misses its purpose.
- **One setting that allows all of it.** Fewer questions, but a permission given once for one app would apply to every later one.

## Tradeoffs

- **A stolen owner token can now do lasting damage,** such as revoking certificates or taking a signed app that contains the key. The
  confirmations prevent mistakes. They don't stop someone who has the token.
- The server stores another private key for each certificate uploaded, and its backups hold them too. As in the desktop app, the
  password is only used to open the file. The upload and password are on disk briefly while they are checked, then deleted.
- **The server can't say which apps a revoked certificate will stop.** It can only warn that every device and the desktop app may be
  affected.
- **A tweak is code that runs inside the app.** The server can't tell whether it is safe.
- A saved app contains its signing profile, which can list device identifiers. One that was given the key contains that as well.
- An app signed with your own certificate can't be renewed. It works until the certificate or profile ends.

## Revisit when

- Apps signed with the key need updates often enough that confirming each one becomes a burden.
- The server can tell which apps a certificate signed. It could then name them before revoking it.
