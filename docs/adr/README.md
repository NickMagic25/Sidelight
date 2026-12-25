# Architecture decisions

Why the self-hosted Sidelight library is built the way it is, for whoever maintains it next. To run it, start with the
[setup guide](../server-store.md).

| Record | Status | In one line |
| --- | --- | --- |
| [0001: Separate web and API services](0001-separate-web-and-api.md) | Accepted | Two images and one versioned HTTP API, which an iOS app can use without the web service |
| [0002: Authentication on every route](0002-authenticate-every-route.md) | Accepted | One owner token, sent as Bearer by native clients and as Basic by browsers |
| [0003: Immutable IPAs in a folder or a bucket](0003-immutable-ipa-storage.md) | Accepted | Files never change, the owner picks the one to hand out, and there is no database |
| [0004: Device operations stay out of the store](0004-separate-device-operations.md) | Boundary accepted, device access proposed | The library works without reaching any device. How a server would reach one is still unproved |

**Accepted** means the code follows the decision. **Proposed** means it is a direction that still needs evidence.

When a decision changes, add a new numbered record and mark the old one as superseded, with a link. Small corrections
can go straight into the existing record.
