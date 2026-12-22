# Your own certificate

If you have your own signing certificate (a `.p12` file and its password) and a profile made for it (a
`.mobileprovision` file), Sidelight can install apps with them instead of an Apple ID. It works on an iPhone, iPad,
Apple TV or This Mac. There's no signing in and no renewing every 7 days: apps keep opening until the certificate or
its profile runs out, usually a year.

You get these files from your own paid Apple developer account, or from whoever sold you a certificate.

## Adding a certificate

1. Open Settings. Under **Certificates**, press **Add Certificate**.
2. Choose your `.p12` and its profiles with **Choose…**, or drop them all on the box at once.
3. Type the `.p12`'s password (leave it empty if it has none) and press **Add**.

Sidelight checks everything before keeping anything. If something's wrong, it says what under the field it belongs
to, and nothing is added:

| What it says | What it means |
|---|---|
| Wrong password, or not a .p12 file | The password doesn't open the file, or the file isn't a `.p12`. |
| No signing certificate with its key in this file | The file has no certificate Apple signs apps with, or its private key is missing. |
| The key in this file isn't this certificate's | The file's private key belongs to a different certificate. |
| This certificate ran out on (date) | Apple's certificate has ended. You'll need a new one. |
| (file) isn't a profile | The file isn't a `.mobileprovision`. |
| (file) ran out on (date) | The profile has ended. Make or ask for a new one. |
| (file) is for another certificate | The profile was made for a different certificate. |
| (file) is an App Store profile: it can't install apps on devices | App Store profiles only work for apps sent to the App Store. You need an Ad Hoc, Development or Enterprise one. |

Adding the same certificate again adds its new profiles to it. A profile remade with the same name (to add a device,
say) replaces the old one.

To add more profiles later, or remove the certificate, use the **⋯** button beside it. Removing it moves its files to
the Bin. Apps already installed with it keep working until it runs out.

The password is used once, to open the file, and then forgotten: it's never saved, logged or sent anywhere. The
certificate, its key and its profiles are kept in Sidelight's data folder on this computer, and the key file can only
be read by your user account.

## Installing with it

On the install page, the **Sign with** row shows what the app will be signed with on the device you've picked. Press
**Change** to choose an Apple ID or a certificate. Sidelight remembers the choice for each device.

With a certificate, the page shows **Works until** and the date the app will stop opening, in place of Auto Refresh.
There's nothing to renew: apps signed with your own certificate aren't kept for Auto Refresh.

Sidelight picks the profile for you: one that hasn't run out, is made for that kind of device, and lists that device
(or allows every device). If more than one fits, the one made for this exact app wins. If the app is already on the
device, Sidelight uses a profile that can update it, so what it saved stays.

- **A profile for any app:** the app gets its own ID with the certificate's team on the end, the same as with an
  Apple ID, so an app you installed with your Apple ID stays the same app, saves included.
- **A profile for one app:** it signs any number of apps. Each keeps its own ID, as above, so they sit side by side.
  Notifications and a few other features work only in an app that has the profile's own ID: **Use the Profile's ID**
  in More options gives it to this app. Only one app at a time can have it: giving it to another replaces the first,
  and Sidelight asks before it does.
- **A profile for a group of apps** (its ID ends in `.*`): each app gets its own ID with the profile's start in front.
- **Your own ID:** More options shows the ID the app will get. Type any other, whatever the profile. If another app on
  the device has it, Sidelight asks before replacing that one.
- **Add-ons** (extensions, widgets, App Clips) are signed too, each with the profile made for it, or the app's when
  there's none. Some kinds, such as a VPN, work only with a profile made for them.

Apps signed with one profile for one app can also reach a keychain group they share, where an app keeps things such as
sign-ins. Each app has a group of its own that comes first, but one that clears everything it can reach, as a few do when
first opened, could clear what another kept in the shared one.

Apps installed with Sidelight 1.3.0 or earlier and a profile for one app all had that profile's ID, so only the last one
is still on the device. Installing that same app again updates it and keeps what it saved, on This Mac too, and the
others go beside it. If Sidelight can't be sure it's the same app (its name has changed, say), it asks first.

### When it can't install

If the certificate can't sign for the device you've picked, the page says why and **Install** is greyed out:

| What it says | What to do |
|---|---|
| (device) isn't on this certificate's profiles | Press **Copy ID** and give the ID to whoever made the profile. Once they've added the device, add the new profile in Settings. |
| This certificate has no Apple TV profile | An Apple TV needs a profile made for tvOS. Add one in Settings. |
| This certificate has no iPhone and iPad profile | Add a profile made for iOS in Settings. |
| This certificate ran out / Its profiles ran out | Apps signed with it won't open. Add a new one in Settings. |
| Apple has revoked this certificate | Apps signed with it won't open. You'll need a new certificate. |

One more can come up during the install: **This app is already on the device, signed a different way**. A device only
updates an app that was signed for the same App ID, so a copy installed with an Apple ID can't be updated with a profile
for one app, nor the other way round. Change the **Identifier** in More options to install the new copy beside it, or
delete the old one first (what it saved goes with it). It never comes up on This Mac, where the new copy takes the old
one's place and its saves.

### This Mac and Apple TV

- **This Mac:** the Mac's own ID has to be on an iOS profile, just like a phone's. **Copy ID** gives it to you.
- **Apple TV:** it needs a tvOS profile with the TV listed. iPhone and iPad profiles don't work there.

### Trusting it on the iPhone or iPad

With a profile that allows every device (an Enterprise profile), iOS asks you to trust the developer before the app
opens the first time. The finished page reminds you: on the device, open Settings, General, VPN & Device Management,
and trust the certificate's name.

## Running out

Settings and the install page show each certificate's and profile's end date. From a week before, they turn amber
and say how many days are left.

On a Mac, with **Remind on my phone** on, Sidelight also puts a reminder in your Reminders, "Renew (certificate) for
(device)", for each device you've installed to. It goes off a week before the end. Removing the certificate removes
its reminders.

## Revoked certificates

Apple can revoke a certificate (sellers' certificates sometimes are). Once that happens, apps signed with it stop
opening. Sidelight asks Apple whether yours has been revoked when you add it, once a day while Settings shows it, and
before each install. It asks the same question an iPhone asks Apple when an app opens, sending only the certificate's
serial number and its issuer's details. If Apple doesn't answer within 5 seconds (you're offline, say), the install
goes ahead anyway.

A revoked certificate shows **Revoked by Apple** in Settings, and Sidelight won't install with it.

## The command line

`sidelight-cli sign` takes your own certificate too:

```
sidelight-cli sign -p App.ipa --p12 Certificate.p12 \
  --provision One.mobileprovision Two.mobileprovision \
  --register-and-install
```

It asks for the password in the terminal with the typing hidden, and refuses to run without a terminal: the password
is never taken as an argument or from the environment. It picks the profile and does the same checks as the app, with
the same words, and asks the same questions before going over another app. Without
`--register-and-install` it saves the signed app with `-o` instead. `--pem` works exactly as before.
