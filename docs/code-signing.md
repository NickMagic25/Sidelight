# Code signing policy

How Sidelight's downloads are signed, who can sign them, and what a signature promises.

## Windows

Sidelight has applied to [SignPath Foundation](https://signpath.org/) for free code signing for open-source
projects. Until that is granted, the Windows downloads are not code-signed, so the first time one is opened Windows
may show "Windows protected your PC": click **More info**, then **Run anyway**.

Once granted, the Windows downloads carry this signature: free code signing provided by
[SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

What gets signed, for each release:

- `Sidelight.exe` (in the installer and the portable zip), `sidelight-tailnet.exe` (the helper for refresh from
  anywhere) and `sidelight-cli`
- the installer, `Sidelight-windows-x86_64-setup.exe`

## Mac

The Mac app and `sidelight-cli` are signed with an Apple Developer ID and notarised by Apple.

## Linux

Linux builds are not signed; an AppImage has no system-wide signature check. The update check reads each download's
SHA-256 from GitHub before using it. The AppImage is made with fixed releases of linuxdeploy and the AppImage runtime,
each checked against its SHA-256 before use.

## How a release is built and signed

- Every download is built by [GitHub Actions](../.github/workflows/release.yml) on GitHub's own machines, from the
  public code at the release's tag. Nothing built on a personal computer is released or signed.
- Only files from that build are sent for signing, and SignPath checks that they came from it.
- Each release's signing is approved by hand before it happens.
- The signing key is held by SignPath in a hardware security module. It is never in this repository or on a
  maintainer's computer.

## Team roles

- Committers and reviewers: [second-light](https://github.com/second-light). Changes proposed by anyone else (pull
  requests) are reviewed before they are merged.
- Approvers: [second-light](https://github.com/second-light). Each signing request is approved by hand.

The GitHub account uses two-factor authentication.

## Privacy

Sidelight does not send information to other networked systems unless the user asks it to, with one exception it can
switch off: a daily check with GitHub for a newer version, which sends nothing about the user or their devices
(Settings, **Check for Updates**). What else it contacts, and when, is in the README's
[Privacy](../.github/README.md#privacy) section and in
[What Sidelight contacts](apple-changes.md#what-sidelight-contacts).

## Reporting a problem

If a signed file seems wrong, or doesn't match a release, open an issue on this repository.
