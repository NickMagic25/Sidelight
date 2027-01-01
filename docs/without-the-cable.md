# Without the cable

Apps can be installed over Wi-Fi on a phone that trusts the computer: on the same network, it shows in the device menu
marked Wi-Fi (on the Mac Apple's device service lists it as a network device; on Windows Sidelight finds it itself,
below), and everything works as on the cable. For that,
the phone's own "find me over Wi-Fi" setting has to be on: Finder's "Show this iPhone when on Wi-Fi", iTunes' "Sync
with this iPhone over Wi-Fi". Sidelight switches that setting on once the phone trusts the computer, and Settings
shows whether the phone can be used without the cable.

## Using it

Plug the phone in once with a cable and tap Trust if it asks ([trust.md](trust.md)). Sidelight then switches the
setting on, if it isn't already, and Settings' This device shows a Wi-Fi row:

| The row says | When |
|---|---|
| Ready without the cable | The setting is on, or the phone is on Wi-Fi now. On the same Wi-Fi, it shows in the device menu marked Wi-Fi. |
| Checking… | Just trusted; the setting is being read. |
| Not set up yet | On the cable, not trusting the computer yet. It sets itself up once it does. |
| Couldn't switch it on | The phone didn't answer in three tries, 20 seconds each, 15 seconds apart (the log gives the reason). Unplug it and plug it in again to try again. |

The phone keeps the setting, so every computer it trusts finds it over Wi-Fi from then on. For a phone away from
home, see [refresh from anywhere](refresh-from-anywhere.md).

## Adding a phone with no cable at all

On iOS 27 or later you never need the cable. Your phone and computer have to be on the same network.

1. In Sidelight, open the device menu and pick **Add an iPhone or iPad…**. With no phone found, there's an **Add** button
   on the main page too.
2. On your phone, open Settings, then Privacy & Security, then Developer Mode. If it's off, turn it on, let the phone
   restart, and open that page again.
3. Scroll to the bottom and tap **Pair with Sidelight**. Type your phone's own passcode.
4. Sidelight shows a six-digit code. Type it on your phone. Get it wrong and Sidelight shows a new one to type.

Your phone is then in the device menu, marked Wi-Fi, and installs and refreshes like any other. To undo it, use
**Forget This iPhone** in Settings. Your phone keeps its own side: to remove that too, open Settings on it, then
Developer, then Paired Computers, tap **Sidelight** and then **Unpair**.

If Sidelight isn't listed on your phone, turn off any VPN on it, and check that Windows' firewall allows Sidelight.
On Linux with a firewall on, let your phone in on TCP port 27627: `sudo ufw allow 27627/tcp` with ufw, or
`sudo firewall-cmd --permanent --add-port=27627/tcp` and then `sudo firewall-cmd --reload` with firewalld.

## The pairing-file switch

The Pairing files section in Settings starts with the switch "Give apps the newer pairing file". It chooses what
Install Pairing puts into apps that take a pairing file (SideStore, LiveContainer, StikDebug and the like):

- Off: the computer's own pairing record, with the phone's Wi-Fi debugging switched on (`Device::install_pairing_record`).
- On: a RemotePairing file, for apps that need it on iOS 17.4 and later; the same file refresh from anywhere uses,
  made with one Trust tap the first time (`Device::install_remote_pairing_record`).

Some apps can only use the newer file, so they get that one whatever the switch says
(`SignerApp::needs_newer_pairing`): SideStore and LiveContainer from iOS 26.4, and StikDebug, ByeTunes and AutoCapture
from iOS 17.4.

It is remembered between launches (`newer_pairing_files` in the settings file), and the pairing file sent
automatically after an app is installed follows it too. The newer file is sent on a thread of its own, so an
install never waits for a Trust tap. It waits for any pairing that refresh from anywhere is making for the same phone,
so the phone is asked to trust the computer only once, and a notice on the computer says when it asks. An iPhone or iPad
on iOS before 17.4 always gets the computer's own record. On a newer iOS, if the newer file can't be made (Don't Trust, or
no answer within 3 minutes), the app gets the computer's own pairing record instead, except an app that can't use that one:
then Sidelight says the file didn't go in. Both outcomes are logged.

