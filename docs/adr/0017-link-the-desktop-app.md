# 0017: Link the desktop app to a server

- Status: Accepted. Not yet proved with a real provider or device
- Date: 2026-12-26
- Adds to [0016](0016-sign-in-through-an-identity-provider.md), where the desktop app only had a token for setting up devices

## Context

The owner wants the desktop app to show and do what the web page does, and to hand over an app it installed, so that the server keeps it refreshed. The app
has to stay signed in for weeks. A credential that lasts that long sits in a file or keychain on a computer that can be lost or read by other software.

With 0016, a browser session lasts hours and a desktop token one hour. Neither fits, and the owner token must not be saved anywhere.

## Decision

**There are two credentials.** Both are random values sent as `Authorization: Bearer`, and the server keeps only their hashes.

| | Link token | Management token |
| --- | --- | --- |
| Lasts | 30 days, however it is used | An hour at most, and never longer than the browser session that approved it |
| Kept by the app | In the keychain | In memory only |
| For | Everyday work: see the library, devices and activity, install, update, refresh, stop managing, add to the library | Everything else the person's role allows, such as Apple Accounts, certificates, signing files, users, sources and device setup |

**A stolen link token must not reach what is sensitive.** One list in the [API](../../apps/sidelight-server/src/auth.rs) names the routes open to it, on top of the
role and device ownership, so a new route needs management until someone adds it. Three of those routes do both kinds of work. Their handlers ask whether the
*caller* may touch what is sensitive, never only whether the person is an admin. The answer is 403 `manage_required` if unlocking would help, and 403 `forbidden` if it
wouldn't.

**No linked computer can make or approve a credential,** however it was unlocked. Otherwise one stolen token could make itself permanent.

**A person approves each one in the browser.** The app listens on `127.0.0.1` and opens the server's page with a random state and the hash of a secret
([PKCE](https://datatracker.ietf.org/doc/html/rfc7636), as for [native apps](https://datatracker.ietf.org/doc/html/rfc8252)). The page says who is signed in, which computer asks, what it
may do and for how long. Only a press on **Approve** sends the app a one-time code. The code lasts two minutes, works once, dies with the session that made it, and is useless without the secret.

- What the app asks for is in the part of the address after `#`, which browsers don't send, so it reaches no log. The page keeps it in the tab for up to 10 minutes
  while the person signs in.
- The page sends its answer only to `127.0.0.1`. The address can choose the port and nothing else.
- For management, the page shows the name the *server* has for the computer, and only for the person's own.

**With only the owner token,** there is no session to approve anything. The app asks for the token, uses it once and doesn't save it. It asks again each time management is unlocked.

**A link ends** when it runs out, when someone removes it, with **Sign out everywhere**, when the person is removed, and when the way people get in changes: other OIDC access settings, a new owner
token, or turning OIDC on or off. It has the lower of the role it was approved with and the person's latest one. An ordinary sign-out keeps the link, but ends the management approved in
that session. Work that outlasts its request, such as an upload or a USB pairing, stops when its credential ends.

**Ten links for each person.** The eleventh is refused. Dropping the oldest would cut off a computer without saying so.

**Links are in `links.json`, codes and management tokens only in memory.** A restart therefore ends management, which is a click away, but not the links.

**The server checks a handover before it changes anything.** The desktop says which device, team and identifier the app has. The worker compares that with the pairing, the
team it would sign with, the identifier it would install and what is on the device now. Without all four, an install could go over somebody else's app or put a second, empty copy beside the first. A person
chose this app on this device, so it stands for `confirmReplace`, for that one run. The device's ID is never logged or returned.

**The desktop names each handover with a random ID,** saved before it asks. An answer can get lost, and the desktop may stop refreshing the app only if *this* handover worked. An install that
looks the same proves nothing, because anyone may have asked for it. The server returns the ID with the operation and the app, and answers the same ID with the operation it has. It gives access to nothing, so it isn't secret.

**One more file is public.** The sign-in page now loads `/handoff.js`, which checks what the app asked for. It is the same for everyone.

## Alternatives considered

- **One token for everything.** Simpler, but whoever copies it from a computer has the Apple sign-ins and signing keys for a month.
- **A short token that renews itself.** The renewal secret would have to be stored too, and would be worth as much as the link token.
- **The provider's device flow, or the app as a client of its own.** Every admin would have to set up a second client, and not every provider has the flow.
- **A code to copy from the page.** People can be talked into reading one out. It stays the fallback for [device setup](../users.md#add-your-own-device), where the token is worth little.
- **A custom address such as `sidelight://`.** Any app can claim it, and it needs registration on three systems.

## Tradeoffs

- **A stolen link token still does harm.** It can install any app from the library on its person's devices, stop managing apps, and see what they have. An admin's can also add apps to the library.
  Removing the link ends that at once.
- **Someone who loses access at the provider keeps their link for up to 30 days,** where 0016 had one session. An admin has to use **Sign out everywhere**, as the
  [leaving steps](../users.md#when-someone-leaves) say.
- **Software running as the same person on the computer can read what the app can.** While management is unlocked, that includes the management token.
- Approving is only as safe as the person's attention. The page warns them to approve only what they have just started.
- Another program on the computer could take the port after the app stops listening. It would get a code it can't use.
- `lastUsedAt` is only right to the day, so that reading a list doesn't write to storage each time.
- If storage fails while a link is being removed, it ends at once, but would come back if the server restarted
  before the end is stored. The server says so with a 503, and keeps trying to store it.

## Revisit when

- People want links that last longer, or that renew.
- Apps other than Sidelight's own need access.
