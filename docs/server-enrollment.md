# Enrollment and the physical trial

The self-hosted server is meant to install, update and refresh apps with every desktop computer switched off. For that it needs its own trusted connection to each device. For an iPhone or iPad, the desktop app helps create it once over USB. `sidelight-enroll` receives it on the server and checks that the server can use it alone.

**To set up a server, or pair an Apple TV, follow [Install and refresh from the server](server-worker.md).** There, the desktop app does the USB step and no SSH is needed. This page is the manual way, with a Mac, SSH and separate binaries. Use it to test each step and record the result, or if you can't use the desktop app. The commands here don't sign or install anything, and never read the desktop Auto Refresh list.

**Physical result pending.** The offline rehearsal uses stand-in streams. It cannot prove that iOS or iPadOS will accept a second computer's identity over the bridge, report the identifier through both tunnels or permit the three remote services.

## Rehearse without a device

From the repository root with Docker running:

```sh
tools/test-enrollment.sh
```

The build downloads the Rust image and locked dependencies. The script runs the focused tests, then runs a temporary Linux process as an unprivileged user with no network, USB, Mac files or persistent volume. A pass reports two simultaneous relay streams, record reload and identity checks. No server is left running. On a Mac or Linux machine with the [build prerequisites](../BUILDING.md), the shorter path is:

```sh
SIDELIGHT_TEST_SWITCHES=1 cargo test --locked -p sidelight-enroll
SIDELIGHT_TEST_SWITCHES=1 cargo test --locked -p sidelight_utils --lib enrollment::tests
SIDELIGHT_TEST_SWITCHES=1 cargo run --locked -p sidelight-enroll -- simulate
```

The USB selection tests use a stand-in device service on Linux. The native Mac tests exercise the relay, cancellation, persistence and probe checks. Both suites include a loopback status stub, a separate process for the restart check and a simulated route loss. The Docker run adds the Linux coverage.

## What crosses the bridge