An automatic update never asks for Trust, as nobody may be there to tap it: without a pairing made before, the app keeps
the pairing file it has. It keeps it too when the update goes on from anywhere, where no pairing file can be sent. If the
device refuses the pairing made before, no new one is made then.

## How it works

Once the Trust watch says a phone on the cable trusts the computer (`Message::Trust`), Sidelight opens a session with
the phone's lockdown service using the computer's pairing record, reads `EnableWifiConnections` in the
`com.apple.mobile.wireless_lockdown` domain, and sets it to true if it isn't (`Device::show_on_wifi`), reading it back
to be sure. A phone that never had the setting answers with no value, which counts as off. The answer goes to Settings'
row by the phone's UDID, so the row stays right when the phone is listed twice (cable and Wi-Fi). A phone listed only
over Wi-Fi is ready by definition: the device service lists it there only when the setting is on and it trusts the
computer (on Linux, Sidelight lists it when it offers Wi-Fi sync and a pairing is kept: below).

Nothing is changed on a phone that already has the setting on, and nothing is ever switched off.

### A phone Apple's service lets go of on the Mac
On the Mac, Apple's device service (usbmuxd) lists the phones on Wi-Fi. It can drop one that is still there and never
take it back. It lists a phone when Bonjour tells it of the phone's offer of Wi-Fi sync, and files it under the offer's
name alone. A phone on the cable makes the same offer, under the same name, over the cable's own network link as well;
when that one ends, the service drops the Wi-Fi entry with it. It also drops a phone that stops answering, and its
request that Bonjour check the offer again fails. Either way Bonjour still holds the offer from the Wi-Fi, so it has
nothing new to tell, and the phone stays off the list for as long as Bonjour remembers it: 75 minutes, and longer while
the phone keeps answering.

So Sidelight has the service list it again (`listed_again.rs`):

- **When:** every 5 seconds it reads the service's list. It asks the network which phones offer Wi-Fi sync to this
  computer, as on Windows (below), if a phone isn't on the list over Wi-Fi and it has an app on Auto Refresh, or was on
  the list over Wi-Fi since Sidelight opened, or has been unplugged since Sidelight found its Wi-Fi setting on (above).
  While none is missing, nothing is asked. After Sidelight is closed and opened again, only the first reason remembers a
  phone.
- **What:** a phone that answers and takes a connection, but isn't on the list, is one the service let go of. Bonjour on
  this Mac is told that the phone's offer has ended, as the phone itself says when it leaves the Wi-Fi, and 2 seconds
  later is given the answer the phone has just sent. That is news, so Bonjour tells the service, which lists the phone.
  Both messages stay inside the Mac (they are sent with no network hop allowed), and nothing on the phone changes. One
  that still isn't listed is tried again after 5 seconds, three times, then after longer each time, up to a minute.
- **macOS asks once** whether Sidelight may find devices on the local network, the first time it asks for a phone. If
  that is refused, the phones are listed as Apple's service lists them, and nothing else changes.
- **sidelight-cli** does the same once, when the phone named isn't listed or before it shows the phones to choose from.

