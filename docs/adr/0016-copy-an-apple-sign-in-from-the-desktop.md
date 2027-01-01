# 0016: Copy an Apple sign-in from the desktop app

- Status: Accepted. Not yet proved with a real Apple account
- Date: 2026-12-31
- Changes [0006](0006-apple-sign-in-through-the-web.md) and [0015](0015-copy-an-apple-tv-pairing-from-the-desktop.md), which
  kept the desktop app's Apple sign-ins away from the server

## Context

The server needs an Apple sign-in of its own. When Apple turns new sign-ins away, as it did in
[#122](https://github.com/second-light/Sidelight/issues/122), a new server can't sign anything, even though the owner's desktop
app is still signed in and working.

0005 and 0006 ruled out sending the desktop's session, because two computers would share it and neither could be signed out alone. That
is still true. The owner decided that a working server is worth it, as long as it is a choice.

## Decision

**The desktop app can send one saved Apple sign-in to a server.** The owner chooses the Apple ID, enters the server's HTTPS address and
owner token, and confirms. Nothing is kept in sync, and nothing changes on the desktop.

**The machine identity goes with it.** Apple ends a sign-in that is used with another computer's Anisette data. The copy holds the
account's session and the identity it was made with. It doesn't hold the password, which the desktop app never keeps.

**The server tries it before keeping it.** It asks Apple for the account's teams, using a private folder that is deleted afterwards, also
when the request is cut short. If Apple refuses, the server's accounts don't change.

**A working sign-in is never replaced.** The server refuses an account it is already signed in with, unless Apple has ended that
sign-in. It looks again just before saving, but nothing locks out `sidelight-cli account login` in a terminal, so the two shouldn't be used at once. It also refuses a copy whose identity would take the place of one that another of its accounts uses.

**Only built-in Anisette servers are accepted.** Otherwise a copy could make the server contact any address.

**Signing keys aren't sent.** The server recognizes only certificates it made, and makes its own once the owner allows it.

**The request is part of `POST /api/v1/accounts`.** It needs the owner token, like signing in on the page. `GET /api/v1/capabilities` says
whether a server takes copies, so the desktop app never sends one to an older server.

**A lost answer is never retried by itself.** The owner checks the server's list of accounts first.

## Alternatives considered

- **Waiting for a sign-in to work again.** The better choice when it can wait, because the server then has a sign-in of its own.
- **Copying the files by hand.** It works, but it is easy to take one file without the other, or to sign out another account.
- **Sending the signing certificate too.** One certificate fewer, but the private key would exist in two places, and neither computer
  could replace it without stopping the other's refreshes.

## Tradeoffs

- **If Apple ends the sign-in, both stop,** and each has to be signed in again.
- Apple sees the two as one computer. It isn't known how it treats both being active at once.
- Removing the account from one doesn't sign out the other.
- The session now exists in two places, and in the server's backups. A copy taken from either gives the use of the Apple ID's developer
  services.

## Revisit when

- A real account has been used from both for some weeks.
- Apple ends shared sign-ins sooner than others.