The Mac retains its USB trust record. The Linux receiver listens once on a Unix socket inside a dedicated private directory. [OpenSSH local forwarding](https://man.openbsd.org/ssh.1#L) provides encryption and authenticates the endpoints. The host label and eight-digit code confirm the current session. Use a verified SSH host key. Never expose either socket over TCP or forward the Mac's device service.

The Mac selects a single trusted USB iPhone or iPad, checks its identity against the tunnel handshake, then relays only the device's RemotePairing service. Linux generates a fresh pairing. It opens a second stream to confirm the pairing while the first remains open. Both streams must belong to the same short-lived session. The receiver saves the record only after confirmation and the Mac's acknowledgment. An existing record blocks replacement.

## Supervised trial

**Stop here until the owner approves live enrollment and can answer the device prompts.** Pairing changes trust and may allow access beyond app renewal. Use a test iPhone or iPad on iOS or iPadOS 17.4 or later, an independent Linux machine, and private, unrecorded terminals. The Linux machine must remain available after the Mac shuts down. Docker Desktop on the Mac cannot demonstrate that.

1. **Prepare the binaries.** Build from the same revision on each machine with the normal build settings, without test switches. On Linux build the bundled helper for the server architecture. Use `linux-arm64` instead of `linux` on ARM64.

   ```sh
   cargo build --locked -p sidelight-enroll
   # Linux only
   tools/sidelight-tailnet/build.sh linux
   install -m 0755 tools/sidelight-tailnet/build/sidelight-tailnet target/debug/sidelight-tailnet
   ```

   The remaining commands use `target/debug` as the current directory. Use a new, dedicated, unprivileged server account and protected storage. Do not copy any credentials, existing pairing or helper state from the Mac.

2. **Prepare the test before starting the timer.** On the Mac, connect only the test device by USB. Unlock it, establish ordinary Mac trust in Finder if needed and check the device identity privately. Check Developer Mode while the Mac is available. Enabling it or restarting the device requires the owner's involvement. Make sure Wi-Fi and Tailscale work on the device. Verify the SSH host key independently.

   Use a Linux environment with no host Tailscale client, USB device access, Mac share or local device discovery. Its network policy must block direct host TCP connections to the device's Tailscale IP while allowing the dedicated helper's encrypted network traffic. Verify that isolation before the trial. Stop if it cannot be established. The helper rechecks the peer around each connection, but a change during a dial could still cause a host connection attempt.

3. **On Linux**, create an empty directory (example user `trial`, home `/home/trial`). Use the same verified host name in both commands. Keep the one-time code private. The receiver expires after three minutes.

   ```sh
   mkdir -m 700 /home/trial/device
   ./sidelight-enroll receive /home/trial/device store.example
   ```

4. **On the Mac**, start the authenticated forward in a separate terminal. Replace the user, host and remote path with the ones from step 3. Keep this terminal open during pairing.

   ```sh
   local_dir=$(mktemp -d /tmp/sl-forward.XXXXXXXX)
   printf 'Socket for the bridge: %s/enroll.sock\n' "$local_dir"
   ssh -NT -o StrictHostKeyChecking=yes -o ExitOnForwardFailure=yes -o ForwardAgent=no \
     -L "$local_dir/enroll.sock:/home/trial/device/enroll.sock" trial@store.example
   ```

   In another Mac terminal use the printed socket path. Check the server name and enter the one-time code when prompted. Only approve the expected separate server trust prompt on the device.

   ```sh
   ./sidelight-enroll bridge /tmp/sl-forward.EXAMPLE/enroll.sock store.example
   ```

   Match the four-character suffix on the Mac with the chosen device. Press Ctrl-C to cancel. Refusal, disconnection, timeout or incorrect confirmation before commit stops the attempt. After a lost final receipt check the server before retrying. If an abrupt stop leaves a stale socket, check for a running receiver and a saved record before using a new private directory. A failed attempt can still leave trust on the device. Deleting local files does not revoke device trust. Never reset all trust as routine cleanup.

5. **Close the SSH forward with Ctrl-C on every outcome**, including refusal, timeout or cancellation. Continue only if both programs confirm enrollment. The Linux record is named `ipad.plist` for an iPhone too. It contains the expected device ID and the server's pairing key. Keep it and the helper's `tailnet/` directory private. Never include them in an IPA, logs, Git, an image or a support bundle.

   To use this pairing with the [Docker server](server-worker.md) instead of the separate binaries, copy it in from the repository root on the server. This won't replace a saved pairing. Then delete the first copy, because anyone who has it can use the server's pairing, and continue with [the link step in the server guide](server-worker.md#set-up-in-a-terminal). This fills the place for the server's first device.

   ```sh
   docker compose exec -T api \
     sh -c 'set -eC; umask 077; mkdir -p /state/enrollment; cat > /state/enrollment/ipad.plist' \
     < /home/trial/device/ipad.plist
   ```

6. **Link Linux and check the route.** With approval to add the new node, run the commands below on Linux. Sign in privately as the device's Tailscale user. Both nodes must be distinct and untagged. The first link saves the approved server ID and owner in a private `approved-server.json`. Keep it with the server state. A different server or owner requires a new decision. Never edit or replace the record to force a match. Confirm the device is on Wi-Fi with Tailscale active, then enter its Tailscale IP at the probe's prompt. The first check establishes a baseline. Stop on failure.

   ```sh
   ./sidelight-enroll link /home/trial/device
   ./sidelight-enroll probe /home/trial/device
   ```

7. **Prove independence.** Unplug USB, turn off the Mac and put the device on another Wi-Fi network with Tailscale on. Use a new Linux process with no local device discovery, Mac share, lockdown records or USB. Run `./sidelight-enroll probe /home/trial/device` again. The helper starts from its own state. The probe checks the peer, opens the existing authenticated tunnel and compares the device's independently reported `UniqueDeviceID` before any service access. It queries just `org.sidelight.enrollment-check` (absence is fine), opens the file and profile services and exits. No files or profiles are fetched.

## Decision record

Keep one redacted record per run. Record the revision, OS versions and first failed step. For each row below use pass, fail, inconclusive or unattempted and include the indicated detail. Keep identifiers, addresses, login links, codes and keys out of the report.

| Check | Baseline | Independent run |
| --- | --- | --- |
| USB disconnected, Mac off, separate Wi-Fi | Record actual setup | Require all three |
| New Linux process, only server state, host route blocked, no local discovery | Verify isolation | Verify again |
| Same approved server and owner, distinct online untagged device | Check both nodes | Check after restart |
| Reachability and route | Direct or relayed | Direct or relayed |
| Server trust, tunnel, service discovery | Record separately | Record separately |
| Independent device identity | Require match | Require match |
| Test bundle lookup, file service, profile service | Record each result | Record each result |

A route marked unknown without corroboration is inconclusive. Missing or mismatched identity stops the run even if the tunnel opened.

A go requires the second probe to match the device and open all three services unaided. Separate an unreachable route from refused trust. For an inconclusive result, stop and consider a separately approved single-host control or direct Linux USB enrollment. Do not import another machine's trust. Even a pass says nothing about later removal of Mac trust, signing, or app updates.

After that pass, and with separate permission to change the device, use a test app to check a first installation, an update that keeps its data, and an automatic refresh with a later expiry, all with the Mac off. The [server guide](server-worker.md#what-has-been-tested) has the list. Don't rely on the server for apps you care about before then.