### Finding phones on Wi-Fi on Windows and Linux
On the Mac, Apple's device service finds a phone on Wi-Fi and Sidelight lists what it lists. On Windows that never
worked: the service finds phones on Wi-Fi only through Bonjour, which Set up doesn't install (it comes with iTunes);
Windows' firewall lets Bonjour hear the network only on Public networks, while most homes are Private; and once a phone
has left the Wi-Fi the service never takes it back, even with Bonjour working (it keeps a dead entry for the phone and
ignores Bonjour's news of it). Linux's device service (usbmuxd) lists no phones over Wi-Fi at all, and runs only while
one is on the cable. So on Windows and Linux Sidelight finds the phones itself, the same way, with no Bonjour and no
firewall change: on Windows on Private and Public networks alike, on Linux with ufw or firewalld on
(`crates/sidelight_utils/src/wifi/`):

- **Which phones** (`follow.rs`, `Paired`): every phone with a pairing in the device service's lockdown folder
  (`C:\ProgramData\Apple\Lockdown\<UDID>.plist`; on Linux `/var/lib/lockdown/<UDID>.plist`, which usbmuxd keeps readable
  by every user), read again only when its file changes (the service's copy if the file can't be read). Each pairing
  holds the phone's Wi-Fi address and this computer's ID. A listed phone whose pairing changes (tapping Trust again
  makes new keys) or goes is let go, then reached again with the new one.
- **Asking the network** (`ask.rs`): while a paired phone isn't listed, every second Sidelight sends one mDNS
  question, from an ordinary port (on Linux mDNS's own, below), on each of this computer's networks, for the name the phones paired with this
  computer offer Wi-Fi sync under (`<tag>._sub._apple-mobdev2._tcp.local`, the tag being Adler-32, started from 0, of
  the computer's ID: the name Apple's service asks for). Each phone there answers straight back to that port within
  about 0.1 s. Windows' firewall lets such answers in on any network, as replies to Sidelight's own question; Bonjour
  needs a rule because it listens on mDNS's own port. Linux's firewalls (ufw, firewalld) don't take an answer to a
  question sent to the group as a reply, and drop it, so there Sidelight asks from mDNS's own port, 5353, shared with
  the system's Bonjour program (Avahi) when one runs; the phones then answer to the whole group, which those firewalls
  let in for Bonjour. An ordinary port is the fallback if 5353 can't be shared. An answer gives the phone's Wi-Fi
  address (before the `@` in its
  name) and its own address (its A record; else where the answer came from), matched to a pairing by that Wi-Fi
  address. A phone with Private Wi-Fi Address on answers with a made-up one no pairing holds (one set to Rotating did,
  1.0.2): such an answer is tried with the pairings not yet found, one at a time, each it turns down left longer
  before it's tried again, so the UDID check below finds its own. While every paired phone is listed,
  nothing is asked. Each question quotes the answers of the phones already listed as known (RFC 6762's known answers),
  so they stay quiet rather than answer every second while another paired phone is away: the iPhone and iPad tested
  answered 7 questions in 8 plainly and none once their answer was quoted. About one question in eight goes unanswered
  (multicast over Wi-Fi isn't resent), which only costs the next second.
- **Reaching it** (`reach.rs`, `Device::on_wifi`): Sidelight connects straight to the phone's lockdown at that address
  with the pairing, checks in a session that it is that phone (its UDID, asked for alone), and answers its heartbeat,
  both at once on connections of their own; only once the first heartbeat question is answered is it listed (Apple's
  service answers it too, and an install once failed while none was). This takes about half a second. It is listed as
  Apple's service lists a phone on Wi-Fi, so everything else (installs, Auto Refresh, Install Pairing, setting up
  refresh from anywhere) works on it as on any other, through the same pairing.
- **Leaving, on Windows** (`beat_and_watch`, `arp.rs`): once a phone on one of this computer's own networks has been
  reached, it is watched every half second. Awake, it answers a ping (`IcmpSendEcho`, which disturbs nothing). Asleep,
  it takes no connection and answers no ping, but its Wi-Fi still answers for its hardware address, if slowly (an idle
  iPad went up to 12 seconds between answers), until the moment it leaves. Sidelight also reads Windows' own record of
  the phone (`GetIpNetTable2`, which disturbs nothing), which counts an answer to any program's ask and any traffic
  getting through to it. Only once the phone has been unheard for a second is its address asked for (ARP, Windows'
  `SendARP`, every half second while it stays quiet, each ask on its own): each ask makes Windows find the address
  afresh, which holds up traffic already going to the phone and cancels another program's ask, so during an install,
  whose traffic keeps the record fresh, nothing asks. Each question its heartbeat hears counts too. It is taken off the
  list once nothing from it (a ping, its heartbeat, or the hardware address that first answered) has been heard for 3
  seconds while it's awake, or 30 seconds while it's asleep: from when its heartbeat says it's going to sleep (as a
  phone does when it falls asleep) until its heartbeat is answered again, and whenever only its Wi-Fi or its heartbeat
  is answering. Its heartbeat is kept answered all the while and started again whenever it ends: a minute later if the
  phone said it was going to sleep, or at once when the phone answers pings again after none for 3 seconds (it woke), or
  still answers them 12 seconds after saying it's going to sleep (it was picked up as it dozed off; falling asleep, an
  iPhone answered pings up to 9.5 seconds after saying so, an iPad up to 4; only once a wake, for a saying since it
  woke, as that heartbeat is itself a wake to the phone: started at every saying, it kept a locked iPhone from
  sleeping), so a heartbeat is there to say so when it next falls asleep, and one picked up counts as awake again once
  that heartbeat is answered. The heartbeat never decides that the phone has gone. The watch starts only once the phone
  is reached, so a phone just back on the Wi-Fi isn't given up while it settles.
- **Leaving, on Linux** (the same watch, `arp.rs`, with Linux's own look-ups, none needing an administrator): pings
  from a ping socket (`SOCK_DGRAM`, `IPPROTO_ICMP`, which Linux lets any user open whose group is in
  `net.ipv4.ping_group_range`: every group, by systemd's default); the kernel's own record of the phone (its neighbour
  table, read over netlink, `RTM_GETNEIGH`, which disturbs nothing); and, for the ask, an empty message to the phone's
  discard port (UDP 9), which makes the kernel ask for its hardware address itself once its record has gone stale
  (5 seconds later, then each second three times). The kernel asks only once its record stops vouching for the phone:
  it counts an answer as good for a random 15 to 45 seconds (drawn again every few minutes) and asks nothing
  meanwhile. So a phone that's asleep isn't taken off while the record vouches for it (Linux's REACHABLE, DELAY and
  PROBE), nor for 3 seconds after (`VOUCHED_GRACE`: between spells the record shows stale until the next message to
  the phone, and fails after its last unanswered ask); awake, it's still gone 3 seconds after its last ping answered.
  On a real network, a sleeping iPhone's record was confirmed every 16 to 26 seconds and it answered pings at most 13
  seconds apart; blocked, it was taken off 30 seconds after it was last heard, as the kernel's own record failed. Where
  this user may not ping, the phone is watched by its heartbeat instead (below), which notices one awake leave sooner;
  the log says so once.
- **Leaving, where ARP can't ask** (`beat_until_gone`): a phone reached through a router (on a network passing Bonjour
  between subnets), and on Linux where this user may not ping, is watched by its heartbeat instead. The phone asks
  every 10 seconds; in between, the heartbeat's
  connection sends a keep-alive probe after each second of quiet, and gives up when that and the next, half a second
  later, go unanswered a second in all (Linux counts the gap in whole seconds: a second there, and a connection is
  given up once nothing has come back for as long as its probes take, data not taken included, as Windows does with
  data by itself). Then Sidelight knocks once (a bare connection to the phone's lockdown, 0.75
  seconds at most): a phone that doesn't answer has gone and is taken off the list; one that does gets a new heartbeat
  at once (a phone can end its heartbeat itself). Windows reports both the same way (a reset connection, 10054), which
  is why the knock is needed. A phone that leaves two heartbeats in a row unanswered has gone too. A phone that says
  it's going to sleep is left a minute, and stays listed meanwhile, with no knock when it wakes. A dozing phone can be
  taken off here and listed again seconds later.
- **Back again** (`follow`): a phone taken off is asked for again at once, then every second, and listed as soon as
  it answers and is reached. A phone that answers but can't be reached (one just back on the Wi-Fi can answer a second
  or two before it takes connections) is tried again each second three times, then after 2, 4, 8 and so on seconds, up
  to a minute. The log says why each try failed, and how long reaching a phone took.
- **sidelight-cli** (`on_wifi_now`): asks up to three times for the paired phones that haven't answered. A phone named
  by its UDID or number (`on_wifi_named`), paired with this computer, is asked for every second after that until it
  answers, for up to 10 minutes, since a dozing phone answers nothing. While the Sidelight app runs (its single-instance
  lock is held: a mutex named `Sidelight` on Windows, an abstract socket `Sidelight-<user id>` on Linux) it leaves
  each phone's heartbeat to the app (`Device::on_wifi_beside_app`): a phone keeps one heartbeat from a computer, and a
  second ends the first, so an install from the tool beside the app failed when both answered it.
- **Kept awake** (`awake.rs`, `Device::kept_awake`): locked and left alone, a phone on Wi-Fi dozes between short wakes
  (an iPhone 8 to 54 seconds at a time, an iPad up to 9 minutes) and closes every connection as it falls asleep, an
  install's too. So while Sidelight works on it (an install, update or profile install, or a pairing file sent to an
  app; the whole of an install or Auto Refresh in the app, and of sidelight-cli's `sign`) it holds Apple's own
  Wi-Fi-sync power assertion (`AMDPowerAssertionTypeWirelessSync`, asked of the phone's
  `com.apple.mobile.assertion_agent`), which keeps the phone awake while its connection stays open. A dozing phone is
  asked every 2 seconds, for up to 10 minutes. One taken in the first seconds of a wake can be ended about 11 seconds in
  (it was wherever Apple's service also reached the phone), so a second is taken 7 seconds after the first, and kept
  once the first has had 12 seconds. Each lasts 5 minutes unless its connection closes first, and a new one replaces it
  every 2 minutes; work already holding the phone shares it, and it lasts while any of that work holds it (it's kept on
  a runtime of its own, not that of the job that asked first). Letting go closes the connection, and the phone falls
  asleep about 6 seconds later. A Wake-on-LAN packet doesn't wake a dozing phone, so Sidelight waits for its own wakes.

Measured with an iPhone and an iPad, turning Wi-Fi off and on (15 December 2026): a phone was reached in about half a
second once it answered, and taken off the list about 3 seconds after it left; both ways felt like about 3 seconds on
the phone. Pinged every 20 ms, an idle iPhone's pings were never held up with nothing asking for its address, but 13
times in 30 s (by up to 0.19 s, 2 lost) with an ask every half second, so asks are made only while it's quiet. What's
left is the phone's own: on rejoining it answers only once its Wi-Fi is up and its names checked, and leaving can only
be told by its silence.

The device service's own Wi-Fi entries are left out on Windows and Linux (`left_out`), so a phone isn't listed twice
over Wi-Fi. The cable still goes through the device service, and so does the first Trust.

### Previewing the row
In a build made with `SIDELIGHT_TEST_SWITCHES` set at compile time, `SIDELIGHT_PREVIEW_WIFI` = `checking`, `waiting` or
`failed` shows that state for a fake iPhone in the Settings previews (`SIDELIGHT_PREVIEW_BOARD`); otherwise the row
says "Ready without the cable". Release builds ignore it.

## Limits and known issues

- A phone is found over Wi-Fi only while both are on the same network. A guest network that keeps its devices apart
  hides them from each other.
- Mac: a phone Apple's service let go of is looked for on IPv4 networks only, and comes back once it's awake.
- Windows: only IPv4 networks are asked; a network with IPv6 alone finds no phone over Wi-Fi.
- Windows: an install or Auto Refresh over Wi-Fi to a locked phone that is dozing waits for it to wake, up to 10
  minutes (a locked iPad dozed up to 9); unlocking it, or the cable, is quicker.
- Windows: an access point that answers ARP for its devices itself (proxy ARP, on some business networks) keeps a phone
  that walked out of range listed until the access point lets it go.
- Windows: a phone asleep (screen off, not in use) that leaves without waking, carried out of range, is taken off the
  list 30 seconds after it was last heard rather than 3: asleep, an iPad's Wi-Fi went up to 12 seconds between answers,
  and once more than 15. On a network that stops pings between devices, a phone counts as asleep throughout, so it is
  taken off 30 seconds after it leaves.
- Windows: another program asking for a listed phone's hardware address cancels Sidelight's asks; its answers count
  through Windows' record, so the phone stays listed, but one that asks without ever getting an answer through (a
  network scanner asking every few hundredths of a second) could make a phone seem to leave.
- Linux: a phone asleep that leaves without waking is taken off the list 30 seconds after it was last heard, or, if
  later, 3 seconds after the kernel stops vouching for it: up to about 57 seconds after its last answer (45 reachable,
  half a second stale, 5 before the kernel asks, 3 asking, 3 more). Where `net.ipv4.ping_group_range` leaves this user
  out (WSL, some systems without systemd), the heartbeat watches it instead, so a dozing phone can be taken off and
  listed again seconds later, as below.
- Linux: an access point answering ARP for its devices (proxy ARP) keeps a phone that left listed, as on Windows.
- Linux: the phones' pairings are read from `/var/lib/lockdown`, which usbmuxd keeps readable by every user; on a system
  that has made it private, no phone is found over Wi-Fi.
- The setting is switched on each time the phone trusts the computer on the cable, so turning it off in Finder or
  iTunes lasts only until the phone is next plugged in here.
- The row's state applies only to the connection it was read on, and is cleared when the cable is unplugged or
  plugged back in.

## How it was tested
- Unit tests: only a true value counts as on, no value counts as off, and a locked phone is an error (`only_true_is_on`,
  `no_value_is_off_but_a_locked_phone_is_an_error`); the switch is off by default and remembered (`old_file_loads`,
  `new_file_round_trips`).
- The row's four states and the switch captured from a test build in light and dark mode (`SIDELIGHT_PREVIEW_WIFI`).
- Windows' finder, unit tests (`wifi::ask`, `wifi::reach`, `wifi::follow`): the name asked for (Adler-32 from 0; `abc`
  gives `024a0126`); an answer's Wi-Fi address and own address, a sleep proxy answering for a phone, no A record;
  another question, answer or service, and an answer cut short at every length or pointing round in a loop, give nothing
  and never panic. Against a stand-in phone (TLS lockdown and heartbeat on 127.0.0.x): listed at its own address with no
  pairing in the log; not listed when unreachable, another phone, refusing the pairing, or leaving its heartbeat
  unanswered; an iPad known by its model; the heartbeat answered until the phone is dropped and started again at once
  when the phone ends it; a phone leaving is gone in under 5 seconds; a phone going to sleep is left a minute; found,
  gone and found again in one run, never asked for while listed; let go and reached afresh once trusted again (new
  keys), but kept when its pairing file is only written again; one that answers but can't be reached is tried less
  often (4 to 8 times in 15 seconds, where every second would be 15); one answering with a private address found
  with its own pairing of two, and two such phones both found; asked for one phone, another's answer with its own
  address not taken for it; the phones listed have their answers quoted
  (`the_phones_listed_have_their_answers_quoted`, proven to fail without the quoting), written into the question as PTR
  records lasting 4500 s (`known_answers_are_quoted_in_the_question`); beside the app, a phone is listed with no
  heartbeat of its own, and the app's lock is seen while held (`a_held_lock_is_seen`). Apple's service's Wi-Fi entries
  are left out on Windows and Linux only (`on_windows_and_linux_the_services_wifi_entries_are_left_out`). The leaving
  tests were proven to fail with the leaving check taken out. Asking ARP (`wifi::arp`): only an address on one of this
  computer's own subnets is asked (not loopback, IPv6 or an address on no network); this computer's own address answers
  and loopback doesn't; Windows' record holds what an ask for the gateway found, and nothing for an address no device
  has; this computer answers a ping; a phone answering pings is kept and never asked for; one that stops is gone 3
  seconds after its last answer; one only its Wi-Fi answers for (asleep) is kept through 12-second gaps and gone 30
  seconds after; one heard only by its heartbeat is kept, and gone 30 seconds after; one going to sleep is kept while
  its Wi-Fi is slow to answer, and its heartbeat is told once it answers pings again, or once it still answers them 12
  seconds after saying it's going to sleep (once a wake, for a saying since it woke); one said to be asleep is given 30
  seconds even when it was answering pings, and one said to be asleep just before its 3 seconds are up is kept; another
  device answering at its address, or in Windows' record, doesn't keep it; and a phone Windows has just heard from isn't
  asked for. Where ARP is asked, a phone taking no connection for a while isn't given up and its heartbeat is answered
  again once it takes one; a phone saying it's going to sleep dozes until its heartbeat is answered again, which happens
  at once when it wakes, and each question its heartbeat hears is passed on; and the watch starts only once the phone is
  reached. Twenty-one faults were each put in on purpose, one at a time, and every one failed a test (the "going to
  sleep" message ignored, acted on only at the next look, or never passed on; the ping rule left out; the wake never
  passed on, passed on at every ping, or not listened for; pings, the heartbeat's questions or Windows' record not
  counting, or its questions not passed on; asks made while answered; any device's answer counting; the dozing never
  ended by an answer; the watch started at once; a phone still answering 12 seconds after saying it's going to sleep
  never told so, told while awake, told at once, told at every saying or for a saying before its latest wake, or never
  told again after a wake).
