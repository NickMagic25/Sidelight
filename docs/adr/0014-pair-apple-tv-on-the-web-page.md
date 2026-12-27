# 0014: Pair an Apple TV from the web page

- Status: Accepted. Not yet proved with a real Apple TV
- Date: 2026-12-25
- Changes [0011](0011-several-devices.md), where an Apple TV could be paired only with a command and a file
- Extended by [0015](0015-copy-an-apple-tv-pairing-from-the-desktop.md), another way for a server that can't find the TV

## Context

0011 said the server can't pair an Apple TV itself, because the TV announces its pairing screen only on its own network. **That was too
broad.** It is true of a server that can't hear that network, such as one in another house or in an ordinary container. A server
that can hear it is able to do everything the command does.

## Decision

**The web page can pair a TV that the server can find.** The owner opens the TV's pairing screen, chooses the TV by name and types the
code it shows. No other computer or command is needed.

**A person always chooses the TV,** even when only one is found. The page gets names and numbers from the server, never an address, and
can't send one.

**It follows the same rules as the rest of [web setup](0009-setup-through-the-web.md).** It needs the owner token and
`SIDELIGHT_ALLOW_WEB_SETUP=1`. The server makes a pairing of its own, checks that it reached an Apple TV and never replaces a saved pairing.
The code is used once and not stored.

**The server pairs only with a TV beside it.** The TV must have a private address on a network that the server itself is directly
connected to. Public and Tailscale addresses, the server's own and those on other networks are refused, so a false announcement can't send the server
elsewhere. For that reason an mDNS reflector alone doesn't help.

**One attempt takes at most 3 minutes.** It holds the server's one place for device work, then lets go by itself. Any error means
starting again with a new code. If an answer is lost, the saved pairing shows what happened.

**The command and pairing file stay** for a server that can't find the TV. Tailscale doesn't carry these announcements, and Docker's and
Kubernetes' usual networks don't pass them on.

## Alternatives considered

- **Typing the TV's address on the page.** It would work without announcements, but anyone with the owner token could make the server
  connect to any address on the network.
- **Requiring the host's network.** Discovery would work more often, but the API and proxy would be exposed there.
- **Only the command.** It works everywhere, but needs a Mac or Linux computer and a build of this repository.

## Tradeoffs

- **Many servers in containers won't find a TV unless they are attached to its network.** The page then offers the pairing file.
- While web setup is on, someone with the owner token can see the names of TVs that are showing their pairing screen nearby.
- Other device work waits while someone reads a code off the TV.

## Revisit when

- Most people need the file anyway. A small helper for the TV's network might then be better.
