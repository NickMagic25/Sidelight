# Apple ID sign-in

Sidelight signs in to Apple the way a Mac's own sign-in service does, helped by an anisette server that supplies the
machine data Apple expects from a real Apple computer. Since October 2026 Apple's verification-code step refuses the
old Mac that the default anisette server describes, so the code never arrives or the code box keeps coming back, and
accounts that only get codes by text message can't sign in at all. Sidelight presents a current Mac instead. Its code
step asks again with Apple's reason when a code is wrong, mistyped or late, reads text-message requests the way Apple
actually answers them, and never quits the app silently or gets stuck on "Logging in...".

## Using it

1. In Settings, press Add Account.
2. Type the Apple ID's email and password and press Next. The button reads "Logging in..." while Apple answers.
3. If Apple asks for a code, the Two-Factor Authentication screen opens: "Enter the verification code sent to your
   device:". Type the code and press Verify. Spaces and dashes don't matter, so "123 456" as shown on an iPhone works,
   and so does a pasted code.
4. If no code arrives, "Didn't get a code?" lists a "Send via SMS" button for each trusted number Apple gives (with its
   last two digits). After one is pressed the screen reads "Enter the verification code sent to your phone:".
5. If Apple refuses a code or a text, its reason appears in red under the code box. Type the code again, or ask for a
   text to another number. The sign-in carries on; there is no need to start again.
6. If the sign-in cannot continue (see "The code step" below), the window goes back to the first screen with the
   reason in red. Type the password again and press Next to start a new one.

If Apple accepts a second code and still asks for a new one, it is not recognising this computer. Sidelight then gives
the computer new anisette data and asks for one more code: "Apple didn't recognise this computer, so Sidelight
gave it new Anisette data. Type the new code Apple sends." If that fails too, the sign-in ends with "Apple
accepted the code but keeps asking for a new one, so it isn't recognising this computer, even with new Anisette data.
Try again later." Reset Anisette Data in Settings, under Troubleshooting, stays as a last resort.

The command-line tool signs in the same way:

```
sidelight-cli account login -u name@example.com
```

It prints Apple's reason before each repeated prompt. At the code prompt, typing `sms` asks for a text (with a choice of
number when the account has several), and ending the input (Ctrl-D) cancels the sign-in.

## How it works

### The Mac Apple sees

Apple's sign-in service (GrandSlam, `gsa.apple.com`) expects each request to carry anisette data (one-time machine
data made by Apple's own code) and an `X-MMe-Client-Info` line naming the computer's model, its system and the program
signing in. Sidelight gets anisette data from a remote server over SideStore's anisette v3 protocol
(`3rdparty/omnisette/src/remote_anisette_v3.rs`). The server also reports the Mac it emulates (`/v3/client_info`),
which a client can pass straight to Apple.

The sign-in window fetches the anisette data while you type your details, through the first route to try
(`AnisetteData::ahead`, `fetch_ahead` in `login_window.rs`), so Next goes straight to Apple instead of waiting about a
second for the server. Data over 30 seconds old isn't used. If that fetch failed while Next was waiting for it, the
sign-in goes on from the next route; a failure while you were only typing is forgotten. Next pressed while the fetch is
still coming waits for it, so a first sign-in never sets the computer up twice. After Next the email and password stay
in their boxes, greyed out, until Apple answers; the window's copy of the password is cleared then.

The original server, `mac-ani.jkcoxson.com`, still reports `<MacBookPro13,3> <Mac OS X;10.12.6;16G29>` (December
2026), an old MacBook Pro on macOS 10.12.6. From October 2026 Apple answers HTTP 403 to that Mac on the code
endpoints (`gsa.apple.com/auth*`). The password step can still pass, which is why the failure showed only at the code.

`AnisetteClient::new` checks the reported line with `is_refused_mac`: a system written `macOS` (any version) or
`Mac OS X` older than 11 is replaced by a current Mac, defined in `3rdparty/omnisette/src/lib.rs`:

```
X-MMe-Client-Info: <MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>
User-Agent:        akd/1.0 CFNetwork/3896.200.61 Darwin/27.2.0
```

This is the identity iloader moved to in nab138/iloader@f4a605d. The same identity and user agent are used when the
anisette server sets the computer up with Apple (`provision_steps`), so the machine Apple registers is the same Mac
that signs in. The address lookup before that set-up (`GsService2/lookup`) keeps its own fixed line,
`LOOKUP_CLIENT_INFO` in `remote_anisette_v3.rs` (`macOS;13.1`), which Apple still accepted in December 2026.