- Kept awake, unit tests (`wifi::awake`), against a stand-in assertion agent that ends an assertion at its own timeout
  or when the phone falls asleep, can end the first one or every one taken early, and can refuse or say a 4 GB answer
  follows: one assertion keeps the phone until dropped; the second keeps it when the first is ended early; one ending
  both is found 12 seconds after the first and both are asked for again; a phone falling asleep at once, or taking no
  connection, is asked again until it does, and given up at the 10-minute limit; a refusal or an oversized answer is no
  assertion; a new one is taken before the old one runs out, so there is never none; everything working on a phone at
  once shares one, kept on a runtime of its own so it outlasts the job that asked first; a wait given up (an install
  cancelled while the phone dozes) stops asking the phone; one the phone has closed is asked for again; and a phone
  found on Wi-Fi is kept awake at the real pace while any other device needs nothing. Sixteen faults were each put in
  on purpose, one at a time, and every one failed a test. sidelight-cli's named wait (`wifi::follow`): a phone is named
  by its UDID or number and no other's, and one that doesn't answer is asked for once a second until it answers or the
  wait is over.
- Linux runs the same tests, but those of Windows' own look-ups (`SendARP`, `GetIpNetTable2`), and its own: the
  kernel's record read from a neighbour table as Linux sends it, other addresses and untimed states passed over and a
  cut-short read not read past (`linux_neighbour_rows_are_read`), and the real record holding the gateway once the
  kernel has been made to ask (`linux_record_holds_the_gateway_once_asked`); a phone asleep kept by a record reachable
  for longer than 30 seconds, through its moment stale before the kernel asks, and taken off 3 seconds after it fails
  (`a_phone_asleep_is_kept_while_the_record_vouches_for_it`, which fails with no grace; PROBE vouching is checked by
  `linux_neighbour_rows_are_read`);
  awake, not kept by it. The app's lock is seen there as a socket in the abstract
  namespace (`a_held_lock_is_seen`), and the connections' probes and limit on data not taken are checked
  (`connections_let_go_of_a_phone_that_stops_answering`).
