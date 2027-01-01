# 0006: Apple sign-in through the web page

- Status: Accepted. Not yet proved with a real Apple account
- Date: 2026-12-24
- Changes [0005](0005-headless-device-worker.md): signing in no longer needs a terminal
- Changed by [0010](0010-one-rust-server.md), which puts the API and worker in one container, and
  [0012](0012-full-signing-features.md), which allows revoking a certificate. [0016](0016-copy-an-apple-sign-in-from-the-desktop.md)
  lets the owner copy a sign-in from the desktop app

## Context

The worker needs an Apple sign-in to sign apps. At first that meant running a command inside its container. Someone managing
their apps from a browser had to open a terminal on the server for the first sign-in, and again each time Apple ended it.

## Decision

**The owner can sign in to Apple on the web page.** The page sends the email, password and code to `POST /api/v1/accounts`.
The API passes them to the worker, which signs in with the same code as the desktop app.

**The web and API services carry the password but never keep it.** They don't store it, log it or write it to the `/jobs`
volume. The worker uses it to sign in and then forgets it. Only the worker keeps the Apple session, under `/state`.

**The boundary from 0005 has changed.** The API still stores no Apple credentials, but it now handles them for a moment. During a
sign-in, the browser, HTTPS gateway, web proxy, API and worker must all be trusted.

**Replies contain only fixed codes.** The page turns them into words. Apple's own text and internal errors aren't passed on.

**The command-line sign-in stays.** `sidelight-cli account login` in the worker does the same job, and the password then
doesn't pass through the web or API services.

**Each app stays with the team that signed it.** The team is part of the app's identifier on the device, so another team can't
renew it. The selected account and team apply to new installs. Updates and refreshes use the app's own team, whichever account
is selected. Switching accounts therefore never pauses an app.

**The team can be fixed in the settings.** `SIDELIGHT_TEAM_ID` is optional and overrides the page for every app. Changing it counts
as a new device, as in 0005.

**Looking is allowed, removing isn't.** The page can list teams, certificates, App IDs, and the device's apps and profiles. It
can't revoke a certificate or remove an app or profile, because that can stop apps opening or delete their data.

**The desktop app is separate.** The server never changes its Apple sign-ins, and gets a copy of one only when the owner sends it
([0016](0016-copy-an-apple-sign-in-from-the-desktop.md)).

## Alternatives considered

- **Terminal only.** The password touches fewer parts, but every ended sign-in needs a terminal on the server.
- **Sending the desktop's session to the server.** No second sign-in, but two computers would share one session, and neither
  could be signed out alone.
- **Encrypting the password in the page for the worker alone.** The page itself comes from the web service, so a compromised one
  could still read the password. It would add custom cryptography without removing that trust.
- **Signing in on Apple's own page.** Apple offers no such sign-in for the developer services this needs.

## Tradeoffs

- Someone who controls the gateway, web or API service can capture the Apple password when it is typed.
- **The owner token now reaches the Apple sign-in too.** Whoever has it can see the saved email addresses, and sign accounts in
  or out.
- Signing out stops refreshes for the apps signed with that account.
- HTTPS is needed on any address other than `localhost`. The page and the API both refuse a browser's sign-in over plain HTTP.
  An app that isn't a browser has to check the server's certificate itself.

## Revisit when

- People ask to remove profiles or revoke certificates from the page, as the desktop app can.
- Several people share a server. One token for everything would then be too much.
- Apple offers a sign-in that doesn't give the password to other software.