The system has to be written `Mac OS X`. Apple's first password step (SRP init at `gsa.apple.com/grandslam/GsService2`)
answers every `macOS` line tried with a 503 web page, whatever the version. Measured in December 2026 with a fake
account, the `mac-ani.jkcoxson.com` server and the user agent above:

| `X-MMe-Client-Info` | SRP init |
|---|---|
| `<MacBookPro13,2> <macOS;13.1;22C65>` | 503 |
| `<MacBookPro18,3> <macOS;26.6;25F84>` | 503 |
| `<MacBookPro17,1> <macOS;27.2.1;26B131>` | 503 |
| `<MacBookPro17,1> <Mac OS X;26.6;25F84>` | 200, -20970 to every address: turned away |
| `<MacBookPro17,1> <Mac OS X;27.2.1;26B131>` | 200, -20970 |
| `<MacBookPro13,3> <Mac OS X;10.12.6;16G29>` | 200, -20970; on 26 December often 503 |

-20970 is "Your account information was entered incorrectly": Apple accepted the request and rejected the fake
account's details. The old Mac can get through this step too, and then fails at the code endpoints.

Version 26.6 is turned away with that same answer, whoever asks. On 23 December 2026 Apple gave it for a real account's
address, which it knew at once from a Mac on 27.2.1; by 21:29 GMT that day it treated the two versions alike again, and on
26 December 26.6 was turned away once more, as was 26.2.2 (measured then without a real account). Why is unknown. A made-up
address can't show this. Sending no address can: a Mac Apple accepts gets -80002, one it turns away still gets -20970.

Since that evening Apple also gives this answer to everyone when the request names no app
([apple-changes.md](apple-changes.md), "A request that names no app").

The user agent travels with the anisette data. `AnisetteData::with_route`
(`crates/sidelight_core/src/auth/anisette_data.rs`) takes it out of the provider's headers into
`AnisetteData::user_agent`, and it is sent with the password step (`login.rs`), the app token (`token.rs`) and every
code request (`code_headers` in `two_factor_auth.rs`). A fixed string, `akd/1.0 CFNetwork/978.0.7 Darwin/18.7.0`, is
used only for a provider that gives no user agent.

Sidelight's own sign-in always passes an identity from its list of routes (`crates/sidelight_core/src/routes.rs`, see
[apple-changes.md](apple-changes.md)), and the built-in identity there is this same Mac. So whatever Mac a server
reports is no longer used, and `is_refused_mac` stays as the safeguard for any caller of omnisette that passes no
identity. A computer set up under the old identity needs no reset: its saved anisette state keeps working.

### The code step

The whole sign-in is one loop in `Account::login_with_anisette` (`crates/sidelight_core/src/auth/account/login.rs`). Each
time it needs a code it calls the caller's prompt with a `TwoFactorRequest`: the method (`Device` or `Sms`), the trusted
phone numbers, and `error`, the reason the code is asked for again. The app shows `error` in red on the code screen
(`AskCode` in `login_window.rs`); sidelight-cli prints it as a warning.

| What happens | What Sidelight does |
|---|---|
| Apple refuses a code, the code is mistyped or late, or the connection to Apple or the Anisette server drops | asks again with the reason, up to eight times; the ninth refusal ends the sign-in |
| Apple answers -20209 (the Apple ID is locked) | ends at once, without asking again or trying another route: "Apple has locked this Apple ID after too many sign-in attempts. ..." (`Error::account_locked`, `code_refused` in `two_factor_auth.rs`); the same at the password step |
| Apple can't push the code to the account's devices | shows the code box with "Use Send via SMS instead." if Apple lists phone numbers; ends the sign-in if it lists none |
| The connection drops as a text is asked for, and no phone number is known | ends: "Apple's sign-in service couldn't be reached. ...", as the code screen would have nothing to offer |
| A code check answers HTTP 401 or 403 | ends: "The sign-in has expired. Sign in again for a new code." (`Error::SignInExpired`) |
| Apple accepts a code but asks for a new one | asks again: "Apple accepted the code but asked for a new one. Type the next code it sends." |
| The same happens after a second accepted code | resets that route's anisette data once, or moves to another server if saved accounts use it (below), and asks for a new code: more codes alone won't change Apple's view of the computer |
| It happens again after that reset | ends: "... even with new Anisette data. Try again later." |
| Apple accepts the code, then the sign-in after it meets a server error, a web page or a dropped connection | tries twice more, 1 and 3 seconds apart; then ends: "Apple accepted the code, then refused the sign-in (HTTP 503). Try again in a few minutes." (`Error::RefusedAfterCode`; the brackets may also say "a web page", "not readable" or "no connection"). Any other HTTP status, such as 429, is Apple's decision and ends it at once. It never moves to another route, as the code belongs to this one's identity |
| Apple accepts the code, then says the email or password is wrong (-20970, -22406 or -20101) | ends at once, with the same words and the number in the brackets: both were right a moment ago, so it's the sign-in Apple refuses |
| The user presses Cancel | ends |

