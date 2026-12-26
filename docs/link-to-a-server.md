# Link Sidelight to your server

Link the desktop app to your own [Sidelight server](server-worker.md), and it shows the server's library, devices and apps. You can install,
update and refresh from there, as you would on the server's web page. This is optional. The desktop app works by itself without a server.

> This needs the desktop app and the server [built from this branch](../BUILDING.md). It hasn't been tried with a real device or
> identity provider yet. [What has been tested](server-and-desktop.md#what-has-been-tested).

## Link this computer

1. Open **Settings → Self-hosted library → Open Server**.
2. Type the server's HTTPS address and choose **Continue**.
3. Say yes. How depends on the server:
   - **If people sign in through an identity provider,** your browser opens. Sign in if it asks, check the computer's name and choose **Approve**.
   - **If the server has only an owner token,** type it in Sidelight and choose **Link**. Sidelight sends it once and doesn't save it.

The link lasts 30 days. After that, or when it's ended on the server, Sidelight asks you to link again. Only one server can be linked at a time.

Once linked, a link button beside the cogwheel on the main page opens the server too.

## What you can do

| Tab | What it's for |
| --- | --- |
| **Installed** | The apps the server looks after on each device: how long they work, their next refresh and any problem. The **…** menu refreshes or updates an app, turns automatic refresh on or off, or stops managing it |
| **Library** | The server's apps. **Install** asks for the version and device. Admins can also import an `.ipa` or `.tipa` file |
| **Activity** | What the server did lately, and why something didn't finish. If it stopped because another copy of an app is there, you can replace that copy here |
| **Server** | Who is signed in, the server's devices, **Management** and **Unlink** |

- You see what the web page would show you. Someone who isn't an admin sees only their own devices.
- **Let only one place refresh each app.** If the server does, keep Auto Refresh off for that app on your computers.
- If an answer from the server is lost, Sidelight looks for the request in the server's list. It never sends it again by itself.
- Signing options, accounts, users, signing files, sources and device setup are still on the web page. A transferred app
  keeps the options it has.

## Transfer an app to the server

If Sidelight on this computer installed an app, the server can take it over. **The app stays on the device with its data,** and
from then on the server refreshes it instead of this computer.

1. The server needs the device, and must be signed in to **the same Apple Account and team** that signed the app here.
2. Open **Settings → Apps and Profiles**, and choose **Transfer to Server…** in the app's **…** menu. It's in the menu bar or tray too, under the app. You
   see it only for apps this computer refreshes or updates, and only while Sidelight is linked.
3. Check that the right server device is chosen. Two devices can have the same name.
4. Choose **Transfer**. The server installs the same version over the copy on the device.

**The server needs the original app file.** The copy Sidelight keeps is already signed, so it can't be used. Sidelight looks in this order:

1. the server's library
2. the GitHub page or source the app came from, if it still gives that version with a checksum
3. a file you choose. It has to be the same app and version, and the very same file if Sidelight knows its checksum

Only an admin can add a file to the library. Anyone else sees a message to ask one.

**Signing options go along:** name, version, identifier, add-ons and the rest. An icon, tweaks or entitlements are files, so an admin has to
[unlock management](#management) first. If an option can't be carried over, Sidelight says which one and doesn't start. These can't be
transferred:

- apps signed with your own certificate, or not signed with an Apple Account
- SideStore, AltStore and LiveContainer with SideStore, which contain this computer's signing key
- LiveContainer with **Only Register Main Bundle** turned off, because the server always turns it on
- apps on this Mac
- apps with an icon that isn't a `.png`, entitlements in an `.xml` file, or tweaks that are folders (`.framework` or `.bundle`)

If App Updates doesn't follow the app, Sidelight has no record of its options and reads them from the signed copy it keeps. It can't tell there whether you
used your own entitlements file, and says so before you start.

### While it runs

- Sidelight doesn't refresh, update or install that app on that device, for as long as the server says it's working on it. Other apps carry on.
- **An app that's about to stop working isn't left waiting.** If it has less than 3 hours left and the server has had more than an hour, Sidelight refreshes
  it here. The server can still install over it.
- You can cancel until the server is asked to take over. After that you can close the box, or Sidelight. It finds out how it went the next time it
  starts.
- **Auto Refresh and App Updates stop for that app on that device only once the server says it's done** and lists the app with automatic refresh on.
  If the transfer fails, nothing changes here.
- If the server can't be reached for 2 hours, Sidelight looks after the app here again and keeps asking. After 7 days it tries a few more times, then tells
  you that it doesn't know.
- If the server has the app but this computer can't save that, Sidelight tells you, leaves the app alone and keeps trying.
- If the link ends or you unlink before the answer comes, the app may or may not have been transferred. Sidelight says so. **Link to the same server again** and
  it finds out. Without a link it can't, and both may refresh the app: look at the server's web page.
- If you installed the app here again before the answer came, nothing is turned off here. Sidelight tells you that both have it, so choose which one looks after it.
- If the answer to the request is lost, Sidelight looks for it in the server's list and never sends it twice. If it can't find it, it says so. Look at
  the device before you try again.

### If the server refuses

| What it says | What to do |
| --- | --- |
| The copy is signed by **another Apple team** | On the server, sign in with the Apple Account that signed the app here and choose the same team |
| It isn't **the device** this app is on | Choose the right device, or add it to the server |
| It would get **another identifier** | Update the app here, then try again |
| The app **isn't on the device** any more | Install it again first |
| The server **already looks after this app** there | Choose **Stop Auto Refresh** and **Stop Updating** here |

In each case nothing on the device was changed.

## Management

The link alone can't use signing files or the server's signing key. When an action needs one, choose **Unlock** under **Server → Management** and
approve it in the browser, or type the owner token again. It stays unlocked for an hour at most. **Lock** or closing Sidelight ends it on this
computer sooner.

## Unlink

Choose **Server → Unlink**. This ends the link on the server and removes it from this computer. Apps on your devices stay, and the server goes on
refreshing them. If an app is being transferred, Sidelight warns you first: without the link it [can't find out how that went](#while-it-runs).

**If the server can't be reached,** Sidelight still forgets the link and tells you it's left on the server. Remove this computer under **Linked
computers** on the web page.

## What Sidelight saves

- **On a Mac,** the link's token is in your keychain. **On Windows and Linux,** it's in a file in Sidelight's data folder, kept as privately as your
  Apple sign-ins.
- The server's address, this computer's name on the server and the link's end date are in `server-link.json` in the data folder.
- The management token stays in memory only. The owner token is never saved.
- A transfer that isn't finished is noted in `server-transfers.json` in the data folder: the app, the device, the server's address and how far it got. The
  note goes once that's saved here, or once you've been told that it isn't known.
- Sidelight contacts the server when you link, while the Server page is open, and for a transfer: when you choose it and until it ends, also after a
  restart. An import you started continues if you leave the page.

## If it doesn't work

| What you see | What to do |
| --- | --- |
| **Couldn't use this server** | Open the server's web page on this computer. For a Tailscale address, connect to Tailscale first |
| **This server is too old** | Update the server |
| Nothing happens after you approve | Return to Sidelight. The browser has to be on the same computer |
| **This computer didn't give Sidelight the saved link** | Allow access to the keychain, then choose **Try Again**. Or choose **Unlink** and link again |
