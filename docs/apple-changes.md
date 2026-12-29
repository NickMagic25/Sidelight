# Coping with Apple's changes

Apple changes its sign-in and developer services without notice. None of it is documented, and every sideloader's
sign-in is worked out from Apple's own programs, so a change at Apple's end breaks sign-in until someone finds what
changed. Most of 2026's sign-in breakages were fixed by using a different anisette server or presenting a different
computer to Apple, which a program can try automatically. So Sidelight carries a short list of anisette servers and
Mac identities and moves on when Apple turns one away, keeps a local log of what Apple answered, and gives maintainers
`sidelight-cli check` commands that show a breakage before users run into it. This page also lists everything
Sidelight contacts.

The sign-in itself, and the current-Mac identity, are described in [sign-in.md](sign-in.md).

## Why a list of routes

The sign-in breakages of 2026, and what fixed each:

| When | What changed at Apple's end, or a server's | Fix | Kind |
|---|---|---|---|
| September 2026 | the default anisette server answered with a web page instead of data | another default server | server |
| September | Apple refused sign-ins presenting as Xcode, with a 503 web page | the identity line names `com.apple.akd` | identity |
| October | Apple answered -80045 to the identity sent | separate identities for the address lookup and for sign-in | identity |
| October | Apple refused the new sign-in identity too (503) | the identity of iTunes on Windows | identity |
| October | -27952 ("Update iCloud for Windows"), -80046 after the code, developer error 1100 | the default server moved to `mac-ani.jkcoxson.com`, and the Mac it reports is used | server, identity |
| November | Apple refused anisette header values written in lower case (403) | header letters kept as sent | headers |
| December | 403 on the code endpoints to the server's old Mac; 503 to any system written `macOS` | a current Mac, written `Mac OS X` | identity |
| 22 December | -29004 to about half of all newly set-up computers | a refused machine identity is thrown away and another made | machine identity |
| 25 December | -29004 to about 19 of every 20 | new ones are set up with a serial number; if refused, up to 90 are tried, several at once | machine identity |
| 26 December | every Apple ID called wrong, -20970 | the request names the app it signs in for | request |

Most were fixed by changing only the anisette server used or the identity presented. A route is that pair, and
a sign-in that is refused through one route can move on to the next, as long as a working one is already in the list.

## Routes

A route is an anisette server plus the Mac identity presented to Apple: the `X-MMe-Client-Info` line and the user
agent that goes with it (`Route` and `Identity` in `crates/sidelight_core/src/routes.rs`). The built-in list:

- Servers, in order: `https://mac-ani.jkcoxson.com` (the original), then `https://ani.stikstore.app`,
  `https://ani.iloader.app`, `https://ani.sidestore.zip` and `https://ani.npeg.us`. These four, the shared servers, give
  the same data for the same set-up, so one can stand in for another ("When a server is down", below). The original
  can't: it is a real Mac, its set-ups work on no other server and theirs don't work on it (measured on 27 December
  2026 with all five).
- Identities: one, the current Mac (`CURRENT_MAC_CLIENT_INFO` and `CURRENT_MAC_USER_AGENT` in
  `3rdparty/omnisette/src/lib.rs`).

### Moving on

1. `Routes::candidates` lists the active route first, then every server with every identity in order, skipping
   repeats, with the original server moved to the end, at most six (`MOST`), so an outage at Apple isn't met with a
   burst of attempts. With the built-in lists that is five routes.
2. `AnisetteData::first_answering` takes the first candidate whose anisette server gives data. A server that doesn't
   answer, or fails to set the computer up, is passed over and noted in the result log.
3. The password step's first request (SRP init) goes to Apple. If Apple answers with any HTTP error status, or with
   something that isn't its usual plist (in practice a web page), `password_step` returns `Error::SignInRefused`, and
   `login_with_anisette` starts the step again through the next candidate whose server answers. When Apple turns the Mac
   or the request itself away, only a candidate with another Mac is tried, as the server makes no difference; the built-in
   lists have none. That refusal looks like a wrong address: -20970, "Your account information
   was entered incorrectly", to every address there is. Macs on 26.2.2 and 26.6 got it on 26 December 2026, and since that
   evening so does every request that names no app. So after a -20970 the request is sent once more with no address. One
   Apple takes gets another answer (-80002), and the -20970 stands: no account has that address. One turned away gets
   -20970 again.