Before any code, a server error or a web page in place of Apple's answer to the password is tried again too, then
through one other route ([apple-changes.md](apple-changes.md), "Moving on"). If that answer fails there too, the
sign-in ends, and the app says: "Apple's sign-in service failed (HTTP 503). Try again in a few minutes." A connection
that drops there ends the sign-in at once, as Apple may already have judged the password: "Apple's sign-in service
couldn't be reached. Check the internet connection and try again."

When it is the anisette server that can't be reached, or that drops the connection at every try, the app says:
"Sidelight couldn't reach an Anisette server, which signing in needs. Check the internet connection and try again." At
the start that is about the last route tried, later about this sign-in's own. A new computer's set-up asks Apple too, so
`Said::of` tells the two apart by the address that failed. When every server is reached but fails, it says: "The Anisette
servers aren't working properly just now, and signing in needs one. Try again in a few minutes."

### Every failure has words

`Said::of` (`crates/sidelight_core/src/auth/said.rs`) gives an error at any step its sentence, naming every kind of
anisette error, so a new kind doesn't compile without one; `after_sign_in` does it for the steps after an accepted
sign-in. A code of Apple's that comes with a server error counts only when it's a known decision (`decided`): any other
may be a fault of its own, and is asked again. A code of Apple's with no sentence of its own is shown with
Apple's words and its number, or as "Apple can't sign you in right now (-36607). Try again later." when Apple gives no
words. `every_failure` in `tests/apple_requests.rs` signs in with each step failing in each way (a 503, a web page,
nothing, a dropped connection and Apple's codes) and keeps what is said and how often Apple was asked, in
`tests/fixtures/apple-requests/every-failure-*.txt`. A set-up's failures are in `remote_anisette_v3.rs`, `every_failure`.

### After the sign-in

An accepted sign-in becomes an account in three more steps, each with its line in the result log: Xcode's token
(`DeveloperSession::using_account`), the team list (`account_from_session`) and the settings file
(`AccountStore::save_sign_in`). The token and the teams are tried twice more after a passing fault
(`asked_again` in `lib.rs`), so one bad answer doesn't lose the sign-in and its code. Anything else returns the
window to its first screen with the reason, Apple's own words beside its code; it closes only once the account is saved.

`Failed` (in `login_window.rs`) always returns the window to the first screen, where Next starts a new sign-in, so an
error never leaves the code screen open with nothing waiting for its input.

### Automatic anisette reset

Some of Apple's answers mean the computer's anisette data (the machine identity a sign-in presents, one per route:
[apple-changes.md](apple-changes.md)) has gone bad, and only a new identity fixes them. Sidelight makes one automatically, at
most once in a sign-in, when (-29004 has its own rule, below):

- Apple answers the password step with -22410, "This action could not be completed. Try again." (other sideloading
  tools report that resetting anisette data fixes it), or -45061 (the identity hasn't been set up with Apple);
- Apple accepts a second code and still asks for a new one.

Apple also refuses some new machine identities outright, with -29004: then Sidelight tries others, several at once and
up to 90 in a sign-in, until Apple accepts one ([apple-changes.md](apple-changes.md), "A refused machine identity").

Only the route in use loses its identity (`routes::forget`): its `state.plist`, in the data folder for the original
route or in `anisette/<server>/<Mac>/` for any other. A new one is made through the same route, the password step runs
again, and Apple usually asks for a code, as for a new computer. The result log gets an `anisette reset` line with
the reason. If Apple answers the same way after the reset, the sign-in ends with Apple's words and a note that the reset
was already done. Signing in is the only time it happens: Auto Refresh and refresh from anywhere never reset anything.
Settings' Reset Anisette Data still resets every route.

The identity belongs to the computer, not to one Apple ID: other Apple IDs saved in Sidelight may use the same one, and
a reset would end their sign-ins. So one that saved accounts sign in with is left alone (`Tries::kept`), and the sign-in
goes on through the next route; with no other, it ends saying so, and Reset Anisette Data is the way on.

### Text messages

`send_sms_2fa_to_devices` asks Apple to text a code, and `sms_answer` (`two_factor_auth.rs`) reads the answer:

| Apple's answer | Read as |
|---|---|
| HTTP 2xx | sent |
| HTTP 412 with Apple's open SMS challenge | sent; the code is checked against the phone the open challenge names |
| The same, when Apple lists numbers and the one asked for isn't among them | not sent: "Apple can't text that number. Choose another." |
| Error -22979 or -22981, or `tooManyCodesSent` | not sent again, but the last code still works: the SMS code box opens with Apple's message |
| `securityCodeLocked`, `securityCodeCooldown` or `tooManyCodesValidated` | not sent: "Apple has paused codes for this account after too many tries." |
| Any other error, such as -28248 | not sent, with Apple's own message |
| Anything else, a web page included | not sent: "Apple didn't send the text (HTTP n)." |

When a text is not sent, the code box Sidelight came from opens again with the reason, and with Apple's list of numbers
if the answer carried one.

Apple often answers 412 with the open challenge even though it has sent the text (the same is reported in iloader
issues 319, 818 and 1109), so a client that treats any non-2xx answer as a failure reports "Failed to send SMS 2FA"
while the text arrives. Ending the sign-in on -22979 ("Too many verification codes have been sent") is worse: signing
in again asks for yet another code, the loop most reports describe.

Accounts that only receive codes by text get Apple's `secondaryAuth` answer. Sidelight texts the first listed number at
once; if Apple doesn't send, the SMS code box opens with the reason and the number buttons.

Smaller points on the same path:
- Any `TrustedPhoneNumber` field may be missing, so each one is optional. If they were read all or nothing, one
  malformed entry would hide every Send via SMS button.
- `GET /auth` normally answers 201, which doesn't mean a text has been sent, and its list of phone numbers may be
  empty.
- `digits` sends only the code's digits, full-width ones converted, so "123 456", "123-456" and "１２３ ４５６" all
  send `123456`. Apple refuses a code sent with the space.

### No silent quits

Release builds stop the whole app on any panic (`panic = "abort"` in `Cargo.toml`), with no message. So where the
sign-in reads data from outside the app (the anisette server's answers, Apple's provisioning answers, `check_error`
and `parse_response`, the SRP values, `decrypt_spd`, the app token, the account name, header values built from
Apple's data, and a saved `state.plist`), it returns an error that the window shows rather than calling `unwrap` or
`panic!`.

One case is easy to hit: anisette data is fetched again when it is over a minute old, so a sign-in that spends more
than a minute on the code screen fetches it again, and a panic there would quit the app whenever the anisette server
failed at that moment. `AnisetteData::current` refreshes the data for both the account and the developer
service, and a failure is an ordinary error. A `state.plist` whose identifier is damaged reads as no state, so the
computer is set up again from scratch. One that can't be read just now is an ordinary error too and stays as it is: a
new identity in its place would end every sign-in made under it. If the system clock has gone backwards, the data is
treated as needing a refresh.

### No endless "Logging in..."

An anisette set-up loop that skips empty reads with `continue` spins indefinitely once the server closes the
connection, and a request with no time limit can wait indefinitely. So a closed connection is an error ("The anisette
server hung up during setup"), and every request has limits:

| Requests | Connect | Total |
|---|---|---|
| Apple's sign-in, codes and developer service (`sidelight_core::client`) | 30 s | 120 s each |
| The anisette server, and Apple's provisioning addresses during set-up (`make_reqwest`) | 20 s | 60 s each; 20 s for the server's client info, a sign-in's first question to it |
| The anisette set-up as a whole (`AnisetteClient::provision`) | | 60 s |

A bad answer from the anisette server (a gateway's 502 in plain text, a server error, a connection dropped before the
answer) is asked again up to 3 times, 1 s then 2 s apart, but only within 10 s of the first try (`server_json`), so one
question takes about 71 s at worst and a server slow to fail (a 522 after 15 s) is left at once. A server that can't be
reached, a 429 and any other refusal are final at once. A set-up the server fails partway (its session not opened or
quiet for 20 s, dropped, or a bad message) starts again inside its minute. When Apple itself is busy during it (a server
error or a web page), it starts again once, with the same serial number; Apple's own refusals are final, so an outage at
Apple isn't met with a burst of set-ups.

### The password scheme

Apple chooses how the password enters the SRP exchange and names it in its first answer (`sp`). With `s2k` the
password's SHA-256 hash goes into PBKDF2 as bytes; with `s2k_fo` it goes in as hex text. Using the bytes for both
gives a wrong proof for an account Apple puts on `s2k_fo`, and Apple answers "incorrect password" to the right
password. `password_step` follows `sp`, as pyicloud and isideload do. Sidelight accepts
Apple's round count only between 1 and 1,000,000.

## Limits and known issues

- The current-Mac identity is fixed in the code. When Apple refuses it, a new identity is needed, either added to
  `sign-in-routes.json` or in a new version ([apple-changes.md](apple-changes.md)).
- Accounts protected by security keys can't sign in.
- Apple's `hsc 434` (a request to resync the anisette data) is not handled; Reset Anisette Data is the workaround.
- If Apple refuses the push to the account's devices and lists no phone numbers, the sign-in ends.
- The `s2k_fo` handling matches other clients (pyicloud, isideload) but has not been confirmed with an account Apple
  puts on that scheme.

## How it was tested

- Unit tests, `cargo test -p sidelight_core`: `sms_answers` (a 412 with an open challenge for the listed number and for
  another of the account's numbers, a number Apple doesn't list, a locked code, -22979, -28248, a 503 web page) and
  `codes` (spaces, dashes, full-width digits, an empty code, 401 as an expired sign-in), both in `two_factor_auth.rs`.
- Apple's first password step with a fake account, for each identity line in the table above (December 2026).
- Real sign-ins with only the identity fix: on macOS (Apple silicon) the trusted-device code arrived within
  seconds and the teams loaded; on macOS again after Reset Anisette Data, so that Apple asked for a code, Send via SMS
  brought the text almost at once and the code was accepted; on Windows 11 the teams loaded without a code, through a
  computer set up under the old identity.
- A real sign-in on macOS with every change on this page, after Apple had expired the saved session.

## Code map

- `3rdparty/omnisette/src/lib.rs`: `CURRENT_MAC_CLIENT_INFO`, `CURRENT_MAC_USER_AGENT`, `set_client_identity`.
- `3rdparty/omnisette/src/remote_anisette_v3.rs`: `is_refused_mac`, `AnisetteClient::new`, `get_headers`,
  `provision` and `provision_steps`, the anisette server's time limits.
- `crates/sidelight_core/src/auth/anisette_data.rs`: `AnisetteData` with its user agent and route, `current`,
  `first_answering`.
- `crates/sidelight_core/src/auth/account/login.rs`: `login`, `login_with_anisette` (the code loop), `STALE_ANISETTE` and
  `fresh_anisette` (the automatic reset), `let_in` and `another_identity` (Apple turning this computer away), `text_code`,
  `login_email_pass` and `password_step` (the password step, `s2k_fo`).
- `crates/sidelight_core/src/auth/account/two_factor_auth.rs`: `SmsSent`, `sms_answer`, `digits`, `expired`,
  `verify_2fa`, `verify_sms_2fa`, `code_headers`, tests.
- `crates/sidelight_core/src/auth/account/token.rs`: the app token, with the identity's user agent.
- `crates/sidelight_core/src/auth/mod.rs`: `TwoFactorRequest`, `TrustedPhoneNumber`.
- `crates/sidelight_core/src/auth/said.rs`: `Said`, every message a failed step shows, in English for sidelight-cli
  and the log.
- `crates/sidelight_core/src/lib.rs`: `Error::TwoFactor`, `Error::SignInExpired`, `Error::SignInRefused`,
  `Error::StillRefused`, `client()`.
- `apps/sidelight/src/screen/plain_error.rs`: `said` and `sign_in_error`, the same sentences in the app's language
  (the `login_*` lines of `locales/`; a test checks the English matches `said.rs` word for word); `Refusal`, for an Apple
  ID Apple calls wrong and a version it turns away, whose words change when a newer Sidelight is out.
- `apps/sidelight/src/screen/windows/login_window.rs`: the sign-in window, `AskCode`, `Failed`;
  `BodySized` makes the window taller while a long message needs it, so Cancel and Next always stay in view.
- `apps/sidelight-cli/src/commands/account.rs`: `sidelight-cli account login`.