- The stand-in phones listen on fixed loopback addresses (127.0.0.x, port 62078), so run the Wi-Fi tests once at a
  time on a computer: two runs at once clash (Windows' error 10048) and fail tests that pass alone.
- On the real iPhone and iPad (15 December 2026): Wi-Fi turned off and on, six rounds, timed against a separate script
  asking the network every half second; an install over Wi-Fi with `sidelight-cli device --udid <number> --install`
  alone and beside the running app; 74 seconds of questions with no answer from a listed phone; locked, the iPhone kept
  awake 10 minutes beside the running app while Apple's device service also reached it (its assertion replaced every 2
  minutes, no connection cut) and asleep 6 seconds after being let go; and an install over Wi-Fi to it while locked and
  dozing, which waited 8 seconds for it to wake and finished in 74; locked and left 8 minutes beside the app while
  Apple's service also reached it, told awake after all 5 times in 15 sayings (25 in 30 before that was once a wake);
  and after it, gone 3 seconds after its last answer and listed within a second of answering again.

## Code map
- `crates/sidelight_utils/src/wifi.rs`: `Device::show_on_wifi`, `is_on`, and their tests; `KeptPairing`.
- `crates/sidelight_utils/src/wifi/ask.rs`: the mDNS question, with known answers, and reading the answers (`ask`,
  `offered_to`, `Answer`); on the Mac, telling Bonjour (`tell_here`).
