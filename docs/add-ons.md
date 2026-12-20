# Add-ons

Many apps carry small extra parts inside them: a widget, a share button, a keyboard, a Siri shortcut. Apple calls them
extensions and keeps them in the app's `PlugIns` folder; Sidelight calls them add-ons. An app may also carry an Apple
Watch version of itself in its `Watch` folder; the list shows it too, as one more add-on marked Apple Watch. With a free Apple ID every
add-on takes one of the 10 App IDs a week (see [Limits of a free Apple ID](troubleshooting.md#limits-of-a-free-apple-id)),
so an app with five add-ons uses six. Sidelight lets you choose which add-ons go onto the device, and leave the rest out.

## Using it

Choose an app, then "More options". An app that has add-ons shows an Add-ons list at the top of the right-hand column,
with a tick box for each one and the kind it is (Widget, Share, Keyboard and so on). Everything is ticked, so nothing
changes unless you change it.

- Untick an add-on to leave it out. It isn't registered with Apple, so it takes no App ID, and it isn't put on the device.
  Unticking an app's Apple Watch app leaves out the whole Watch app, with the widgets inside it, so nothing goes to a
  watch. Sidelight doesn't install apps on a watch itself: this only decides whether the Watch part of an iPhone app is
  carried along.
- "Remove All" unticks every add-on; the button then reads "Keep All".
- The list is greyed out when Signing is "Leave as it is", because nothing is changed then.
- An app with no add-ons shows no list.

Sidelight remembers the choice for each app. The next time you open the same app, the same add-ons are unticked, and
Auto Refresh and updates of an app you follow on GitHub keep them out too. Tick one again and install to bring it back.

An add-on that is left out is gone from the installed copy, so what it did stops: no widget on the Home Screen, no
keyboard in the list. The app itself still opens. Installing again with the add-on ticked puts it back.

## Add-ons and "Only Register Main Bundle"

They are different things. "Only Register Main Bundle" (under Advanced) keeps every add-on but gives them all the app's
own profile, so they may stop working. Leaving an add-on out removes it completely and saves its App ID. Use
the list when you know which add-ons you don't need.

A Watch app's own widgets are registered and signed with it, each with an App ID, so leaving the Watch app out saves
those too.

Add-ons you add yourself as tweaks (an `.appex` in the Tweaks list) are copied in after the chosen add-ons are removed,
so a tweak's add-on is never left out by this list.

## Command line

```sh
sidelight-cli sign --package App.ipa --apple-id --register-and-install --remove-addon Widget --remove-addon Share
sidelight-cli sign --package App.ipa --apple-id --register-and-install --remove-all-addons
```

`--remove-addon` takes an add-on's folder name, with or without `.appex` (a Watch app as `Watch/<name>.app`), and can be
given more than once. `--remove-watch-app` leaves out every Apple Watch app, and `--remove-all-addons` leaves out
everything in the list. The command line doesn't keep a choice between runs.

## How it works

- `Package` lists the add-ons straight from the .ipa's file list (each `PlugIns/<name>.appex` and each
  `Watch/<name>.app`), reading each one's `Info.plist` for its name and kind, so nothing is unpacked to show the list.
- The names left out are in `SignerOptions.removed_addons`. `modify_bundle` deletes those folders before anything is
  registered or signed (`crates/sidelight_utils/src/addons.rs`), so they get no App ID, profile or signature. A link is
  never followed, and only a plain `.appex` name in `PlugIns` or a plain `.app` name in `Watch` counts.
- The choice is kept in `addon_choices.json` in the data folder, per app (by its bundle ID as it came), with the ID it
  has on the device. Apps followed on GitHub keep it with their other options, and Auto Refresh renews the copy Sidelight
  already kept, which has the add-ons out.
- [Updates in seconds](fast-update.md) removes a folder that is no longer in the app, so a left-out add-on goes from the
  device on the next update.

## Tests

`crates/sidelight_utils/src/addons.rs` tests the removal, the links and the kept choices; `package.rs` tests reading the
list from a zip; `signer.rs` tests that `modify_bundle` leaves a chosen add-on, or a Watch app with the extensions inside it, out of the
signed parts. A Watch app that is kept was not tried on a real watch.