4. The step's second request (SRP complete) carries the proof that the password is right. A server error (5xx) or a web
   page there means Apple's server failed before judging it, so the step is asked again through the same route after 1
   second, then 3 more, then once through the next candidate, and that is all: before any code, Apple is sent at most
   four proofs it doesn't judge. Between those tries, a first request that meets a 5xx or a web page counts as one of
   them. A wrong password, a locked account or another HTTP status in answer to the second request, such as 429, ends
   the sign-in at once; Cancel ends it before the next try.
5. When no candidate is left after a refused first request, the user sees: "Apple refused the sign-in at its first step
   (HTTP 503), through every anisette server and Mac identity tried. Try again later, or update Sidelight." For a Mac
   or a request turned away, the window first asks GitHub for a newer Sidelight (unless Check for Updates is off), then
   says that this version can't sign in any more, with an Update button, or that Apple is turning it away
   (`Sidelight::turned_away`, `Refusal`). sidelight-cli says the line above with -20970 in place of HTTP 503.

Apart from a failing anisette server, those two moves and two more take the sign-in to another route. A refused first request
means Apple turned the computer away before looking at the account, the clearest sign that another route may help. A
503 at the second can pass by itself, and staying put keeps the machine identity Apple knows; but in December 2026 one
user of another tool met a 503 at every sign-in until they changed anisette server, hence the one move. Apple's answers
about the account (a wrong password, a locked account) are not refusals. The steps after it (codes, the app token, the
developer service) stay on the route that signed in, because the saved sign-in belongs to the machine identity it was
made under.

The third is a machine identity Apple refuses, below. The fourth is one Apple wants made again that saved accounts sign
in with: it is left alone ([sign-in.md](sign-in.md), "Automatic anisette reset"). Beyond those, a server that fails to
set the computer up again is passed over for the next.

### When a server is down

An anisette server that fails (a 502, or an answer without `X-Apple-I-MD-M`) is asked up to three times within about ten
seconds (`server_json` in `remote_anisette_v3.rs`). Then, for a saved sign-in (installs, refreshes, everything on the
developer service), `AnisetteData::already_set_up` asks the other shared servers in turn with the same set-up. Each gets
15 seconds while another is left, and the one that answered is asked first when the data is a minute old. Apple sees
the same computer, so the sign-in carries on.

- **It never sets the computer up again**, as that ends the saved sign-in. A server that says the set-up is missing
  (-45061) is passed over like one that is down. When every server says so, or the set-up's file is gone (then none is
  asked), the sign-in can't be used, and Sidelight asks for a new one, as when Apple ends it. If one says so and the
  others are down, it waits: the next may still know it.
- **When none answers**, nothing is sent to Apple, the sign-in is kept, and the message says so. Auto Refresh tries the
  app again later.
- **A sign-in through the original server has no stand-in.** Sidelight asks each such Apple ID once to sign in again, in
  a box with Later (`AccountStore::asks_to_move`, `signed_out.rs`); after Later, a line in Settings stays. The old
  sign-in is kept until the new one is saved.

A new sign-in uses the same path when its route has a set-up already, and sets the computer up only if there is none or
no server knows it.

### A request that names no app (-20970 for everyone)

Since the evening of 26 December 2026 Apple answers the password step's first request with -20970, "Your account
information was entered incorrectly", whoever signs in, unless the request names an app. So 1.4.2 and earlier call every
Apple ID wrong. `"capp": "Xcode"` in the request's client data (`CPD` in `anisette_data.rs`) puts it right, as does the
header `X-Apple-Client-App-Name`; iloader sends both. Sidelight sends the first in both password requests and the app
token's, and the second in the two-factor requests, which carry no client data. Xcode is named because its token is what
the sign-in ends with. A computer already set up keeps working: only the request had to change.

