# Architecture decisions

Why the self-hosted Sidelight server is built the way it is, for whoever maintains it next. Its goal is to install, update
and refresh apps with every desktop computer switched off. To run it, start with [the library](../server-store.md), then
[add your devices](../server-worker.md).

| Record | Status | In one line |
| --- | --- | --- |
| [0001: Separate web and API services](0001-separate-web-and-api.md) | Accepted, partly superseded by 0010 | A web image beside one versioned HTTP API, which an iOS app can use without the web service |
| [0002: Private application routes and public health and schema reads](0002-authenticate-every-route.md) | Accepted, partly superseded by 0016 when OIDC is on | One owner token, sent as Bearer by native clients and as Basic by browsers |
| [0003: Immutable IPAs in a folder or a bucket](0003-immutable-ipa-storage.md) | Accepted | Files never change, the owner picks the one to hand out, and there is no database |
| [0004: Device operations stay out of the store](0004-separate-device-operations.md) | Superseded by 0005 | The web and API services never contact a device |
| [0005: A headless worker does the device work](0005-headless-device-worker.md) | Accepted, partly superseded by 0010, not yet proved on a device | How the server proves its work, retries and stays out of the desktop app's way. The separate container is gone |
| [0006: Apple sign-in through the web page](0006-apple-sign-in-through-the-web.md) | Accepted, not yet proved with a real account | The server uses the password once and doesn't keep it. The terminal sign-in stays |
| [0007: Deploy the web, API and worker together](0007-one-deployment.md) | Superseded by 0010 | Three images, one Compose project or one Pod |
| [0008: Import and follow apps from public links](0008-apps-from-links.md) | Accepted, not yet proved on a device | Following fills the library. Updating the device is a separate choice for each app |
| [0009: Finish the server's setup on the web page](0009-setup-through-the-web.md) | Accepted, not yet proved on a device | Optional, off by default. Device changes and new certificates stay deployment settings |
| [0010: One Rust server image beside the web image](0010-one-rust-server.md) | Accepted, not yet proved on a cluster or device | Two images instead of three. Simpler to run, with a thinner wall around the secrets |
| [0011: Several devices on one server, including Apple TV](0011-several-devices.md) | Accepted, changed by 0016 when OIDC is on, not yet proved on a device | One library and sign-in, with separate pairings, apps and schedules |
| [0012: Offer the desktop's signing features on the server](0012-full-signing-features.md) | Accepted, not yet proved on a device | The risky ones need a person to confirm each time |
| [0013: Let the deployment own the Tailscale connection](0013-deployment-managed-tailscale.md) | Accepted, not yet proved on a network, cluster or device | One tagged connection for the page and the devices. The pairing proves the device, and access rules limit who connects |
| [0014: Pair an Apple TV from the web page](0014-pair-apple-tv-on-the-web-page.md) | Accepted, not yet proved with an Apple TV | No command needed when the server can find the TV. The pairing file stays as the fallback |
| [0015: Copy an Apple TV pairing from the desktop app](0015-copy-an-apple-tv-pairing-from-the-desktop.md) | Accepted, not yet proved with an Apple TV | No terminal needed, but the desktop app and the server share one pairing |
| [0016: Sign in through an identity provider](0016-sign-in-through-an-identity-provider.md) | Accepted, tried with Keycloak only | Optional. Groups make people admins or users, and everyone sees only their own devices |
| [0017: Link the desktop app to a server](0017-link-the-desktop-app.md) | Accepted, not yet proved with a real provider or device | A 30-day link for everyday work, and a separate approval, for an hour at most, for what is sensitive |

**Accepted** means the code follows the decision. **Proposed** means it is a direction that still needs evidence.

When a decision changes, add a new numbered record and mark the old one as superseded, with a link. Small corrections
can go straight into the existing record.
