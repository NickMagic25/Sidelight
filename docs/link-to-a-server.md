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
- Signing options, accounts, users, signing files, sources and device setup are still on the web page.

## Management

The link alone can't use signing files or the server's signing key. When an action needs one, choose **Unlock** under **Server → Management** and
approve it in the browser, or type the owner token again. It stays unlocked for an hour at most. **Lock** or closing Sidelight ends it on this
computer sooner.

## Unlink

Choose **Server → Unlink**. This ends the link on the server and removes it from this computer. Apps on your devices stay, and the server goes on
refreshing them.

**If the server can't be reached,** Sidelight still forgets the link and tells you it's left on the server. Remove this computer under **Linked
computers** on the web page.

## What Sidelight saves

- **On a Mac,** the link's token is in your keychain. **On Windows and Linux,** it's in a file in Sidelight's data folder, kept as privately as your
  Apple sign-ins.
- The server's address, this computer's name on the server and the link's end date are in `server-link.json` in the data folder.
- The management token stays in memory only. The owner token is never saved.
- Sidelight contacts the server only when you link or while the Server page is open. An import you started continues if you leave the page.

## If it doesn't work

| What you see | What to do |
| --- | --- |
| **Couldn't use this server** | Open the server's web page on this computer. For a Tailscale address, connect to Tailscale first |
| **This server is too old** | Update the server |
| Nothing happens after you approve | Return to Sidelight. The browser has to be on the same computer |
| **This computer didn't give Sidelight the saved link** | Allow access to the keychain, then choose **Try Again**. Or choose **Unlink** and link again |
