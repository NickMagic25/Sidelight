# Contributing to Sidelight

Bug reports, translations and pull requests are welcome.

## Reporting a problem

Open an issue with the bug form. Say which computer and which phone, and what Sidelight showed. Sidelight removes email
addresses, the home folder, certificate names and phone names from its log, but check the log yourself before posting
it. [Troubleshooting](../docs/troubleshooting.md) covers the most common problems.

## Rules

- No exploits of any kind. Sidelight works with stock iOS and the developer services Apple offers to every Apple ID.
- Nothing that fetches or uses enterprise signing certificates.
- For a large change, open an issue first, so the approach can be agreed before the work starts.
- Changing a hard-coded address (Apple's services, the anisette servers, the download catalogue) needs an issue first.
- Contributions are under the project's licence, the GNU GPL 3.0.

## Pull requests

- Work on a branch of your own, not `main`.
- Build and run the tests on the systems your change touches (see [BUILDING.md](../BUILDING.md)). Windows-only and
  macOS-only code is common in this project, so say which systems you tested on.
- A change people will notice gets a line in [CHANGELOG.md](../CHANGELOG.md) under `[Unreleased]`, and a change to how
  a feature works gets its document in `docs/` updated.
- Anything shown in the app goes through `locales/`, in English at least. Missing languages fall back to English.

## Translating

Every language is one file in `locales/`. To add a language, copy `en.toml` to `<language code>.toml` and translate the
text on the right of each line, keeping every `%{name}` placeholder as it is. Run the app with that language picked in
Settings to check that the text fits.

## Where things are

| Folder | What it holds |
|---|---|
| `apps/sidelight` | The app itself, built with [iced](https://github.com/iced-rs/iced) |
| `apps/sidelight-cli` | The command-line tool |
| `crates/sidelight_core` | Apple's sign-in, the developer services and the file formats |
| `crates/sidelight_utils` | Signing, installing, devices, Auto Refresh's work and the Tailscale helper's link |
| `crates/sidelight_store` | Saved accounts and the Auto Refresh list (`accounts.json`) |
| `crates/sidelight_gestalt` | The Mac's own UDID, read through MobileGestalt |
| `tools/sidelight-tailnet` | The Go helper for Refresh from anywhere, built on Tailscale's `tsnet` |
| `3rdparty/` | Libraries kept here with small changes, each with its own licence |
| `docs/` | How each feature works, its limits and how it was tested |