- `crates/sidelight_utils/src/wifi/listed_again.rs` (Mac): `keep_listed` (the app), `listed_again` (sidelight-cli).
- `crates/sidelight_utils/src/wifi/reach.rs` (Windows and Linux):
  `OnWifi` (lockdown straight at the phone's address), `keep_beating` (the heartbeat, and noticing the phone leave:
  `beat_and_watch`, `beat_while_there`, `beat_until_gone`, `knock`; `Doze`, what the heartbeat and the watch tell each
  other), `Device::on_wifi`, `Device::on_wifi_beside_app`.
- `crates/sidelight_utils/src/wifi/arp.rs` (Windows and Linux): `on_this_link`, `until_unheard` (pinging the phone,
  `echoed`; the system's record of its hardware address, `recorded`, a `Record`, on Linux read by `neighbours` and
  `neighbour`; asking its Wi-Fi for it while quiet, `hardware_address` on Windows, `nudge` on Linux; how long it may go
  unheard, `allowed`).
- `crates/sidelight_utils/src/wifi/follow.rs` (Windows and Linux): `follow_wifi_phones` (the app), `on_wifi_now`
  (sidelight-cli), `app_running`, `lockdown_folder`, `Paired`.
- `crates/sidelight_utils/src/device.rs`: `Device::lockdown` (the kept pairing over Wi-Fi, else Apple's service),
  `Device::pair_record`. `device_watch.rs`: `left_out`.
- `apps/sidelight/src/subscriptions.rs`: `wifi_phones`; `devices`, which keeps `keep_listed` going on the Mac.
- `apps/sidelight/src/screen/wifi.rs`: `Wifi`, `check` (after Trust), the row (`view`), `preview`.
- `apps/sidelight/src/screen/mod.rs`: `Message::Trust` starts the check, `Message::Wifi`, the `wifi` list.
- `apps/sidelight/src/screen/settings.rs`: `this_device` (the row), `pairing_files` (the switch).
- `apps/sidelight/src/remote/setup.rs`: `newer_pairing_files`, `send_pairing_file` (after an install).
- `crates/sidelight_store/src/store.rs`: `newer_pairing_files`, saved with the other settings.
