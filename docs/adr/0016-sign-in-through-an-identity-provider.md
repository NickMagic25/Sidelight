# 0016: Sign in through an identity provider

- Status: Accepted. Tried with Keycloak only
- Date: 2026-12-26
- Added to by [0017](0017-link-the-desktop-app.md), which gives the desktop app more than device setup
- Changes [0002](0002-authenticate-every-route.md), where one owner token was the only way in, and
  [0011](0011-several-devices.md), where the server had one owner

## Context

0002 said to look again when a second person needs access. One token for everyone means that each person can see, change and remove everyone else's
devices, and reaches the Apple sign-in and signing keys too. Taking one person's access away means a new token for all.

The owner wants people to manage their own devices, with groups from an identity provider deciding who is an admin, and doesn't want to hand out a
password printed by a command in a container.

## Decision

**There are two modes.** Without OIDC settings, nothing changes and 0002 applies as written. With `SIDELIGHT_OIDC_ISSUER` set, people sign in at the
provider. Incomplete or invalid settings stop the server. It never falls back to the token by itself.

**The provider owns people, passwords and groups.** Sidelight uses the authorization code flow with PKCE, `state` and `nonce`, and a maintained library
checks the ID token. A person is identified by the issuer and its ID for them, never by email address. Some providers, such as Zitadel, name other clients in the
token as well. It is accepted only if its `azp` claim says that it was issued to Sidelight.

**There are two roles.** Everyone can pair, use and remove their own devices, and install the library's apps on them. Admins also manage what is shared: the
library, sources, Apple Accounts, signing files and who may use the server.

**Admins see only their own devices.** The role adds features, never other people's devices. The owner of this project asked for that. The **Users** list shows
a bare number of devices for each person, so that an admin knows how much removing someone deletes.

**A user can do only what is listed.** One list in the [API](../../apps/sidelight-server/src/auth.rs) names the routes open to users, so a new route is
closed to them until someone adds it. The handlers then check who owns the device, for admins as well. Someone else's device gives the same answer as one
that doesn't exist.

**A device has at most one owner.** The person who adds it owns it. Devices from before, or added with the owner token, have none. Every admin sees those until
one of them claims it or gives it to someone. An admin can give away only a device they can see, and can't take it back.

**Giving a device to someone else ends its automatic updates from sources.** Turning them on lets a publisher's new releases onto the device. That was the admin's
choice, not the new owner's, and a user couldn't undo it. Refreshes continue, because they only keep the same apps working.

**Removing a person removes their devices,** without showing them. Otherwise nobody could ever reach those devices again, and they would refresh for ever.

**Ownership is one field on each device in `devices.json`.** There is no database. Only one server process ever writes, and it holds exclusive locks on
its storage, so the owner is checked and changed under the same lock as the device itself.

**A session is a random value in a cookie that scripts can't read.** The server keeps only its hash. It lasts 12 hours by default and isn't extended by
use. The role is fixed when it starts. Every write also needs the same-origin checks from 0002.

**The page says whom it was loaded for.** All tabs share the cookie, so when someone else signs in from one tab, a page still open in another would act as them.
It could show one person the other's desktop token, or add a device to the wrong account. The page therefore sends the ID it got from `/me` as `X-Sidelight-User` with
every request. If the cookie belongs to someone else, or a write has no such header, the server answers 409 `person_changed`, and the page clears itself and
starts again. One check covers every route. The header grants nothing: the cookie alone decides who someone is. `/me` always answers, so that the page can find out.

**The desktop app gets a token of its own.** Pairing over USB needs one, and a user must not have the owner token. A desktop token lasts at most an hour,
ends with the session that made it, and works only for device setup. The desktop app didn't have to change.

**The owner token stays,** as a Bearer token with admin rights, for scripts and recovery. It is nobody in particular, so it sees only devices without an
owner. HTTP Basic is refused. Turning OIDC off makes the server ignore owners, which is the way back to every device.

**More paths are public.** Signing in has to work before anyone is signed in.

| Path | What a caller can learn |
| --- | --- |
| `/signin`, `/signin.js`, `/handoff.js`, `/app.css`, `/icon.png` | A static page that is the same for everyone. The web service serves it in both modes |
| `/api/v1/auth/login` | Which provider the server uses. 404 without OIDC |
| `/api/v1/auth/callback` | Nothing without a sign-in that the same browser started |
| `/api/v1/auth/link`, `/api/v1/auth/link/token` | Whether the server uses OIDC. Nothing more without a code and its secret. See [0017](0017-link-the-desktop-app.md) |

## Alternatives considered

- **Accounts and passwords in Sidelight.** It would need password storage, resets and second factors, which a provider already does better.
- **A gateway that signs people in and sends a header.** Less code here, but anyone who can reach the server past the gateway could claim to be anybody.
- **Asking the provider about the person during the session.** Access would end sooner, but the server would have to keep the provider's tokens, and an
  outage would sign people out. A short session and **Sign out everywhere** cover it.
- **Admins who see every device.** The first design. It makes support and offboarding easier, but people's devices are their own business.
- **PostgreSQL, run by CloudNativePG on Kubernetes.** It would add a second service to run, secure, upgrade and back up for one short list. It would not
  allow a second server, because the locks, pairings and signing jobs are tied to one process and its files.
- **Keeping sessions only in memory.** Every restart would sign everyone out, and setup needs restarts.
- **A library and Apple Account for each user.** A much larger change that nobody has asked for.

## Tradeoffs

- **Removing someone at the provider can take up to one session to count here.** An admin can end it at once on the server. An upload or
  change that isn't saved by then is refused, but a job that has already started finishes. An idle open page notices at its next check, so it can keep showing
  what it had for up to about a minute.
- **An admin who becomes a user keeps the automatic updates they had turned on,** and can end them only by no longer managing the app.
- **Sources are checked for everyone at once,** so one admin's **Check now** can bring forward updates that other admins have already chosen.
- **Anyone who can reach the server can try to use up its sign-in slots.** It finishes 8 at a time, so that a flood isn't
  passed on to the provider. A server on the public internet needs a rate limit in front of it.
- **A device keeps refreshing after its owner loses access,** until an admin removes that person. Stopping by itself would make apps
  expire because of a mistake at the provider.
- **This hides devices from admins, not from whoever runs the server.** That person can read the storage and backups, or turn OIDC off.
- Admins still affect devices they can't see, by signing out an Apple Account, revoking a certificate or stopping a source. The page warns them, but can't say
  which apps are concerned.
- An admin can't help with someone else's device, or move it to another person.
- **A new issuer strands every device** until someone with access to the storage [removes the owners](../users.md#change-the-provider).
- Whoever controls the provider can become an admin.
- The server now makes requests to the provider, and stores the names and email addresses of people who sign in.
- Users share one Apple Account's limits and one queue. A busy server tells them that someone's work is running, but not whose.
- The page can hide what a user can't do, but only the API enforces it.
- There is still no record of who did what.

## Revisit when

- More than one server process has to write, for example for high availability, or owners need to be searched, shared or audited. A database would then earn
  its place. More devices or people alone don't need one.
- Several people need the same device.
- People need their own library or Apple Account.
- Access must end within minutes, without an admin.
- Someone needs to know who made a change.
