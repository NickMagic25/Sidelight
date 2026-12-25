# What the server can do, compared with the desktop app

The desktop app and the [server](server-worker.md) install apps with the same signing code, but they don't offer the same
features yet. The desktop app does more. The server's advantage is that it works with every computer switched off.

You can use either one, or both. The desktop app never needs a server.

> The server hasn't been proved on a real device yet. Below, **Yes** means the feature is built and tested with stand-ins.

## Everyday use

| Feature | Desktop app | Server and web page |
| --- | --- | --- |
| Install an app from a file | Yes: `.ipa` and `.tipa` | Yes: `.ipa` and `.tipa`, imported into the library first |
| Update or go back to another version | Yes, by installing its file | Yes, from the versions kept in the library |
| Refresh before an app runs out | Yes, 3 days before, while the computer is on | Yes, 2 days before, with computers off |
| Install from a GitHub page or an app source | [Yes](app-updates.md) | [Yes](server-worker.md#get-apps-from-a-link). Import it, then choose **Install** |
| Update apps by itself when a new version comes out | [Yes](app-updates.md) | [Yes](server-worker.md#get-apps-from-a-link), if you turn it on for that app. It needs a checksum and a plain version number |
| Use test versions from GitHub | Yes | Yes. Turn on **Include GitHub pre-releases** before previewing a repository |
| Wait until you've stopped using an app before updating it automatically | Yes, for up to a day | Yes, for as long as it takes |
| Warn you before an app runs out | Yes, with a notification | Yes, within 48 hours. Optional browser notifications need an open, awake tab |
| Leave out widgets, keyboards and other add-ons | [Yes, each one](add-ons.md) | [Yes, each one](server-worker.md#choose-which-add-ons-to-keep) when the library lists them, or remove all |
| Register only the main app with Apple | Yes | Yes. Add-ons share its profile and may stop working |
| See every sideloaded app and profile on the device | [Yes](apps-and-profiles.md) | Yes, to look at only |
| Remove old profiles from the device | [Yes](apps-and-profiles.md) | No |
| Keep several versions and share one download link | No | [Yes](server-store.md) |

**With a free Apple ID, add-ons matter.** Each typically uses one of the 10 App IDs you get a week.
In **Install options**, leave the ones you need checked before the first install.

## Devices

| Feature | Desktop app | Server and web page |
| --- | --- | --- |
| iPhone and iPad | Yes | Yes, with iOS or iPadOS 17.4 or later |
| Several devices | Yes | No. One device for each server |
| Apple TV | [Yes](apple-tv.md) | No |
| This Mac | Yes, on a Mac with Apple silicon | No |
| Install over a cable | Yes | No. The cable is only for the one-time setup |
| Install away from home | Refreshes and updates, [with Tailscale](refresh-from-anywhere.md) | Everything, with Tailscale. The device must be on Wi-Fi |

## Apple ID and signing

| Feature | Desktop app | Server and web page |
| --- | --- | --- |
| Sign in with an Apple ID, including codes by text | [Yes](sign-in.md) | [Yes](server-worker.md#4-sign-in-to-apple), on the page or in a terminal |
| Use several accounts, and choose a team | Yes | Yes. The choice applies to new installs |
| See your Apple team's certificates and App IDs | In a terminal, with `sidelight-cli` | Yes, to look at only |
| Your own certificate | [Yes](own-certificate.md) | No |
| Make room when Apple's certificate limit is reached | Yes. It may ask which one to revoke | No. It stops, and never revokes one |
| Install over a copy signed with another Apple ID | Yes, after a warning | No. It leaves that copy alone |
| Change an app's name | Yes | Yes, before its first install |
| Turn on file sharing, Game Mode, ProMotion or iPad full screen | Yes | Yes, before its first install |
| Change an app's identifier or version number | Yes | No |
| Add tweaks or change entitlements | Yes | No |
| Save a signed app as a file | Yes | No |
| Give SideStore or AltStore the signing key, so they can sign apps with it | Yes | No, never |

The server is stricter on purpose in three of these. It runs with nobody watching, so it never revokes a certificate or replaces
an app it doesn't recognize. It also keeps its signing key to itself. **Set up SideStore and AltStore from the desktop app instead.**

## Extras only the desktop app has

- [Setting up SideStore](sidestore.md) and sending pairing files to apps that need one
- [Installing from your phone](install-from-your-phone.md) through the computer. With a server, open its page on the phone instead

## What still needs a terminal on the server

Installing, updating and refreshing are done from the web page. These steps aren't:

- starting the server
- allowing device changes, a new signing certificate, or [setup on the web page](server-worker.md#steps-2-to-4-on-the-web-page)
- backups and upgrades

Pairing, connecting to Tailscale and checking the connection can be done on the web page if you allow it, or in a terminal.

[ADR 0005](adr/0005-headless-device-worker.md) explains how the server is built.