So -20970 alone doesn't show that a request gets through. Asked with an empty address, Apple answers one it takes with
-80002, and one it turns away with -20970 again. Sidelight asks that way after every -20970 ([Moving on](#moving-on),
step 3), so if Apple changes what it wants again, a right Apple ID isn't called wrong.

### A refused machine identity (-29004)

Since 22 December 2026 Apple answers the password step's first request with -29004, "This action could not be completed
due to possible environment mismatch", to many newly made machine identities (`state.plist`, below): about half on
23 December, and on 25 December about 19 of every 20, on all five servers alike. One accepted stays accepted, so
accounts already signed in carry on. What was measured on 23 December with made-up addresses, over about 180 new
identities on three servers:

- The same identity always gets the same answer, so a refused one, once saved, fails at every sign-in.
- Apple answers before it looks at the address or password: it says nothing about the account, and 14 refused tries in
  a row at one address didn't lock it.
- The anisette server, the Mac presented, the headers sent at sign-in and the letters' case make no difference. The answer
  belongs to the machine record Apple issues when the computer is set up (`X-Apple-I-MD-M`); setting the same device ID
  up again gets a new one, with a new, even chance.
- The one thing found to change the odds is a serial number in Apple's own form in the set-up's requests.

On 26 December new identities were set up in turn with the serial number
`C02000000000`, as iloader began to send, and without: 43 of 43 accepted with it, 0 of 26 without. So a new identity's
set-up sends that one value (`SET_UP_SERIAL` in `remote_anisette_v3.rs`). An invented serial could be a real person's Mac,
but not this one: the fourth character of a 12-character serial is always a letter. The sign-in itself sends `0`, as
before.

Apple can stop taking the value at any time, as everyone sends the same one. Then a set-up Apple refuses is tried again
without it, and so are identities it refuses at the sign-in, which takes many tries.

**A dropped set-up.** On 29 December another sideloading app's users reported Apple cutting off the set-up request
(`startMachineProvisioning`) whose user agent is `akd/1.0 CFNetwork/… Darwin/…`, and taking it as `akd/1.0`
([iloader 1690](https://github.com/nab138/iloader/issues/1690)). It didn't happen from the Mac Sidelight is tested on:
both were accepted. So a set-up message dropped twice without an answer is sent with `akd/1.0` (`SHORT_USER_AGENT`), and
if Apple answers that, the identity's `state.plist` says so (`short_line`) and its sign-ins send it too. Nobody else's
requests change.

`another_identity` (`login.rs`) throws the refused identity away and `new_identity.rs` looks for one Apple accepts:

- New ones are set up with the serial number, two at a time (one more for each 5 seconds that pass, as a server may be
  hanging). The refused one may have been made before the number was sent, so the first of these is nearly always taken.
- Once two of them are refused (`REFUSED_WITH_SERIAL`), the rest are set up without the number, six at a time.
- At most two are under way on one anisette server, each in a folder of its own under `anisette/.trial-…/`. Each is tried
  with Apple's first password step, a made-up address and a random password: an answer about that account (it doesn't
  exist) means the identity got through.
- The first one accepted ends the search. The rest are dropped at once, their folders go, and the accepted one becomes
  its route's identity. Only then does the sign-in go on with the person's own address and password.
- It stops after 90 refused in one sign-in, or two and a half minutes. At 1 in 20 accepted, 90 are all refused about 1
  time in 100. The sign-in then ends with Apple's words and a note that the anisette data was already reset.
- A server that fails two set-ups in a row is left out; six answers in a row from Apple that say neither yes nor no
  end the search, so an outage isn't met with a burst.

The sign-in window says that it is still trying and how many were refused, and Cancel stops it within a second. A new
identity made for any other reason, as after a second accepted code ([sign-in.md](sign-in.md)) or Reset Anisette Data,
goes the same way when Apple refuses it.

Only a refused identity that a saved account signs in with is kept. While that sign-in hasn't ended, the developer
service may still take it: it is left alone, and the search uses the other servers, also when the refused identity was
one of theirs. The first server is searched only when the sign-in had already come down to it, as no other can stand in
for it. With no other server to use, the sign-in ends there. One made since the accounts were last saved, as after Reset
Anisette Data, belongs to none of them and is thrown away like any other (`routes::in_use`). An identity the server asks
to set up again (-45061) keeps its file's age, as it is still the accounts' own.

A route's own identity is set up or replaced one at a time (`SET_UP` in `anisette_data.rs`), so a cancelled sign-in still making an identity can't
replace the one the next sign-in is using.

### Keeping the route that worked

`Routes::keep` makes the sign-in's route the active one, and only once the new account is saved (`save_sign_in` in
`crates/sidelight_store/src/store.rs`), after its app token and team list have loaded (`account_from_session` in
`account.rs`). A sign-in that fails later, can't be saved or is closed never replaces a working route. From then on,
new sign-ins start there, unless it is the original server, which is always tried last.

Each Apple ID keeps the route it signed in through (`GsaAccount::route` in `accounts.json`), which its installs and
refreshes use (`AnisetteData::new`), so a second Apple ID on another route changes nothing for the first. Accounts saved
by 1.4.3 and earlier have none: they use the active route, and are given it when another Apple ID signs in. A sign-in
used with another's set-up is ended by Apple, so `AccountStore::sign_in` gives an account and its route together, both
read when they are used.

1.4.3 and earlier know only the active route. Someone who goes back to one keeps every Apple ID signed in through that
route, and signs in again with the others.

### One machine identity per route

Each route needs its own anisette state, the machine identity Apple issued to this computer through that server
(`routes::apply`):

- The original route (the first built-in server with a Mac that is or was built in) keeps it in the data folder's `state.plist`,
  where Impactor kept it, so a sign-in brought over from Impactor keeps working.
- Every other route keeps its own in `anisette/<server>/<Mac>/state.plist` in the data folder, for example
  `anisette/ani.sidestore.zip/MacBookPro17-1-Mac-OS-X-27-2-1-26B131/`. On Windows the `:` before a port is a `-` there.

So trying a fallback never replaces the identity the saved sign-ins belong to, and a temporary outage can't sign the
user out.

### `sign-in-routes.json`

The active route and the lists live in `sign-in-routes.json` in the data folder (`~/.config/Sidelight/` on macOS,
or `$XDG_CONFIG_HOME/Sidelight/`; `%APPDATA%\Sidelight\` on Windows). The file is optional: if it is missing or
unreadable, the built-in lists are used, and so they are in place of a list that is empty or that an earlier version had
built in (`Routes::filled`), as no one chose those. The active route stays. Sidelight writes the file only when it keeps
a new route, and
when Reset Anisette Data runs while it exists, each time through a `.new` file that is then renamed.

```json
{
  "active": {
    "server": "https://ani.stikstore.app",
    "identity": {
      "client_info": "<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
      "user_agent": "akd/1.0 CFNetwork/3896.200.61 Darwin/27.2.0"
    }
  },
  "servers": [
    "https://mac-ani.jkcoxson.com",
    "https://ani.stikstore.app",
    "https://ani.iloader.app",
    "https://ani.sidestore.zip",
    "https://ani.npeg.us"
  ],
  "identities": [
    {
      "client_info": "<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
      "user_agent": "akd/1.0 CFNetwork/3896.200.61 Darwin/27.2.0"
    }
  ]
}
```

A maintainer can edit it to try a proven server sooner, add a server, or add an identity proven with
`sidelight-cli check sign-in` (below), without a new build. A `"shared"` list, when there is one, replaces the servers
that stand in for each other. With `"active": null` the first server and the first identity are the active route; sign-ins
still try the original server last. SideStore keeps a public list of anisette servers, `https://servers.sidestore.io/servers.json`,
a good place to find candidates.

## Reset Anisette Data

The button in Settings resets every route (`routes::reset`):

1. removes `state.plist` and the whole `anisette/` folder from the data folder, so every route's machine identity is
   deleted;
2. if `sign-in-routes.json` exists, writes the original route (the first built-in server with the built-in Mac) back in
   as the active one, even if the file's own list has moved that server down.

The next sign-in sets the computer up with Apple again, so Apple treats it as a new computer and asks for a code, and
saved accounts may need to sign in again.

When Apple's answers show a route's identity has gone bad, the sign-in resets that identity automatically
([sign-in.md](sign-in.md), "Automatic anisette reset"), unless saved accounts sign in with it; the button is the last
resort.

## The result log

Every sign-in step and developer-service call adds one JSON line to `results.log` in the data folder
(`crates/sidelight_core/src/results.rs`):

```
{"mac":"MacBookPro17,1 Mac OS X;27.2.1;26B131","outcome":"code needed","server":"mac-ani.jkcoxson.com","step":"password step","t":1796000000}
{"outcome":"ok","step":"sign-in","t":1796000056}
{"mac":"MacBookPro17,1 Mac OS X;27.2.1;26B131","outcome":"ok","server":"mac-ani.jkcoxson.com","step":"app token","t":1796000057}
{"outcome":"ok","step":"listTeams","t":1796000058}
{"outcome":"ok","step":"save account","t":1796000058}
{"outcome":"ok","step":"ios/listDevices","t":1796000060}
```

- `t`: the time, in seconds since 1970.
- `step`: `anisette` (a route's server failing during a sign-in, or while its data is fetched again for the developer
  service), `anisette reset` (a sign-in giving its route a new
  identity, with the reason as its outcome: `apple -22410`, `apple -45061` or `asked again after 2 codes`; or the
  Settings button: `in Settings`, then why if part of it failed), `identity search` (after -29004: `ok` once Apple accepts a new one), `password step`, `sign-in` (the sign-in's outcome at Apple), then what makes it an
  account: `app token` (one line for each try), `listTeams` and `save account`, then `keep route` when it came through a
  new route (if that couldn't be saved, refreshes still use the old one); or a developer-service endpoint's name
  (`ios/downloadTeamProvisioningProfile`, `bundleIds`).
- `server` and `mac`: the route, on `anisette`, `anisette reset` (not the button's), `password step`, `app token` and
  `keep route` lines. `mac` is the identity presented to Apple, not the user's computer.
- `outcome`: `ok`, `signed in`, `code needed`, `apple <code>` (Apple's error code), `apple <code> (http <status>)`
  (developer service), `http <status>`, `refused, HTTP 503`, `refused, -20970` (the Mac or the request turned away; after an accepted code, the sign-in), `code refused`, `sign-in expired`, `set-up, apple <code>` (Apple
  refused to set the computer up), `stopped in Sidelight` (cancelled by the user), `anisette server failed`, `not set up` (the server doesn't know the computer, or its set-up's
  file is gone), `no connection`, `not readable` (an answer, or the settings file, that isn't what it
  should be), `file error, <kind>`, or `error`.
- `by`: present only when the environment variable `SIDELIGHT_RESULTS_BY` is set, so lines added by a maintainer's
  checks (for example `SIDELIGHT_RESULTS_BY=check sidelight-cli account devices`) can be told apart from the app's own.

It never holds an email, password, token, team or device ID, device name, or Apple's message text: outcomes are codes,
and developer-service addresses are trimmed to the endpoint's name, without IDs or the query. Past about 400 KB it
keeps the last 2,000 lines. It is written only on the user's computer; Sidelight never reads it back and never sends it
anywhere. It is there so the user, or anyone the user shows it to, can see exactly what Apple answered and when.

## Health checks for maintainers

`sidelight-cli`, the command-line tool, has a `check` command for spotting Apple's changes early
(`apps/sidelight-cli/src/commands/check.rs`). Build it with:

```
cargo build --release -p sidelight-cli
```

Each check prints one tab-separated line per result, so it can be read by a script.

### `sidelight-cli check sign-in`

Runs Apple's first password step through each route with a fake address and a random password: no account is
needed, and Apple's answer shows whether it lets the computer in through that route.

```
sidelight-cli check sign-in --data /tmp/sidelight-check
```

`--data` must be a folder of its own, never Sidelight's data folder: the check sets up its own anisette identity there
for each route, and writes its own `results.log`. Routes come from that folder's `sign-in-routes.json`, or the built-in
lists when it has none. Each line reads `<server> <Mac> <verdict> <detail>`:

| Verdict | Meaning |
|---|---|
| `accepted` | Apple answered about the fake account (-20970, "Your account information was entered incorrectly", or -20209, locked): this route gets through |
| `refused` | Apple turned the route away (an HTTP status, a web page, or -20970 to no address at all as well): a sign-in would move on from it |
| `server failed` | the anisette server didn't give data |
| `apple <code>` | some other answer from Apple, worth reading; -29004 means every new identity tried was refused |
| `other` | anything else, with the error |

A machine identity refused with -29004 is replaced, as in a sign-in, and the detail says how many were: "after 2 refused
with -29004", with "the saved one refused" when the first of them had been accepted before.

`sidelight-cli check new-identity --data <folder>` looks for a new identity through every route at once, as a first
sign-in does, and prints `accepted` or `none`, the number tried, the seconds it took, and the server or the reason.

To try a single route, such as a new identity before it goes into `sign-in-routes.json`, give both `--server` and
`--mac` (the client info line and user agent joined by `||`):

```
sidelight-cli check sign-in --data /tmp/sidelight-check \
  --server https://mac-ani.jkcoxson.com \
  --mac '<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>||akd/1.0 CFNetwork/3896.200.61 Darwin/27.2.0'
```

`--email` sets the address. Without it each route gets a new random one, because Apple locks an address that has been
tried about a dozen times in an hour (-20209), even one that belongs to nobody. An `@example.com` address is no help
either: Apple answers it with -1 ("Unexpected response from IDMS Server"), which says nothing about the route.

### `sidelight-cli check routes`

```
sidelight-cli check routes --data ~/.config/Sidelight
```

Prints the routes as Sidelight would read them from a data folder, without changing anything: one `active` line, then a
`server` line for each server and a `mac` line for each identity.

### `sidelight-cli check profile`

```
sidelight-cli check profile --team <TEAM> --udid <UDID>
```

Checks that Apple still issues a profile and the device still takes it, with the saved sign-in (the selected account
in the data folder, which the app and `sidelight-cli account login` share). It registers an App ID named "Sidelight Check"
(`check.sidelight.<team>`) once per team and keeps it, asks Apple for that App ID's team provisioning profile, installs
the profile on the device (by cable or Wi-Fi), and removes the device's older profiles for that App ID. No app, data
or other profile on the device is touched. It prints `installed <expiry date> <n> old removed`, or
`failed <step> <reason>` where the step is `account`, `app id`, `profile`, `device`, `install` or `tidy`. On a free
account the App ID counts once towards Apple's limit of 10 a week. Its developer-service calls go into the app's own
result log, so run it with `SIDELIGHT_RESULTS_BY` set.

### The account lists

`sidelight-cli account certificates`, `sidelight-cli account devices` and `sidelight-cli account app-ids` (`--team` picks a team)
make read-only developer-service calls of the kind a refresh makes, with the saved sign-in. They show a change in the
developer service, or a sign-in that has run out (developer error 1100), before a refresh fails.

### When a check fails

Run `check sign-in` to see which routes still get through. If none do, try the identity lines other maintained
sideloaders use with `--server` and `--mac`. Once one is accepted, it can go into a user's `sign-in-routes.json` at
once, and into `routes.rs` for the next version.

## What Sidelight contacts

In the code, the only web clients Sidelight uses are the anisette client (`3rdparty/omnisette`), Apple's sign-in and
developer service and its list of systems (`sidelight_core::client`), the Tailscale helper's local address (`127.0.0.1` only), the Set up
download on Windows (`crates/sidelight_utils/src/device_service_setup.rs`), the update check and download
(`crates/sidelight_utils/src/self_update.rs`), the releases of apps followed from GitHub
(`crates/sidelight_utils/src/github_releases.rs`), the sources of apps followed from AltStore, SideStore or Feather
sources (`crates/sidelight_utils/src/app_sources.rs`) and setup for your own server (`apps/sidelight/src/enrollment.rs`
and `tv_sync.rs`). The [home server](server-worker.md) has three of its own: downloads from the addresses its owner gives it
(`apps/sidelight-server/src/sources/network.rs`), its health check (`apps/sidelight-server/src/main.rs`, itself only) and
its Tailscale helper's local address (`apps/sidelight-enroll/src/unix/tailnet.rs`). Devices are reached through `idevice`.

| Who | When | What it gets |
|---|---|---|
| Apple's sign-in service, `gsa.apple.com` | signing in, codes, app tokens, setting up the anisette identity | the Apple ID's email and an SRP proof of the password (the password itself is never sent), the codes, the anisette data and the Mac identity |
| Apple's developer service, `developerservices2.apple.com` | adding an account, installing, refreshing | requests about the user's own certificates, App IDs, registered devices (each device's ID) and profiles |
| Apple's list of its newest systems, `gdmf.apple.com` | only while Remind Me to Update My Devices is on (Settings, off by default): when a device connects, once a day at most | one request for the list Apple publishes for everyone, with nothing about the user or their devices; which versions fit which device is worked out on the computer |
| The anisette server the Apple ID signed in through, or another in the route list if it fails | signing in, and before developer-service calls when the data is over a minute old | a random identifier made on this computer, the anisette state Apple issued for it, Apple's provisioning messages during set-up, and, like any server, the computer's IP address; never the Apple ID, password, codes or tokens |
| The user's own iPhone or iPad | installing and refreshing | the app and its profile, by cable or Wi-Fi through Apple's device service, or through Tailscale when refreshing from anywhere |
| Tailscale's servers | only while "Refresh from anywhere" is on | the helper `sidelight-tailnet` (Tailscale's own `tsnet`) joins the user's own tailnet as a device of its own and talks only to Tailscale's coordination and relay servers; log upload is left out of the build (`ts_omit_logtail` in `build.sh`) and switched off at run time ([refresh-from-anywhere.md](refresh-from-anywhere.md)); while Install from your phone is on, the helper also serves that page on its tailnet address, to the user's own devices only ([install-from-your-phone.md](install-from-your-phone.md)) |
| Reminders, macOS only | only when "Also remind me in the Reminders app" is ticked | reminders written to a list called "Sidelight" in the Mac's Reminders; macOS's own iCloud sync carries them to the phone, and Sidelight sends nothing to iCloud itself |
| Apple's software catalogue (`swscan.apple.com`) and downloads (`swcdn.apple.com`), Windows only | only when the user presses Set up on the main page | two requests over https: the catalogue, then Apple Mobile Device Support (about 40 MB), which must be signed by Apple before it is installed ([windows-device-service.md](windows-device-service.md)) |
| GitHub's releases, `api.github.com` | at start and once a day (each hour until it answers) while Check for Updates is on (Settings, on by default) | one request for the newest release, named only "Sidelight"; when the user presses Update, that release's file for their computer from GitHub's download servers, kept only if its size and SHA-256 match GitHub's own record |
| GitHub's releases of followed apps, `api.github.com` | for each app installed from a GitHub page: when it's pasted, a minute after start and every 6 hours, and at Check Now | one request for the page's releases (`/repos/<owner>/<app>/releases`), named only "Sidelight"; then the chosen app file from GitHub's download servers, kept only if its SHA-256 matches GitHub's own record ([app-updates.md](app-updates.md)) |
| The website of a source the user pastes (AltStore, SideStore or Feather) | when it's pasted, and for each app followed from it a minute after start, every 6 hours and at Check Now | one request for the source's list over https, named only "Sidelight"; then the chosen app's file from the address the source gives, kept only if its SHA-256 matches the source's (when the source gives one) and it's the app the source lists ([app-updates.md](app-updates.md)) |
| The addresses a source gives for its apps' icons | only while that source's list is open in the box | one request per icon shown; icons are kept in memory while the list is open and never saved |
| Your own [home server](server-worker.md), at the HTTPS address you type | only while you use Set up iOS device or Sync Apple TV pairing in Settings | the owner token, which isn't saved; for an iPhone or iPad, the one-time code and the pairing connection; for an Apple TV, its device list is read, then a copy of the one pairing you confirm is sent |
| The addresses of the sources and apps you follow on the [home server](server-worker.md), from the server itself, never from the app on your computer | when you add one or press Check now, and as each is due after that | an ordinary download request, with nothing about you, your devices or your other apps. Signing and installing contact the same Apple addresses as the app does |
| GitHub | only when "Star on GitHub" is pressed | the page opens in the browser |
| Ko-fi (`ko-fi.com`) | only when "Support Sidelight" is pressed | the page opens in the browser |

Nothing else is contacted: there is no usage counting or crash reporting.

## Limits and known issues

- Only the password step makes Sidelight try the next route ("Moving on"). A change in the code step (such as
  October 2026's 403 on `/auth*`), the app token or the developer service still needs a new version.
- The built-in list has one identity. When Apple refuses that identity itself, every route is refused alike, and a new
  identity is needed in `sign-in-routes.json` or a new version. The list mainly covers servers that fail.
- A list someone changed in `sign-in-routes.json` replaces the built-in one, a later version's too. Reset Anisette Data
  keeps it; delete the file to go back to the built-in ones. When the built-in servers or Mac change, the former ones go
  in `SERVERS_BEFORE` and stay in `BUILT_IN_MACS` (`routes.rs`), so that files saved with them follow. The first server
  stays the first in the list even when it's gone, as its set-ups are in the data folder and the others' are not.
  A new sign-in then starts with the new Mac; a saved one keeps its own until its owner signs in again.
- Developer error 1100, "Your session has expired", is not handled automatically: the user signs in again.
- Installs and refreshes on the device are not in the result log; it covers sign-in and developer-service calls.
- The anisette client, inherited from omnisette, does not check TLS certificates on its requests to the anisette server
  and to Apple's provisioning addresses (`danger_accept_invalid_certs`, marked as a to-do in the code). Sign-in and
  developer-service requests go through `sidelight_core::client`, which trusts Apple's root certificate
  (`apple_root.der`).

## How it was tested

- Unit tests, `cargo test -p sidelight_core`, in `routes.rs`: `only_the_original_route_uses_the_data_folder`,
  `reset_starts_again_from_the_original_route` (with the original server moved down the list first) and
  `new_sign_ins_try_the_first_server_last`, `all_but_the_first_server_answer_for_each_other` and
  `a_list_once_built_in_follows_the_version`.
- A server down, silent or without the set-up, on a saved sign-in: `saved_sign_in` in `tests/apple_requests.rs`. Each
  test checks that the set-up is untouched. Updates from 1.4.3: `an_update_keeps_everyone_signed_in` in the store;
  an account and its route never mixed with another's: `a_sign_in_and_its_route_go_together`.
- `sidelight-cli check sign-in` through every built-in route, run repeatedly in December 2026. Apple accepted the routes
  through `mac-ani.jkcoxson.com`, `ani.stikstore.app` and `ani.iloader.app` at its first step; `ani.sidestore.zip`
  and `ani.npeg.us` answered but failed to give anisette data (`server failed`), which a sign-in passes over in the
  same way. On 27 December those two gave it, and Apple was reached with it. A second Mac, `<Mac17,5> <Mac OS X;27.2.1;26B131>`, was also accepted through the first server.
- `sidelight-cli check profile` on an iPad: afterwards the device held exactly one test profile, and every other profile
  on it was still in place.
- The result log in real installs on macOS: the developer-service calls added only endpoint names, outcomes and times.

## Code map

- `crates/sidelight_core/src/routes.rs`: `Route`, `Identity`, `Routes` (`load`, `active`, `candidates`, `remember`,
  `keep`, called by `save_sign_in` in `crates/sidelight_store/src/store.rs`), `apply`, `reset`, tests.
- `crates/sidelight_core/src/results.rs`: `record`, `outcome`, `endpoint`.
- `crates/sidelight_core/src/auth/anisette_data.rs`: `with_route`, `first_answering`, `current`.
- `crates/sidelight_core/src/auth/account/login.rs`: moving on after `Error::SignInRefused`, the result-log lines for the
  password step and the whole sign-in.
- `crates/sidelight_core/src/developer/session.rs`: a result-log line for every developer-service call.
- `3rdparty/omnisette/src/lib.rs`, `3rdparty/omnisette/src/remote_anisette_v3.rs`: the server and identity a route
  sets (`set_anisette_url_v3`, `set_client_identity`).
- `apps/sidelight/src/screen/settings.rs`: Reset Anisette Data.
- `apps/sidelight-cli/src/commands/check.rs`: `check sign-in`, `check routes`, `check profile`.
- What Sidelight contacts: `crates/sidelight_utils/src/device_service_setup.rs`,
  `crates/sidelight_utils/src/self_update.rs`, `crates/sidelight_utils/src/github_releases.rs`,
  `apps/sidelight/src/remote/tailnet.rs`, `tools/sidelight-tailnet/main.go`, `apps/sidelight/src/reminders.rs`,
  `apps/sidelight/src/screen/general.rs`.
