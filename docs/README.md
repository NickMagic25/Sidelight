# Documentation

How each part of Sidelight works: what it does, how to use it, the design behind it, its limits and how it was tested.
[CHANGELOG.md](../CHANGELOG.md) lists the changes in each release; [BUILDING.md](../BUILDING.md) explains building.

| Document | What it covers |
|---|---|
| [auto-refresh.md](auto-refresh.md) | Renewing apps before they stop opening: timing, warnings and retries |
| [app-updates.md](app-updates.md) | Installing from an app's GitHub page or an AltStore, SideStore or Feather source, and keeping it up to date by itself |
| [fast-update.md](fast-update.md) | Sending only the files that changed, and when the whole app is sent instead |
| [sign-in.md](sign-in.md) | The identity Apple accepts, two-factor codes, and resetting a sign-in that goes bad |
| [trust.md](trust.md) | Getting the "Trust This Computer?" box onto the phone, and what the main page shows until it's answered |
| [without-the-cable.md](without-the-cable.md) | Using a phone over Wi-Fi, and which pairing file apps get |
| [windows-device-service.md](windows-device-service.md) | Finding phones again when the service restarts, and setting it up without iTunes |
| [keychain.md](keychain.md) | Why an app installed over another tool's copy can lose its saves, and how Sidelight keeps them |
| [work-folders.md](work-folders.md) | Clearing away the temporary copies of apps, even ones a crash left |
| [refresh-from-anywhere.md](refresh-from-anywhere.md) | Renewing apps on a phone away from home, through Tailscale |
| [install-from-your-phone.md](install-from-your-phone.md) | Sending an app from Safari on your phone, and the computer installing it |
| [apple-tv.md](apple-tv.md) | Pairing with an Apple TV over Wi-Fi, installing there, and renewing its apps |
| [own-certificate.md](own-certificate.md) | Installing with your own .p12 and profiles instead of an Apple ID |
| [apple-changes.md](apple-changes.md) | Spotting changes on Apple's side early, and everything Sidelight contacts |
| [troubleshooting.md](troubleshooting.md) | Problems you may meet, and what to do |
| [code-signing.md](code-signing.md) | Code signing policy: how the downloads are signed, and by whom |
