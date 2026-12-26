# Documentation

How each part of Sidelight works: what it does, how to use it, the design behind it, its limits and how it was tested.
[CHANGELOG.md](../CHANGELOG.md) lists the changes in each release; [BUILDING.md](../BUILDING.md) explains building.

| Page | What it covers |
|---|---|
| [Quick start](quick-start.md) | From nothing to your first app on your phone, switching on Auto Refresh and Developer Mode, and fixes for the problems people hit most |
| [Self-hosted library](server-store.md) | Run the server's library in Docker, manage IPA versions and connect a native client to the API |
| [Install and refresh from the server](server-worker.md) | Optional: a Linux server that installs, updates and refreshes apps on several iPhones, iPads and Apple TVs with every desktop switched off |
| [Sign-in and users](users.md) | Optional: let several people sign in to the server through your identity provider, each with their own devices |
| [Architecture decisions](adr/README.md) | Why the server is built the way it is, how authentication works and when to revisit storage |
| [What Sidelight can do: server, desktop, or both](server-and-desktop.md) | Every feature and limit of the server, the desktop app, and the two together |
| [Link Sidelight to your server](link-to-a-server.md) | Optional: see and use your server from the desktop app, what the link can do and how to end it |
| [Enrollment and the physical trial](server-enrollment.md) | Rehearse pairing an iPhone or iPad with the server, and what a trial on a real device must prove |
| [Auto Refresh](auto-refresh.md) | Renewing apps before they stop opening: timing, warnings and retries |
| [App Updates](app-updates.md) | Installing from an app's GitHub page or an AltStore, SideStore or Feather source, and keeping it up to date by itself |
| [Install SideStore](sidestore.md) | Putting SideStore on an iPhone or iPad in one go with its pairing file, and the steps left on the phone |
| [Updates in seconds](fast-update.md) | Sending only the files that changed, and when the whole app is sent instead |
| [Sign-in that works](sign-in.md) | The identity Apple accepts, two-factor codes, and resetting a sign-in that goes bad |
| [Trusting the computer](trust.md) | Getting the "Trust This Computer?" box onto the phone, and what the main page shows until it's answered |
| [Without the cable](without-the-cable.md) | Using a phone over Wi-Fi, and which pairing file apps get |
| [Windows without iTunes](windows-device-service.md) | Finding phones again when the service restarts, and setting it up without iTunes |
| [Your saves stay put](keychain.md) | Why an app installed over another tool's copy can lose its saves, and how Sidelight keeps them |
| [No gigabytes left behind](work-folders.md) | Clearing away the temporary copies of apps, even ones a crash left |
| [Refresh from anywhere](refresh-from-anywhere.md) | Renewing apps on a phone away from home, through Tailscale |
| [Install from your phone](install-from-your-phone.md) | Sending an app from Safari on your phone, and the computer installing it |
| [Apple TV](apple-tv.md) | Pairing with an Apple TV over Wi-Fi, installing there, and renewing its apps |
| [Your own certificate](own-certificate.md) | Installing with your own .p12 and profiles instead of an Apple ID |
| [Apps and Profiles](apps-and-profiles.md) | What's on a device: every sideloaded app with the days it has left, and its profiles, with old ones cleared in one go |
| [Add-ons](add-ons.md) | Choosing which of an app's widgets, share buttons and keyboards go onto the device, to save App IDs |
| [Coping with Apple's changes](apple-changes.md) | Spotting changes on Apple's side early, and everything Sidelight contacts |
| [Troubleshooting](troubleshooting.md) | Problems you may meet, and what to do |
| [Code signing policy](code-signing.md) | Code signing policy: how the downloads are signed, and by whom |
