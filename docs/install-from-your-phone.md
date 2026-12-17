# Install from your phone

> [!NOTE]
> Coming in the next update. This isn't in Sidelight 1.0.2 yet.

Sidelight can install apps you send from Safari on an iPhone or iPad, wherever you are. Switch it on and Sidelight
serves a small page to your own devices on your Tailscale account. Open it on the phone, pick an app from Files, and
the computer at home signs it and installs it, onto that phone or another of yours.

It's built on [Refresh from anywhere](refresh-from-anywhere.md): the same Tailscale helper carries the page, and the
same route reaches the phone. There's nothing else to install, and no app on the phone apart from Tailscale.

## What it needs

- Refresh from anywhere set up and signed in to Tailscale ([Setting it up](refresh-from-anywhere.md#setting-it-up)).
- The computer left on and awake with Sidelight running. Sidelight can't wake a sleeping computer.
- An Apple ID signed in to Sidelight, or your [own certificate](own-certificate.md) chosen for the device.
- Each iPhone or iPad you install to set up for Refresh from anywhere: it has at least one app installed from this
  computer with Auto Refresh on, and has tapped Trust. Settings lists these under **Devices:**.
- Tailscale switched on, on the phone, signed in to the same account as the computer.
- The phone you're installing to on Wi-Fi (any Wi-Fi). Mobile data alone isn't enough, for the same reason as with
  Refresh from anywhere ([Why the phone must be on Wi-Fi](refresh-from-anywhere.md#why-the-phone-must-be-on-wi-fi)).

## Setting it up

1. Open Settings. Under **Refresh from anywhere**, switch on **Install from your phone**.
2. Scan the QR code with the iPhone or iPad's camera. Safari opens Sidelight's page. If the camera can't read it,
   type the address shown beside it into Safari.
3. Tap Share, then **Add to Home Screen**. From then on the page opens from Sidelight's icon, full screen, like an
   app.

The page's address is the computer's address on your Tailscale network. If the computer signs out of Tailscale and
back in, it gets a new address: remove the old icon, scan the new QR code and add the page again.

**Show me how** under the switch opens the short version of these steps.

## Installing an app

1. Download the app in Safari: an `.ipa` or `.tipa`, or a `.zip` with one inside. It goes into Downloads in the
   Files app.
2. Open Sidelight's page, tap **Choose App…**, then **Choose File**, and pick it.
3. The app is sent to the computer, with how much has arrived. Keep the page open until it's sent. If the connection
   drops, it carries on from where it got to.
4. Check the app, and **Install to**: the device it goes on. You can pick any of your phones that are set up. Leave
   **Auto Refresh** on to have it renewed before its 7 days run out.
5. Tap **Install**. Sidelight checks it can reach the phone, then signs and installs the app. You can lock the phone
   or close the page: the computer carries on, and the page shows how it went when you open it again.

The computer shows a notice when an install from the phone starts and when it ends, and its menu bar or tray menu
shows it while it runs.

Auto Refresh starts on for an update of an app already on that device's Auto Refresh list, and off for a new app,
the same as on the computer. Switching it off for an app on the list takes the app off the list once it's installed.
If it's that device's last app on the list, the page says so first, since the device then stops being set up for
Refresh from anywhere and for installing from your phone.

With your own certificate chosen for the device (its **Sign with**, at the computer), the app is signed with that
instead of an Apple ID, and Auto Refresh isn't offered.

The install uses the computer's default options. More options (the name, icon, bundle ID, tweaks and the rest) are
only at the computer.

## Updating an app

Sending a newer version of an app on the device's Auto Refresh list replaces the one on the device, so its data
stays. It's matched by the app's own bundle ID, even if you gave it a different one at the computer.

If the Apple ID the app was installed with can't sign it now (signed out of Sidelight, or stopped by Apple), the
page says so before you tap Install: the app would arrive as a second copy, signed with the Apple ID chosen in
Settings.

Apps Sidelight has no record of can't be matched, so they may arrive as a second copy too: ones installed from
another computer or another tool, or from this computer with Auto Refresh off and a bundle ID of your own.

## Questions while installing

Some installs stop to ask something. A yes-or-no question (whether to install over an app another Apple ID put on
the device, say) shows on the page. Left unanswered for 10 minutes, it counts as No. Nothing is ever answered Yes
for you.

If Apple's limit on certificates has been reached, choosing which one to revoke is done at the computer. Install
any app from Sidelight on the computer once, and installing from your phone works again.

Signing in to an Apple ID, or typing a verification code, can't be done from the phone either. The page says to
sign in at the computer.

## What the page says

The **Help** link at the foot of the page opens this guide.

| What it says | What to do |
|---|---|
| No iPhone or iPad is set up yet. | At the computer, switch on Refresh from anywhere and install an app to the phone with Auto Refresh on. |
| Sidelight doesn't recognise this iPhone or iPad. | If it's new to Sidelight, install an app to it from the computer with Auto Refresh on. Otherwise, join any Wi-Fi with Tailscale on and open the page again, so Sidelight can recognise it. |
| That phone isn't set up for Refresh from anywhere any more. | At the computer, plug it in once and tap Trust, or install an app to it with Auto Refresh on. |
| Sidelight can't reach this phone right now. | Join any Wi-Fi, switch Tailscale on, and tap Install again. |
| The phone is reached through a Tailscale relay, so sending the app to it takes about (minutes). | Nothing's wrong. Tailscale couldn't connect the two directly, so the app goes through one of its relays, which is slower. It still installs. |
| That isn't an app Sidelight can install. | Choose an `.ipa` or `.tipa` file, or a `.zip` holding one. |
| That zip holds more than one app. | Unzip it in the Files app and choose the one you want. |
| That file is too big: Sidelight takes apps up to 8 GB. | Apps over 8 GB can only be installed at the computer. |
| There isn't enough free space on this computer for that app. | Free some space on the computer. The message says how much the app needs. |
| Sidelight is refreshing an app on this device. (Or: is installing an app from the computer, or sent from a phone.) | The device is busy with another job. Try again once it's done. |
| The Apple ID this app was installed with can't sign it now, so it arrives as a second copy. | See [Updating an app](#updating-an-app). |
| Apple's limit on certificates was reached. | Install the app from Sidelight on the computer once, then installing from your phone works again. |
| No answer from the computer. | The computer may be asleep, off or offline, Sidelight may be closed, or Tailscale may be off on the phone. The page keeps trying, and the message goes once the computer answers. |
| Sidelight on the computer started again, so the install stopped. | Tap Install again. |

If Safari can't open the page at all, check that Tailscale is on, on the phone, that the computer is on and awake
with Sidelight running, and that **Install from your phone** is still switched on.

## Security and privacy

- **Only your own devices can open the page.** The Tailscale helper checks every request with Tailscale and lets
  through only devices signed in as the same Tailscale user as the computer. Other people in a shared tailnet,
  devices shared in from another tailnet and tagged devices get "Not allowed."
- **Nothing opens on your home network or the internet.** The page is only on the helper's own address inside your
  tailnet, and only while the switch is on. Sidelight's own server listens on `127.0.0.1` and answers only requests
  passed on by the helper, which adds a key made at each start. There's no port forwarding, and Tailscale Funnel and
  Serve aren't used.
- **The connection is encrypted.** The page is plain `http`, so Safari labels it "Not Secure", but Tailscale
  encrypts everything between the phone and the computer. Tailscale's HTTPS certificates aren't used: they need a
  step in Tailscale's admin console, and they'd publish the computer's name in public certificate logs.
- **Other websites can't use the page through your browser.** Every request must name the page's own address, and
  anything that changes something must carry a header that only the page sends. A page on another site can't send
  it without asking the browser first, and that's refused.
- **Nothing installs unless you tap Install**, and nothing is answered Yes for you.
- **Uploads don't pile up.** An app is kept in Sidelight's temporary folder until it's installed, replaced by
  another, or left for 24 hours, then removed. Uploads are capped at 8 GB, and refused when the computer hasn't got
  the space.

## Limits and known issues

- One install from a phone at a time, and one job per device: a refresh or an install from the computer on the same
  device makes the page say it's busy.
- Installs go to iPhones and iPads set up for Refresh from anywhere, not to a Mac or an Apple TV.
- The computer has to be awake when you start. Sidelight keeps it awake while an app is being sent and installed,
  but can't wake it.
- On slow Wi-Fi, a big app takes a while to send: at 0.5 MB/s (a busy public Wi-Fi), a 1 GB app takes about half an
  hour. The progress bar moves once every 16 MB.
- Linux has no Tailscale helper yet, so the page can't be served there.

## How it works

### The page

`apps/sidelight/src/phone_install/page.html` is one file of HTML, CSS and plain JavaScript, built into the app with
`include_str!`. It's served with a web app manifest and Sidelight's icon, so Add to Home Screen gives a full-screen
web app. Its words come from `locales/` in Sidelight's language (`GET /words`, the keys listed in `PAGE_WORDS`), and
every other line it shows arrives from Sidelight already worded.

### The helper

`tools/sidelight-tailnet/serve.go`. When Sidelight sends `serve <port> <key>`, the helper listens on its tailnet
node's port 80 (`tsnet`'s `Listen`), checks each caller with `WhoIs` (the same Tailscale user as the node, and not a
tagged device), removes the headers only it may set, adds the run's key and the caller's IPv4 address, and passes
the request to Sidelight on `127.0.0.1:<port>`. `stop` closes the listener. The helper itself keeps running, so
switching the page on or off never cuts a refresh in progress.

### Sidelight's server

`apps/sidelight/src/phone_install/server.rs`, a small hyper server on `127.0.0.1`. Every request must carry the
run's key and the page's own address as `Host` (and `Origin`, when sent). Requests that change something also need
`X-Sidelight-Page`, which a page on another site can't send without a CORS preflight, and the preflight is refused.

### Uploads

The page sends the file in 16 MB slices (`PUT /upload/<id>` with `Content-Range`), so a dropped connection costs one
slice, and choosing the same file again carries on from where it stopped. Each slice is read into memory before it's
sent with `fetch`: on an iPad, `XMLHttpRequest`, and `fetch` straight from the file, stalled after a slice (the
answer's headers arrived but never its end). Once everything has arrived, the file is opened on a task of its own
(`files.rs`): an `.ipa` or `.tipa`, or a `.zip` holding exactly one, up to 8 GB unpacked. An upload needs about
three times its size free on the disk before it starts (the file, the unpacked app and the signed app). The app's
name, version and icon go back to the page.

### Which phone is calling

The helper passes the caller's IPv4 tailnet address, which Sidelight matches against each device's saved address
(`phones.rs`, `match_caller`). A device seen only at home may have no address saved yet, so Sidelight then reaches
the caller's address with each unmatched device's pairing in turn (a device accepts only its own pairing) and saves
the one that answers. It never matches by Tailscale's device name, which two phones of the same model share.

### Installing

`apps/sidelight/src/phone_install/mod.rs` installs the same way as the computer's install page, with the
computer's default options. The device is reached the way a refresh reaches it: connected locally if it is, else
through Tailscale. One guard for the whole app (`busy.rs`) keeps a device to one job at a time: background
refreshes, Refresh Now, installs from the computer and installs from the phone all hold it.

An update keeps its place because the Auto Refresh list keeps each app's original bundle ID
(`RefreshApp::original_bundle_id`): an upload with the same ID is signed with the installed app's ID and the
device's Apple ID.

Questions an install asks go to the page instead of the computer (`certificate_reset.rs`, `OnPage`), with a
10-minute limit. The certificate list at Apple's limit isn't shown on the phone: the install stops with words saying
to finish it at the computer.

## How it was tested

On a Mac with Apple silicon (macOS 27) and a Windows 11 PC, with a real iPhone and an iPad Air on iOS 27.2.1, using a
blank 7 KB test app and a 1.2 GB one. Sidelight ran as a test copy with its own settings each time.

- **Same Wi-Fi as the computer, Mac:** the 1.2 GB app from the iPad uploaded in 65 s and installed in 64 s on a good
  Wi-Fi link, and in 3 min 46 s and 4 min 26 s on a weak one (about 5 MB/s). The 7 KB app installed in about 5 s on
  both the iPhone and the iPad.
- **Same Wi-Fi as the computer, Windows:** the 7 KB app from the iPhone installed in 19 s.
- **Updates:** an app already on the device was replaced in place, with one copy left and its data kept (a file put in
  its Documents folder first was still there afterwards).
- **Through a Tailscale relay:** the 1.2 GB app uploaded from the iPhone at 2.6 MB/s and went on to the iPhone at
  1.2 MB/s, about 16 minutes. The time the page shows before a relayed install comes from this.
- **Mobile data only:** the page opened and the app uploaded, then Install showed the words asking for Wi-Fi, and
  nothing was installed.
- **Locked or in the background:** a 1.2 GB upload finished while the iPad was locked for nearly 3 minutes, and the
  uploaded app was still ready after 6 minutes in another app.
- **Cancel:** an upload stopped at 350 MB went back to the start, and the part already sent was deleted.
- **A device not set up:** the page said so, with Choose App greyed out.
- **The switch off:** the page didn't open.
- **What listens:** only 127.0.0.1 on the computer, besides Tailscale's own connections and Sidelight's search for
  devices on the network. Neither the page nor Tailscale brought up a firewall box on Windows.

## Code map

- `apps/sidelight/src/phone_install/`: `mod.rs` (installing), `server.rs` (the page's server), `upload.rs`
  (slices), `files.rs` (opening an upload), `phones.rs` (which devices, and which is calling), `page.html`
- `apps/sidelight/src/busy.rs`: one job per device, across the app
- `apps/sidelight/src/certificate_reset.rs`: questions put to the page
- `apps/sidelight/src/screen/remote.rs`: the switch, the QR code and Show me how in Settings
- `apps/sidelight/src/screen/guide.rs`: the Show me how boxes
- `tools/sidelight-tailnet/serve.go`: the helper's side
