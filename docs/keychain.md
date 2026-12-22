# Keeping an app's keychain when installing over it

iOS apps keep small secrets in the keychain: sign-in tokens and, for some games, the key that unlocks their save files.
An app can read only the keychain items in the access groups its signature lists, and sideloading tools choose those
groups in different ways. An app installed over a copy another tool installed with the same Apple ID keeps its files,
but if the new signature lists different groups, it can no longer see its keychain items. A game that keeps its save
key there then starts a new game, and the new game saves over the old progress. Sidelight reads how the installed copy
was signed and signs the new copy with the same groups.

## Using it

There is nothing to switch on. When installing with an Apple ID to an iPhone or iPad on the cable or Wi-Fi, Sidelight
first looks for a copy of the app already on the device:

- No copy there: it installs as usual.
- A copy signed by the same team (the same Apple ID): it installs as usual, signing the new copy with that copy's
  keychain groups. With `RUST_LOG=info` the log shows `Keeping the installed copy's keychain groups: [...]`.
- A copy signed by another team: a dialog titled "Installed with another Apple ID" names the other team and explains
  that the app will keep its files but not what it kept in the keychain. Continue installs anyway; Cancel goes back
  to the app, with nothing installed. To keep the data, install with the Apple ID used before.

sidelight-cli (`sign --apple-id --register-and-install`) and Auto Refresh can't ask, so in that last case they log a
warning and continue.

## How it works

### Keychain access groups

- An app's signature carries a `keychain-access-groups` list. The app can read items only in those groups, and a new
  item goes into the first group unless the app names another.
- Each group starts with a team ID. The provisioning profile Apple issues lists `TEAM.*`, which lets a signature claim
  any group of that team, but no group of another team.
- `TEAM.*` inside a signature is a group with that literal name, not a wildcard: an app signed with it doesn't see the
  team's other groups (steps 2 and 3 of the test below show this).

### The default groups

`merge_entitlements` (`crates/sidelight_core/src/utils/mod.rs`, called through `MobileProvision::merge_entitlements` in
`crates/sidelight_core/src/utils/provision.rs`) builds the list:

- If the app's binary lists keychain groups: those groups, with their team ID swapped for the signing team's.
- If the binary has entitlements but no groups: the profile's `TEAM.*`, with `*` replaced by the bundle ID.
- If the binary has no entitlements at all: the merge fails silently and the profile's list is used unchanged (`TEAM.*`
  and `com.apple.token`).

Another tool may sign the same app with different groups. Items the app made under that tool sit in groups the new
signature doesn't list. They aren't deleted, only hidden: signing the app with the old groups again brings them back.

### The fix

1. `Device::installed_keychain` (`crates/sidelight_utils/src/device.rs`) asks `installation_proxy` for the installed copy's
   `Entitlements` and reads `com.apple.developer.team-identifier` and `keychain-access-groups`. This works over the
   cable and over Wi-Fi.
2. `Signer::keep_installed_keychain` (`crates/sidelight_utils/src/signer.rs`) compares that team with the signing team:
   - same team, or none reported: it keeps the groups for signing;
   - another team: it returns that team, and the caller shows the dialog or logs the warning;
   - no copy installed, or no way to reach the device: nothing changes. A failed read logs
     `Couldn't read the installed copy's keychain groups` and signing continues with the default groups.
3. In `sign_single_bundle`, after the usual merge, `MobileProvision::keep_keychain_groups` puts the installed copy's
   groups first, keeping only those of the signing team, and adds the merge's own groups after them. The app reads its
   old items, and new items keep going into the same group as before. The merge's groups stay in the list, so items
   written under the default groups stay visible too.

The check runs after `modify_bundle`, so a custom bundle ID is the one looked up, and before `register_bundle` and
`sign_bundle`.

Nothing can be done for a copy from another team. Keychain groups belong to a team, and a profile from one team can't
allow another team's groups, so no signature made with a different Apple ID reaches those items. The dialog reuses the
confirmation window of the certificate-reset prompt (`certificate_reset::request_confirmation`), which takes a
title of its own.

### Where it runs

- Sidelight's window: `run_installation` in `apps/sidelight/src/install.rs`, for Apple ID signing.
- sidelight-cli: `apps/sidelight-cli/src/commands/sign.rs`, with `--apple-id` and a device.
- Auto Refresh: `sign_again` in `apps/sidelight/src/refresh.rs`, when a refresh signs the app again.

## Limits and known issues

- The keychain of a copy from another Apple ID can't be reached. The dialog only warns.
- An app already installed over another tool's copy with the default groups has made a second item in its new group.
  With the groups kept it can see both, and a lookup for a single item may return the newer one. Keeping the groups
  from the first install over the other tool's copy means no second item is made.
- Only the main app's signature gets the kept groups. App extensions are signed with the default groups.
- With "Only Register Main Bundle" and a custom entitlements file, the file replaces the entitlements, kept groups
  included.
- Ad hoc signing and installs without signing don't use it, and the device has to be reachable when the app is signed.
- The "another Apple ID" dialog hasn't been tried on a device, as that needs a second team. It uses the same lookup as
  the same-team case.

## How it was tested

A small test app reads a keychain item with a fixed label at launch, makes one if there is none, and writes the result
to a file in its Documents folder. Each copy was signed with sidelight-cli to a file and installed with Apple's `devicectl`
on an iPad Air (iOS 27.2.1). `TEAM` stands for the signing team's ID; A and B are the two items.

| Step | Signed with | Groups in the signature | Result |
|---|---|---|---|
| 1 | an imitation of another tool (its binary lists `ABCDEFGHIJ.com.example.othertool`) | `TEAM.com.example.othertool` | new item A |
| 2 | the default groups (the test app's binary carries no entitlements) | `TEAM.*`, `com.apple.token` | A not found; new item B in `TEAM.*` |
| 3 | the imitation again | `TEAM.com.example.othertool` | A found: it was only hidden |
| 4 | Sidelight, over step 3's copy (it read `TEAM.com.example.othertool` from the iPad) | `TEAM.com.example.othertool`, `TEAM.*`, `com.apple.token` | sees A and B |
| 5 | the default groups again, as a control | `TEAM.*`, `com.apple.token` | sees only B |

Steps 4 and 5 used a version of the test app that lists every item it can see (`kSecMatchLimitAll`). With one item
visible in each group, a lookup for a single item returned B, which is the second limit above. The installed copy's
groups were read back from `installation_proxy` both on the cable and over Wi-Fi.

## Code map

- `crates/sidelight_utils/src/device.rs`: `Device::installed_keychain`.
- `crates/sidelight_utils/src/signer.rs`: `Signer::keep_installed_keychain`, its use in `sign_single_bundle`.
- `crates/sidelight_core/src/utils/provision.rs`: `MobileProvision::keep_keychain_groups`.
- `crates/sidelight_core/src/utils/mod.rs`: `merge_entitlements` (the default groups).
- `apps/sidelight/src/install.rs`: the check and the dialog in `run_installation`.
- `apps/sidelight/src/certificate_reset.rs`: the confirmation window, with a title per question.
- `apps/sidelight-cli/src/commands/sign.rs`, `apps/sidelight/src/refresh.rs`: the warning-only callers.
