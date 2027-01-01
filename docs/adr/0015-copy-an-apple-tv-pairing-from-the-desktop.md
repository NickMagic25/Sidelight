# 0015: Copy an Apple TV pairing from the desktop app

- Status: Accepted. Not yet proved with a real Apple TV
- Date: 2026-12-25
- Changes [0011](0011-several-devices.md), which ruled out giving the server the pairing the desktop app already uses
- Changed by [0016](0016-copy-an-apple-sign-in-from-the-desktop.md), which lets Apple sign-ins be copied too

## Context

A server in a container usually can't find an Apple TV on the network. The fallback needed a terminal, a build of `sidelight-cli` and a private
file to move by hand. Many owners have already paired the same TV with the desktop app.

0011 ruled out reusing that pairing, because two computers would share one identity and removing it would cut off both. That is still true. The
owner decided that skipping the terminal is worth it, as long as it is a choice.

## Decision

**The desktop app can send one saved Apple TV pairing to a server.** The owner chooses the TV, enters the server's HTTPS address and owner token, chooses
an Apple TV entry there, and confirms all three. The TV doesn't have to be on or nearby.

**It is a copy, not a new pairing.** The TV sees the desktop app and the server as one, listed as **Sidelight**. The confirmation says so.

**It happens once, in one direction, when asked.** Nothing is kept in sync. Apple sign-ins, signing keys, apps and refresh lists aren't sent, and the
desktop app's own pairing doesn't change.

**The server's rules don't change.** It uses the same import as a pairing file, needs the owner token and `SIDELIGHT_ALLOW_WEB_SETUP=1`, and never
replaces a saved pairing. Device changes stay a separate permission.

**Secrets stay out of the way.** The pairing goes straight to the server over HTTPS, without a file for the owner to handle. The desktop app doesn't
save the owner token.

**A lost answer is never retried by itself.** The pairing may have been saved, so the owner checks the server first.

**The other ways stay.** Pairing on the web page and the pairing file both give the server a pairing of its own, which can be removed separately.

## Alternatives considered

- **Making a new pairing from the desktop app.** The server would have its own identity, but the owner has to be at the TV and type a code again. It
  is the better choice if sharing turns out to cause trouble.
- **Copying pairings automatically.** Less to do, but access to a TV would spread without anyone deciding it.
- **Copying iPhone and iPad pairings too.** Not needed. USB setup already gives the server its own pairing without a terminal.

## Tradeoffs

- **Access can't be taken from only one of them on the TV.** Removing **Sidelight** there cuts off both.
- Forgetting the TV in the desktop app doesn't stop the server, and removing it from the server doesn't stop the desktop app.
- The pairing's private key now exists in two places, and in the server's backups. A copy taken from either gives access to the TV.
- It isn't known how a TV behaves when both connect with the same pairing at once.

## Revisit when

- A real Apple TV has been tried with both connected.
- People need to remove one without the other.
