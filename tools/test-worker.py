"""Exercise the two local images without the owner's desktop, account or device.

The Rust server uses internal networks only. Exercise account listing,
device setup and refusal of invalid enrollment with the real helpers before
substituting the signer/device command for simulated operations.
"""
import argparse
import base64
import http.client
import io
import json
import os
import plistlib
import re
import runpy
import shutil
import subprocess
import tarfile
import tempfile
import time
import zipfile
from pathlib import Path


store = runpy.run_path(str(Path(__file__).with_name("test-store.py")))
check, ipa = store["check"], store["ipa"]
project = store["PROJECT"]
SIGNING = store["ROOT"] / "apps/sidelight-cli/tests/fixtures/signing"
env = dict(store["ENV"], SIDELIGHT_DEVICE_ADDRESS="100.64.0.1",
           SIDELIGHT_ALLOW_WEB_SETUP="1", SIDELIGHT_ALLOW_DEVICE_WRITES="1")

# No code in a production image selects a test executor. Mount a stand-in over
# the binary for this test project only. Each simulated result has a new expiry.
STAND_IN = r"""#!/bin/sh
set -eu
if [ "$1" = web-tv ] || [ "$1" = setup ]; then
    [ "$#" -eq 2 ]
    case "$2" in /state/devices/*) ;; *) exit 1 ;; esac
    [ "$SIDELIGHT_DEVICE_PLATFORM" = tvos ]
    [ "$SIDELIGHT_ALLOW_WEB_SETUP" = 1 ]
    [ ! -e "$2/approved-server.json" ]
    if [ "$1" = web-tv ]; then
        [ ! -e "$2/ipad.plist" ]
        echo '{"status":"choose","devices":[{"id":"0","name":"Kitchen"},{"id":"1","name":"Screening Room"}]}'
        IFS= read -r choice
        [ "$choice" = '{"action":"select","id":"1"}' ]
        echo '{"status":"code"}'
        IFS= read -r answer
        case "$answer" in
            '{"action":"code","code":"038517"}') ;;
            '{"action":"code","code":"938517"}') echo '{"status":"error","code":"pairing_failed"}'; exit 0 ;;
            *) exit 1 ;;
        esac
        umask 077
        set -C
        printf 'synthetic-tv-%s' "${2##*/}" > "$2/ipad.plist"
        echo '{"status":"ok"}'
    else
        [ "$SIDELIGHT_NETWORK" = external ]
        [ "$SIDELIGHT_TAILSCALE_SOCKS5" = 127.0.0.1:1055 ]
        [ -s "$2/ipad.plist" ]
        IFS= read -r probe
        case "$probe" in
            '{"action":"probe","address":"100.64.0.30"}')
                echo '{"outcome":"failed","code":"device_identity_mismatch"}' ;;
            '{"action":"probe","address":"100.64.0.31"}'|'{"action":"probe","address":"100.64.0.32"}')
                echo '{"outcome":"succeeded"}' ;;
            *) exit 1 ;;
        esac
    fi
    exit 0
fi
if [ "$1" = inventory ]; then
    echo '{"status":"ok","model":"Fixture Phone","system":"iOS 18.0","developerMode":false,"apps":[{"bundleId":"org.example.test","name":"Sidelight Test","teamId":"ABCDE12345","version":"1.1","build":"1","server":false,"expiresAt":"2030-06-15T00:00:00Z"}],"profiles":[{"name":"Previous profile","bundleId":"org.example.test","teamId":"ABCDE12345","expiresAt":"2025-01-01T00:00:00Z","old":true}]}'
    exit 0
fi
if [ "$1" = control ]; then
    IFS= read -r request
    case "$request" in
        *'"action":"login"'*)
            # Typed with a character that doesn't show, which the page leaves out.
            case "$request" in *'"email":"fixture@example.invalid"'*) ;; *) exit 1 ;; esac
            echo '{"status":"challenge","method":"device","phones":[{"id":"1","ending":"42"}]}'
            IFS= read -r answer
            case "$answer" in *'"action":"sms"'*) ;; *) exit 1 ;; esac
            echo '{"status":"challenge","method":"sms","phones":[]}'
            IFS= read -r answer
            case "$answer" in *'"action":"code"'*) ;; *) exit 1 ;; esac
            echo '{"status":"challenge","method":"sms","phones":[],"code":"code_refused"}'
            IFS= read -r answer
            case "$answer" in *'"code":"473829"'*) ;; *) exit 1 ;; esac
            echo '{"status":"ok","accounts":[{"email":"fixture@example.invalid","id":"fixture@example.invalid","teamId":"ABCDE12345","expired":false,"selected":true}]}'
            ;;
        *'"action":"accounts"'*) echo '{"status":"ok","accounts":[]}' ;;
        *) echo '{"status":"error","code":"not_configured"}' ;;
    esac
    exit 0
fi
[ "$1" = execute ] && [ -s "$4" ]
# The legacy worker used by test-store-migration has no staging mount.
if [ -d /staging ]; then
    case "$TMPDIR" in /staging/.sidelight-jobs/.signing-*) ;; *) exit 1 ;; esac
    [ "$(stat -c %a "$TMPDIR")" = 700 ]
    touch "$TMPDIR/test-leftover"
fi
case "$2" in
  /state/enrollment) [ "$SIDELIGHT_DEVICE_ADDRESS" = 100.64.0.1 ] ;;
  /state/devices/*) [ "$SIDELIGHT_DEVICE_ADDRESS" = 100.64.0.2 ] ;;
  *) exit 1 ;;
esac
if [ -n "${SIDELIGHT_ASSETS_DIR:-}" ]; then
    [ "$SIDELIGHT_ASSETS_DIR" = /state/assets ] && [ "$SIDELIGHT_DEVICE_PLATFORM" = ios ]
fi
grep -Fq "$(sha256sum "$4" | cut -d' ' -f1)" "$3"
if grep -Fq '"shareKey":true' "$3" && ! grep -Fq '"confirmShareKey":true' "$3"; then
    printf '{"status":"needs_attention","code":"share_key_confirmation_required"}' > "$5"
    exit 0
fi
if grep -Fq '"action":"export"' "$3"; then
    install -m 0600 "$4" "$(dirname "$3")/signed.ipa"
    printf '{"status":"succeeded","code":"exported","installedBundleId":"org.example.test"}' > "$5"
    exit 0
fi
[ "$SIDELIGHT_TEAM_ID" = ABCDE12345 ]
if grep -Fq '"removedAddons"' "$3"; then
    grep -Fq '"removedAddons":["Share.appex"]' "$3"
    if grep -Fq '"action":"install"' "$3"; then
        grep -Fq '"expectedAddons":["Share.appex","Widget.appex"]' "$3"
    else
        grep -Fq '"expectedAddons":["New.appex","Widget.appex"]' "$3"
    fi
fi
if grep -Fq '"action":"install"' "$3"; then
    code=installed
else
    grep -Fq '"installedBundleId":"org.example.test.ABCDE12345"' "$3"
    if grep -Fq '"action":"refresh"' "$3"; then code=refreshed; else code=updated; fi
fi
printf '{"status":"succeeded","code":"%s","expiresAt":"%s","installedBundleId":"org.example.test.ABCDE12345"}' \
 "$code" "$(date -u -d '+7 days' +%Y-%m-%dT%H:%M:%SZ)" > "$5"
"""


def wait_for(read, predicate, label):
    deadline = time.monotonic() + 40
    while time.monotonic() < deadline:
        result = read()
        if predicate(result):
            return result
        time.sleep(0.4)
    raise RuntimeError(label)


def check_sources(request):
    spec = request("GET", "openapi.json", auth=None)
    request("HEAD", "openapi.json", auth=None)
    request("POST", "openapi.json", 401, auth=None)
    for path, method in [("/accounts", "post"), ("/setup", "post"), ("/sources", "get"), ("/sources", "post"),
                         ("/devices", "post"), ("/assets", "get"), ("/assets", "post")]:
        op = spec["paths"][path][method]
        check(op.get("security", spec["security"]) and "401" in op["responses"], "schema auth " + path)
        request(method.upper(), path[1:], 401, auth=None)

    remove = spec["paths"]["/devices/{deviceId}"]["delete"]
    check(remove.get("security", spec["security"]) and "requestBody" not in remove
          and {"204", "401", "403", "404", "409", "503"} <= remove["responses"].keys(), "device removal schema")
    request("DELETE", "devices/default", 401, auth=None)
    request("DELETE", "devices/default", 403, auth="no-origin")

    check(request("GET", "sources") == {"sources": []}, "new server has sources")
    # Direct IPA preview parses the link locally. Never request an external download.
    preview = {"action": "preview", "url": "https://example.invalid/test.ipa"}
    result = request("POST", "sources", 200, preview, "browser")
    check(result["kind"] == "ipa" and len(result["choices"]) == 1 and result["choices"][0]["key"],
          "direct IPA preview")
    preview["url"] = "http://example.invalid/test.ipa"
    rejected = request("POST", "sources", 400, preview, "browser")
    check(rejected["error"]["code"] == "invalid_link", "insecure source accepted")


def check_private(compose, private_values):
    logs = compose("logs", "--no-color")
    check(all(value not in logs for value in private_values), "setup in logs")
    # Inspect only this test project's volumes. Keep all fixture data in memory.
    for folder in ("api:/data", "api:/state"):
        archive = compose("cp", folder, "-", binary=True)
        with tarfile.open(fileobj=io.BytesIO(archive)) as files:
            for item in files:
                content = files.extractfile(item).read() if item.isfile() else b""
                check(all(value.encode() not in content and value not in item.name for value in private_values),
                      "setup saved in " + folder)


def check_setup(request, compose, tablet):
    def setup(action, **fields):
        return request("POST", "setup", 200, dict(action=action, deviceId="default", **fields), "browser")

    for path, action in (("accounts", "accounts"), ("setup", "status")):
        request("POST", path, 403, {"action": action}, "no-origin")
    accounts = request("POST", "accounts", 200, {"action": "accounts"}, "browser")
    check(accounts == {"status": "ok", "accounts": []}, "initial account list")
    # A made-up sign-in from the desktop app. The real helper tries it, but this network has no way to Apple.
    check(request("GET", "capabilities")["signInCopy"], "no sign-in copies")
    machine = plistlib.dumps({"keychain_identifier": bytes(16), "adi_pb": b"synthetic"}).decode()
    copied = {"action": "import", "email": "fixture@example.invalid", "firstName": "Fixture", "adsid": "synthetic-id",
              "token": "synthetic-session", "teamId": "", "server": "https://ani.stikstore.app",
              "clientInfo": "<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
              "userAgent": "akd/1.0 CFNetwork/3896.200.61 Darwin/27.2.0", "anisette": machine}
    request("POST", "accounts", 401, copied, auth=None)
    for change, code in (({"server": "https://127.0.0.1"}, "sign_in_unsupported"),
                         ({"anisette": "torn"}, "invalid_request"), ({}, "anisette_unavailable")):
        refused = request("POST", "accounts", 200, {**copied, **change}, "browser")
        check(refused == {"status": "error", "code": code}, "copied sign-in: " + json.dumps(refused))
    check(request("POST", "accounts", 200, {"action": "accounts"}, "browser") == accounts, "unproved sign-in kept")
    left = compose("exec", "-T", "api", "sh", "-c", "grep -rl synthetic-session /state /data || true")
    check(not left.strip(), "unproved sign-in left on disk")
    initial = setup("status")
    check(initial["network"] == "embedded" and initial["enabled"] and not initial["enrolled"]
          and not initial["linked"], "unexpected setup state")
    check(initial["deviceWrites"] and not initial["newCertificate"], "worker permissions changed")
    session = setup("receive", host="store.example")["setupId"]

    def poll():
        return setup("status", setupId=session)

    current = wait_for(poll, lambda s: "pairingCode" in s or s.get("outcome") != "working", "no receiver")
    code = current.get("pairingCode", "")
    check(re.fullmatch("[0-9]{8}", code) and current["step"] == "receive", "receiver failed")
    other_tab = setup("status")
    private = {"pairingCode", "loginUrl", "setupId", "outcome"}
    check(other_tab["step"] == "receive" and private.isdisjoint(other_tab), "setup leaked to another tab")
    wrong = setup("cancel", setupId="0" * 64)
    check(wrong.get("code") == "setup_expired" and private.isdisjoint(wrong), "unrelated cancel")
    for action in ("status", "cancel"):
        wrong = request("POST", "setup", 200, {"action": action, "deviceId": tablet, "setupId": session}, "browser")
        check(wrong.get("code") == "setup_expired" and private.isdisjoint(wrong), "cross-device setup")
    check(poll().get("pairingCode") == code, "another device interrupted setup")
    check(setup("receive", host="store.example").get("code") == "busy", "second receiver accepted")
    # The receiver holds the global worker permit. This avoids racing a short simulated install.
    busy = request("DELETE", "devices/" + tablet, 409, auth="browser")
    check(busy["error"]["code"] == "busy" and poll().get("pairingCode") == code,
          "device removal interrupted an active receiver")
    setup("cancel", setupId=session)
    end = wait_for(poll, lambda s: s.get("outcome") != "working", "cancel timed out")
    check(end["outcome"] == "cancelled" and end["step"] == "idle" and not end["enrolled"] and
          "pairingCode" not in end, "cancellation did not clear setup")
    compose("exec", "-T", "api", "test", "!", "-e", "/state/enroll.sock")
    check_private(compose, (code, session, "login.tailscale.com/"))
    print("PASS  Private routes and schema, source preview, empty accounts, private receiver and cancellation")


def seed_subscription(save_fixture, app, version):
    # Seed a just-checked subscription to exercise the public controls without a network fetch.
    source = {"id": "a" * 64, "url": "https://example.invalid/feed.json", "kind": "feed", "key": "b" * 64,
              "name": "Sidelight Test", "bundleId": "org.example.test", "version": version, "appId": app,
              "checkedAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "code": "current",
              "selector": "org.example.test", "autoUpdate": False}
    save_fixture("/data/sources.json", [source])
    return source


def check_subscriptions(request, save_fixture, first, tablet, tv):
    source = seed_subscription(save_fixture, first, "1.1")

    def change(target, enabled, expected):
        body = {"action": "autoUpdate", "id": source["id"], "deviceId": target, "autoUpdate": enabled}
        response = request("POST", "sources", 200, body, "browser")["source"]
        check(sorted(response["autoUpdateDevices"]) == sorted(expected), "wrong subscription targets")
        usage = response["retention"]
        check(usage["app"]["releases"] == 0 and usage["total"]["maxReleases"] == 100
              and usage["app"]["maxBytes"] == -1 and usage["total"]["maxBytes"] == -1,
              "unexpected followed-source usage for a manual import")
        check("bindings" not in response and "generation" not in response, "internal subscription details")
        check(request("GET", "sources")["sources"] == [response], "subscription was not saved")

    request("POST", "sources", 409, {"action": "autoUpdate", "id": source["id"], "deviceId": tv,
                                     "autoUpdate": True}, "browser")
    change(tablet, True, [tablet])
    change("default", True, ["default", tablet])
    change(tablet, False, ["default"])
    request("POST", "sources", 204, {"action": "remove", "id": source["id"]}, "browser")
    check(not request("GET", "sources")["sources"], "subscription not removed")
    print("PASS  Per-device automatic update opt-in and opt-out on an offline feed fixture")


def synthetic_pairing():
    # Public Ed25519 test vector 1 from RFC 8032 as inert, offline pairing data.
    package = dict(device="00008110-000000000000000D", product="AppleTV14,1",
                   identifier="29cc8d60-e4c8-46e3-b979-6993c85a946c", alt_irk=[1] * 16,
                   public_key=list(bytes.fromhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")),
                   private_key=list(bytes.fromhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")))
    return b"SLTV\x01" + json.dumps(package).encode()


def check_pairing(request, tv):
    pairing = synthetic_pairing()
    path = f"devices/{tv}/tv-pairing"
    request("POST", "devices/default/tv-pairing", 400, pairing, "browser")
    request("POST", path, 400, b"invalid", "browser")
    request("POST", path, 400, pairing.ljust(16385), "browser")
    ask = {"deviceId": tv, "action": "receive", "host": "store.example"}
    check(request("POST", "setup", 200, ask, "browser").get("code") == "not_configured", "USB setup on TV")
    check(request("POST", path, 200, pairing, "browser") == {"status": "ok"}, "TV transfer failed")
    request("POST", path, 409, pairing, "browser")
    status = request("POST", "setup", 200, {"deviceId": tv, "action": "status"}, "browser")
    check(status["network"] == "embedded" and status["enrolled"] and not status["linked"]
          and not status["address"], "unexpected TV status")
    print("PASS  Real helper rejected invalid TV data, accepted a synthetic pairing once and kept it separate")


def setup_status(request, slot, **fields):
    return request("POST", "setup", 200, dict(action="status", deviceId=slot, **fields), "browser")


def check_external_tv(request, compose, device, slot, address):
    status = setup_status(request, slot)
    check(status["network"] == "external" and status["linked"] and status["enrolled"]
          and status["address"] == address and device(slot)["ready"], "missing external TV setup")
    folder = "/state/devices/" + slot
    check(compose("exec", "-T", "api", "stat", "-c", "%a", folder + "/ipad.plist") == "600",
          "TV pairing file is not private")
    check(compose("exec", "-T", "api", "cat", folder + "/ipad.plist") == "synthetic-tv-" + slot,
          "TV paired to the wrong slot")
    compose("exec", "-T", "api", "test", "!", "-e", folder + "/approved-server.json")
    compose("exec", "-T", "api", "test", "!", "-e", folder + "/tailnet")
    saved = compose("exec", "-T", "api", "cat", folder + "/device-address.json")
    check(json.loads(saved) == address, "successful probe was not persisted")


def check_direct_pairing(request, compose, device, slot, other):
    path = f"devices/{slot}/tv-setup"
    discover = {"action": "discover"}
    request("POST", path, 401, discover, auth=None)
    request("POST", path, 403, discover, "no-origin")
    request("POST", "devices/default/tv-setup", 400, discover, "browser")
    request("POST", "devices/missing/tv-setup", 404, discover, "browser")
    request("POST", path, 400, dict(discover, address="100.64.0.31"), "browser")
    request("POST", path + "?extra=yes", 400, discover, "browser")
    spec = request("GET", "openapi.json", auth=None)
    op = spec["paths"]["/devices/{deviceId}/tv-setup"]["post"]
    check(op.get("security", spec["security"]) and "401" in op["responses"], "TV setup schema auth")

    def tv(action, target=slot, **fields):
        return request("POST", f"devices/{target}/tv-setup", 200, dict(action=action, **fields), "browser")

    def setup(action, **fields):
        return request("POST", "setup", 200, dict(action=action, deviceId=slot, **fields), "browser")

    def refused(code):
        return {"status": "error", "code": code}

    def probe(address):
        attempt = setup("probe", address=address)
        check(attempt["status"] == "ok" and attempt["step"] == "probe", "TV probe did not start")
        ticket = attempt["setupId"]
        secrets.add(ticket)
        return wait_for(lambda: setup_status(request, slot, setupId=ticket),
                        lambda s: s.get("outcome") != "working", "TV probe did not finish")

    initial = setup_status(request, slot)
    check(initial["network"] == "external" and initial["linked"] and not initial["enrolled"]
          and not initial["address"] and not device(slot)["ready"], "external network bypassed pairing")
    other_before = setup_status(request, other)
    secrets = {"038517", "938517", "login.tailscale.com/"}
    choices = [{"id": "0", "name": "Kitchen"}, {"id": "1", "name": "Screening Room"}]
    for action in ("cancel", "wrong-code", "pair"):
        found = tv("discover")
        ticket = found.get("setupId", "")
        check(ticket and ticket not in secrets and found == {"status": "choose", "setupId": ticket,
              "devices": choices}, f"invalid TV choices or reused setup ID ({action}): {found.get('code', found.get('status'))}")
        secrets.add(ticket)
        if action == "cancel":
            check(tv("discover", other) == refused("busy"), "parallel TV discovery allowed")
            check(tv("cancel", other, setupId=ticket) == refused("expired"), "cross-device cancel")
            check(tv("select", other, setupId=ticket, id="1") == refused("expired"), "cross-device choice")
            check(setup_status(request, slot) == initial, "unrelated tab saw a TV pairing session")
            request("POST", path, 400, {"action": "select", "setupId": ticket, "id": "10.0.0.1"}, "browser")
        chosen = tv("select", setupId=ticket, id="1")
        check(chosen == {"status": "code", "setupId": ticket}, "wrong TV code challenge")
        if action == "cancel":
            check(tv("cancel", setupId=ticket) == {"status": "ok"}, "TV cancellation failed")
            check(tv("code", setupId=ticket, code="038517") == refused("expired"), "cancelled code accepted")
        elif action == "wrong-code":
            check(tv("code", setupId=ticket, code="938517") == refused("pairing_failed"), "wrong code accepted")
        else:
            check(tv("code", setupId=ticket, code="038517") == {"status": "ok"}, "TV did not pair")
            break
        check(setup_status(request, slot) == initial and not device(slot)["ready"], "TV paired after cancellation or error")

    paired = setup_status(request, slot)
    check(paired["enrolled"] and paired["linked"] and not paired["address"] and not device(slot)["ready"],
          "paired TV ready without a verified address")
    check(tv("discover") == refused("enrollment_invalid"), "existing TV pairing may be overwritten")
    check(setup("link") == refused("not_configured"), "external mode offered a Tailscale link")
    bad = probe("100.64.0.30")
    check(bad["outcome"] == "failed" and bad["code"] == "device_identity_mismatch"
          and not bad["address"] and not device(slot)["ready"], "failed probe saved an address")
    check(probe("100.64.0.31")["outcome"] == "succeeded", "TV probe failed")
    check_external_tv(request, compose, device, slot, "100.64.0.31")
    check(setup_status(request, other) == other_before and not device(other)["ready"], "second TV was changed")
    check_private(compose, secrets)
    print("PASS  Simulated TV discovery, scoped cancellation, wrong code, private pairing and external probe")


def check_assets(request):
    def upload(kind, name, content, status=201, password=None):
        def part(key, value, filename=None):
            field = f'--fixture\r\nContent-Disposition: form-data; name="{key}"'
            if filename:
                field += f'; filename="{filename}"\r\nContent-Type: application/octet-stream'
            return field.encode() + b"\r\n\r\n" + value + b"\r\n"

        data = part("kind", kind.encode()) + part("file", content, name)
        if password is not None:
            data += part("password", password)
            data += part("profile", (SIGNING / "profile.mobileprovision").read_bytes(), "profile.mobileprovision")
        return request("POST", "assets", status, data + b"--fixture--\r\n", "browser",
                       "multipart/form-data; boundary=fixture")

    # This is the CLI's checked-in self-signed test identity and made-up development profile.
    p12 = (SIGNING / "old-style.p12").read_bytes()
    upload("entitlements", "bad.plist", b"invalid", 422)
    refused = upload("certificate", "test.p12", p12, 422, b"wrong-fixture-password")
    check(refused["error"]["code"] == "password_wrong", "certificate password error")
    def uploaded():
        return [a for a in request("GET", "assets")["assets"] if not a.get("mounted")]

    check(not uploaded(), "rejected asset was retained")
    files = [
        upload("entitlements", "entitlements.plist", plistlib.dumps({"fixture": True})),
        upload("tweak", "Tweak.dylib", (SIGNING / "Tweak.dylib").read_bytes()),
        upload("icon", "icon.png", (store["ROOT"] / ".github/images/icon.png").read_bytes()),
        upload("certificate", "test.p12", p12, password=b"pw"),
    ]
    check(uploaded() == files, "missing asset")
    check(all(set(f) <= {"id", "name", "kind", "teamId", "expiresAt"} for f in files), "private asset fields")
    check(files[-1]["teamId"] == "ABCDE12345", "test certificate profile mismatch")
    print("PASS  Real helper validated four signing file types, refused a wrong password and listed metadata")
    return {f["kind"]: f["id"] for f in files}


def mount_certificate(folder):
    """One certificate, each file behind a link as Kubernetes mounts a Secret, and one with the wrong password."""
    for name, password in (("work", b"pw\n"), ("broken", b"wrong-fixture-password")):
        version = folder / name / "..version"
        version.mkdir(parents=True)
        (folder / name / "..data").symlink_to("..version")
        for key, content in (("certificate.p12", (SIGNING / "old-style.p12").read_bytes()), ("password", password),
                             ("any.mobileprovision", (SIGNING / "profile.mobileprovision").read_bytes())):
            (version / key).write_bytes(content)
            (version / key).chmod(0o644)
            (folder / name / key).symlink_to("..data/" + key)


def mend_certificate(folder):
    """Swaps in a new version whole, as Kubernetes does."""
    shutil.copytree(folder / "..version", folder / "..mended")
    (folder / "..mended/password").write_bytes(b"pw")
    (folder / "..next").symlink_to("..mended")
    os.replace(folder / "..next", folder / "..data")


def check_mended(request, compose):
    """Once a minute the server looks for changes."""
    deadline = time.monotonic() + 90
    while len([a for a in request("GET", "assets")["assets"] if a.get("mounted")]) != 2:
        check(time.monotonic() < deadline, "changed certificate not picked up")
        time.sleep(1)
    check("certificate broken is ready" in compose("logs", "--no-color", "api"), "change not explained")
    print("PASS  Mended mounted certificate picked up without a restart")


def check_mounted(request, run, compose):
    mounted, = request("GET", "assets")["assets"]
    check(mounted["mounted"] and mounted["kind"] == "certificate" and mounted["teamId"] == "ABCDE12345",
          "mounted certificate missing")
    refused = request("DELETE", "assets/" + mounted["id"], 409, auth="browser")
    check(refused["error"]["code"] == "asset_mounted", "mounted certificate could be deleted")
    fixture = request("POST", "apps", 201, (SIGNING / "UpdateTest.ipa").read_bytes())["id"]
    op = run("export", fixture, "exported", options={"certificateId": mounted["id"]})
    with zipfile.ZipFile(io.BytesIO(request("GET", "operations/" + op["id"] + "/ipa"))) as packed:
        check(packed.getinfo("Payload/UpdateTest.app/embedded.mobileprovision").file_size > 0, "unsigned export")
    request("DELETE", "apps/" + fixture, 204)
    check(not compose("exec", "-T", "api", "ls", "-A", "/state/assets"), "mounted key reached the state volume")
    keys = compose("exec", "-T", "api", "find", "/state", "/data", "-name", "*.pem", "-o", "-name", "*.p12",
                   "-o", "-name", "password", "-o", "-name", "opened-certificates")
    check(not keys, "signing files left on a volume")
    opened = "/run/certificates/opened-certificates"
    kept = compose("exec", "-T", "api", "find", opened, "-mindepth", "1", "-maxdepth", "2").splitlines()
    check(len(kept) == 2 and kept[1] == kept[0] + "/" + mounted["id"], "upload left behind")
    left = compose("exec", "-T", "api", "find", opened, "-name", "*.p12", "-o", "-name", "password")
    check(not left, "opened certificate kept its password")
    logs = compose("logs", "--no-color", "api")
    check("certificate work is ready" in logs and "certificate broken can't be used: password_wrong" in logs,
          "mounted certificates not explained")
    print("PASS  Real helper opened a mounted certificate in memory, signed with it and refused a broken one")


def check_exports(request, run, compose, tv, assets):
    original = (SIGNING / "UpdateTest.ipa").read_bytes()
    fixture = request("POST", "apps", 201, original)["id"]

    def export(options):
        op = run("export", fixture, "exported", options=options)
        path = "/state/exports/" + op["id"] + ".ipa"
        check(compose("exec", "-T", "api", "stat", "-c", "%a", path) == "600", "export was not private")
        output = request("GET", "operations/" + op["id"] + "/ipa")
        return zipfile.ZipFile(io.BytesIO(output))

    app = "Payload/UpdateTest.app/"
    with export({"signing": "keep"}) as packed, zipfile.ZipFile(io.BytesIO(original)) as source:
        for name in (app + "Info.plist", app + "UpdateTest", app + "same.bin"):
            check(packed.read(name) == source.read(name), "keep export changed " + name)
    with export({"signing": "adhoc", "name": "Offline"}) as packed:
        info = plistlib.loads(packed.read(app + "Info.plist"))
        check(info["CFBundleDisplayName"] == "Offline", "ad hoc export name")
    with export({"certificateId": assets["certificate"], "name": "Fixture", "version": "9.9",
                 "iconId": assets["icon"], "tweaks": [assets["tweak"]], "olderVersions": True}) as packed:
        info = plistlib.loads(packed.read(app + "Info.plist"))
        check(info["CFBundleDisplayName"] == "Fixture" and info["CFBundleVersion"] == "9.9"
              and info["MinimumOSVersion"] == "7.0", "signed metadata")
        for entry in ("FRIcon60x60@2x.png", "Frameworks/Tweak.dylib", "embedded.mobileprovision"):
            check(packed.getinfo(app + entry).file_size > 0, "missing signed content " + entry)
    run("export", fixture, "platform_mismatch", "needs_attention", options={"signing": "keep"}, device_id=tv)
    check(request("GET", "apps/" + fixture + "/ipa") == original, "export modified the original")
    request("DELETE", "apps/" + fixture, 204)
    for kind in ("tweak", "icon", "certificate"):
        request("DELETE", "assets/" + assets[kind], 204, auth="browser")
    print("PASS  Real offline keep, ad hoc and self-signed exports, unchanged library and TV platform check")


def remove_device(request, slot, auth="bearer"):
    path = "devices/" + slot
    check(request("DELETE", path, 204, auth=auth) == b"", "device removal returned a body")
    stale = request("DELETE", path, 404, auth=auth)
    check(stale["error"]["code"] == "device_not_found", "stale device was not rejected")


def check_removal(request, compose, tablet, exports):
    # Both devices manage the same app. Removing the original must never promote
    # the next device to its pairing directory or its pinned address.
    status = setup_status(request, "default")
    check(status["enrolled"] and not status["enabled"] and not status["deviceWrites"], "removal permissions")
    other = setup_status(request, tablet)
    check(other["enrolled"] and other["address"] == "100.64.0.2", "missing tablet pairing")
    devices = request("GET", "devices")["devices"]
    history = request("GET", "operations")
    check({row["deviceId"] for row in history["installations"] if row.get("nextRefreshAt")} == {"default", tablet},
          "expected two active schedules before removal")
    source, = request("GET", "sources")["sources"]
    check(set(source["autoUpdateDevices"]) == {"default", tablet}, "missing automatic updates")

    def absent(path):
        compose("exec", "-T", "api", "test", "!", "-e", path)

    for slot, auth in [("default", "browser"), (tablet, "bearer")]:
        export = exports[slot]
        path = "operations/" + export
        check(request("GET", path)["deviceId"] == slot and request("GET", path + "/ipa"), "missing signed file")
        remove_device(request, slot, auth)
        devices = [d for d in devices if d["id"] != slot]
        check(request("GET", "devices")["devices"] == devices, "removal changed another device")
        for key in ("installations", "operations"):
            history[key] = [row for row in history[key] if row["deviceId"] != slot]
        check(request("GET", "operations") == history, "incorrect history or schedule after removal")
        request("GET", path, 404)
        request("GET", path + "/ipa", 404)
        absent("/state/exports/" + export + ".ipa")
        targets = [tablet] if slot == "default" else []
        check(request("GET", "sources")["sources"] ==
              [dict(source, autoUpdateDevices=targets, autoUpdate=bool(targets))], "incorrect subscription cleanup")
        if slot == "default":
            absent("/state/enrollment/ipad.plist")
            absent("/state/enrollment/approved-server.json")
            absent("/state/device-address.json")
            check(setup_status(request, tablet) == other, "tablet inherited the original pairing or address")
        else:
            absent("/state/devices/" + tablet)
    print("PASS  Original and paired device removal, busy and stale guards, scoped history, exports and schedules")


def smoke(tmp, browser=None, setup_browser=None):
    override = tmp / "isolation.json"
    config = {"services": {"api": {}}, "networks": {"storage": {"internal": True}}}
    mount_certificate(tmp / "certificates")
    config["services"]["api"] = {
        "environment": {"SIDELIGHT_CERTIFICATES_DIR": "/run/secrets/certificates",
                        "SIDELIGHT_CERTIFICATES_WORK_DIR": "/run/certificates"},
        # As Kubernetes gives an emptyDir to a Pod with an fsGroup.
        "tmpfs": ["/run/certificates:size=4m,uid=0,gid=65532,mode=2777"],
        "volumes": [{"type": "bind", "source": str(tmp / "certificates"),
                     "target": "/run/secrets/certificates", "read_only": True}]}
    override.write_text(json.dumps(config))

    def compose(*args, stdin=None, binary=False):
        command = ["docker", "compose", "-p", project, "-f", "compose.yaml", "-f", str(override), *args]
        output = subprocess.run(command, env=env, cwd=store["ROOT"], text=not binary, input=stdin,
                                check=True, timeout=100, stdout=subprocess.PIPE).stdout
        return output if binary else output.strip()

    def start(*services):
        compose(*store["UP"], *services)

    def verify_stand_in():
        # Never send a discovery request unless this project is actually using
        # the offline fixture. Recheck after each container replacement.
        helper = compose("exec", "-T", "api", "cat", "/usr/local/bin/sidelight-enroll", binary=True)
        check(helper == STAND_IN.encode(), "simulated TV helper not mounted")

    def restart():
        nonlocal port
        override.write_text(json.dumps(config))
        start("--force-recreate")
        host, port = compose("port", "web", "8080").rsplit(":", 1)
        check(host == "127.0.0.1", "nonlocal listener after restart")
        verify_stand_in()

    def save_fixture(path, data):
        compose("exec", "-T", "api", "tee", path, stdin=json.dumps(data))
        compose("exec", "-T", "api", "chmod", "0600", path)

    def check_logs():
        logs = compose("logs", "--no-color")
        secrets = (token, basic, "synthetic-session", "mock-browser-input", "wrong-fixture-password", "473829")
        check(all(value not in logs for value in secrets), "credentials in logs")

    def request(method, path, expected=200, data=None, auth="bearer", content_type="application/octet-stream"):
        headers = {}
        if auth == "bearer":
            headers["Authorization"] = "Bearer " + token
        if auth in ("browser", "no-origin"):
            headers.update({"Authorization": basic, "X-Sidelight-Client": "web"})
        if auth == "browser":
            headers["Origin"] = "http://127.0.0.1:" + port
        if isinstance(data, dict):
            headers["Content-Type"] = "application/json"
            data = json.dumps(data)
        elif data is not None:
            headers["Content-Type"] = content_type
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        try:
            conn.request(method, "/api/v1/" + path, data, headers)
            response = conn.getresponse()
            raw = response.read()
            allowed = expected if isinstance(expected, tuple) else (expected,)
            check(response.status in allowed, f"{path} got {response.status}, expected {expected}")
            check(token.encode() not in raw, "token exposed")
            if method != "HEAD" and response.getheader("Content-Type", "").startswith("application/json"):
                return json.loads(raw)
            return raw
        finally:
            conn.close()

    def device(device_id="default"):
        return next(d for d in request("GET", "devices")["devices"] if d["id"] == device_id)

    def run(action, app_id, code, status="succeeded", options=None, device_id="default", **flags):
        params = {"action": action, "appId": app_id, "deviceId": device_id}
        params.update(flags)
        if options:
            params["options"] = options
        job = request("POST", "operations", 202, params, "browser")
        finished = wait_for(lambda: request("GET", "operations/" + job["id"]),
                            lambda op: op["status"] not in ("queued", "running"),
                            "no worker response")
        check(finished["deviceId"] == device_id, "operation moved to another device")
        check((finished["status"], finished["code"]) == (status, code),
              f"{action} got {finished['status']} / {finished.get('code')}, expected {status} / {code}")
        return finished

    def installations():
        rows = request("GET", "operations")["installations"]
        by_device = {i["deviceId"]: i for i in rows}
        check(len(by_device) == len(rows), "duplicate managed bundle on a device")
        return by_device

    def add_device(name, platform):
        slot = request("POST", "devices", 201, {"name": name, "platform": platform}, "browser")
        check(slot["platform"] == platform and slot["name"] == name and not slot["ready"], "bad device slot")
        return slot["id"]

    try:
        start("api", "web")
        host, port = compose("port", "web", "8080").rsplit(":", 1)
        check(host == "127.0.0.1", "nonlocal listener")
        token = compose("exec", "-T", "api", store["SERVER"], "token")
        basic = "Basic " + base64.b64encode(("sidelight:" + token).encode()).decode()
        for method, path in [("GET", "operations"), ("POST", "operations"),
                             ("GET", "operations/example"), ("POST", "enrollment"),
                             ("GET", "operations/example/ipa"), ("DELETE", "assets/example"),
                             ("POST", "devices/default/tv-pairing"),
                             ("PUT", "installations/example"), ("DELETE", "installations/example")]:
            request(method, path, 401, auth=None)
        check_sources(request)
        check(device()["platform"] == "ios" and not device()["ready"], "missing setup state")
        tablet = add_device("Tablet", "ios")
        tv = add_device("Living room", "tvos")
        request("POST", "devices", 409, {"name": "tablet", "platform": "ios"}, "browser")
        check_setup(request, compose, tablet)
        if setup_browser is not None:
            setup_browser(port, basic)
        check_pairing(request, tv)
        check_mounted(request, run, compose)
        mend_certificate(tmp / "certificates/broken")
        assets = check_assets(request)
        asset = assets["entitlements"]
        check_exports(request, run, compose, tv, assets)
        check_mended(request, compose)
        email = "fixture@example.invalid"
        account = {"email": email, "first_name": "Fixture", "team_id": "ABCDE12345",
                   "adsid": "synthetic-id", "xcode_gs_token": "synthetic-session"}
        save_fixture("/state/config/Sidelight/accounts.json", {"selected_account": email, "accounts": {email: account}})
        listing = request("POST", "accounts", 200, {"action": "accounts"})
        selected, = listing["accounts"]
        check(selected["selected"] and selected["teamId"] == account["team_id"] and
              "synthetic-session" not in json.dumps(listing), "incorrect saved account view")
        request("POST", "accounts", 400, {"action": "revoke", "accountId": email,
                                          "certificateId": "fixture", "confirm": False}, "browser")
        for folder in ("/state/enrollment", "/state/devices/" + tablet):
            save_fixture(folder + "/approved-server.json", {"server": "fixture", "owner": 42})
            save_fixture(folder + "/ipad.plist", "synthetic-invalid-" + folder)
        check(device()["ready"] and not device(tablet)["ready"], "primary address applied to other devices")
        save_fixture("/state/devices/" + tablet + "/device-address.json", "100.64.0.2")
        check(device(tablet)["ready"] and not device(tv)["ready"], "independent addresses")
        repeat = request("POST", "setup", 200,
                         {"deviceId": "default", "action": "receive", "host": "store.example"}, "browser")
        check(repeat.get("code") == "not_configured", "receiver offered to replace existing pairing")
        original = ipa("1", plistlib.FMT_XML)
        first = request("POST", "apps", 201, original)["id"]
        update = ipa("2", plistlib.FMT_BINARY)
        second = request("POST", "apps", 201, update)["id"]
        for options in ({"removeUrlSchemes": True}, {"entitlementsId": asset}, {"signing": "adhoc"},
                        {"signing": "keep", "name": "Other"}, {"shareKey": True, "confirmShareKey": True}):
            request("POST", "operations", 400, {"action": "install", "appId": first,
                                                "deviceId": tablet, "options": options}, "browser")
        run("install", first, "enrollment_invalid", "needs_attention",
            options={"removedAddons": ["Share.appex"], "singleProfile": True})
        check(not request("GET", "operations")["installations"], "bad pairing accepted")
        check_logs()
        print("PASS  Independent addresses, revocation guard, invalid options and real enrollment refusal")

        fixture = tmp / "stand-in"
        fixture.write_text(STAND_IN)
        fixture.chmod(0o755)
        config["services"]["api"]["environment"] = {
            "SIDELIGHT_STAGING_DIR": "/staging",
            "SIDELIGHT_FOLLOWED_APP_MAX_MB": "-1", "SIDELIGHT_FOLLOWED_TOTAL_MAX_MB": "-1",
            "SIDELIGHT_NETWORK": "external", "SIDELIGHT_TAILSCALE_SOCKS5": "127.0.0.1:1055"}
        config["services"]["api"]["tmpfs"] = ["/staging:size=4m,uid=65532,gid=65532,mode=0700"]
        config["services"]["api"]["volumes"] = [
            {"type": "bind", "source": str(fixture),
             "target": "/usr/local/bin/sidelight-enroll", "read_only": True}]
        restart()
        check(device()["ready"] and device(tablet)["ready"], "lost devices")
        direct = add_device("Lab TV", "tvos")
        studio = add_device("Studio TV", "tvos")
        check_direct_pairing(request, compose, device, direct, studio)
        run("install", first, "installed")
        run("install", first, "installed", options={"entitlementsId": asset, "singleProfile": True}, device_id=tablet)
        # A user may replace an unmanaged app. An identifier already managed
        # on this device is reserved even with an explicit replacement flag.
        collision = ipa("1", plistlib.FMT_XML, "org.example.different")
        different = request("POST", "apps", 201, collision)["id"]
        before_conflict = request("GET", "operations")
        refused = request("POST", "operations", 409,
                          {"action": "install", "deviceId": tablet, "appId": different, "confirmReplace": True,
                           "options": {"identifier": "org.example.test.ABCDE12345"}}, "browser")
        check(refused["error"]["code"] == "app_conflict", "managed identifier accepted")
        check(before_conflict == request("GET", "operations"), "conflicting operation reached the queue")
        request("DELETE", "apps/" + different, 204)
        check(not any("identity" in row for row in before_conflict["installations"] + before_conflict["operations"]),
              "private pairing fingerprint returned")
        bad = request("POST", "operations", 422, {"unexpected": "private field"}, "browser")
        check(bad["error"]["code"] == "invalid_request" and "private field" not in str(bad),
              "request details leaked in framework rejection")
        print("PASS  Conflicting replacement stopped before queueing and private fields withheld")
        check_subscriptions(request, save_fixture, first, tablet, tv)
        request("DELETE", "assets/" + asset, 409, auth="browser")
        request("DELETE", "apps/" + first, 409)
        other = installations()[tablet]
        check(other["appId"] == first, "wrong tablet app")
        run("update", second, "updated")
        before = installations()["default"]
        check(before["appId"] == second and before["nextRefreshAt"], "missing automatic renewal")
        exported = run("export", first, "exported", options={"signing": "keep"}, device_id=tablet)
        download = "operations/" + exported["id"] + "/ipa"
        request("GET", download, 401, auth=None)
        check(request("GET", download) == original, "incorrect export bytes")
        restart()
        check(device()["ready"] and device(tablet)["ready"], "lost device after restart")
        check_external_tv(request, compose, device, direct, "100.64.0.31")
        check(not setup_status(request, studio)["enrolled"], "restart paired the wrong TV")
        check(installations() == {"default": before, tablet: other}, "lost or changed managed app")
        run("refresh", second, "refreshed")
        item = installations()["default"]
        check(item["expiresAt"] > before["expiresAt"], "expiry did not advance")
        managed = "installations/" + second + "?deviceId=default"
        request("DELETE", "installations/" + second + "?deviceId=" + tablet, 404)
        request("PUT", managed, 200, {"autoRefresh": False})
        check("nextRefreshAt" not in installations()["default"], "still scheduled")
        request("DELETE", managed, 204)
        check(installations() == {tablet: other}, "other device changed")
        request("DELETE", "installations/" + first + "?deviceId=" + tablet, 204)
        check(not installations(), "still managed")
        sharing = {"shareKey": True}
        run("export", first, "share_key_confirmation_required", "needs_attention", options=sharing)
        check(compose("exec", "-T", "api", "ls", "-A", "/staging/.sidelight-jobs") == "server.lock",
              "signing workspace left behind")
        confirmed = run("export", first, "exported", options=sharing, confirmShareKey=True)
        check(not confirmed.get("confirmShareKey"), "one-time consent persisted")
        run("export", first, "share_key_confirmation_required", "needs_attention", options=sharing)
        print("PASS  Simulated signing, two installations, pin, update, export, restart, refresh and scoped opt-out")
        if browser is not None:
            # The same app for Apple TV, with a bundle ID of its own.
            tv_copy = ipa("1", plistlib.FMT_XML, "org.example.test.tvos", "appletvos")
            tv_copy = request("POST", "apps", 201, tv_copy)["id"]
            browser(port, basic, first, second, tv_app=tv_copy)
            request("DELETE", "apps/" + tv_copy, 204)
            check_external_tv(request, compose, device, studio, "100.64.0.32")
            check_external_tv(request, compose, device, direct, "100.64.0.31")
            check_private(compose, ("038517", "938517", "login.tailscale.com/"))
        else:
            # The desktop browser flow already installed this version on Tablet.
            run("install", second, "installed", device_id=tablet)

        check_logs()  # Container replacement discards the login and TV test logs.
        run("install", second, "installed")
        feed = seed_subscription(save_fixture, second, "1.2")
        for target in ("default", tablet):
            request("POST", "sources", 200, {"action": "autoUpdate", "id": feed["id"],
                    "deviceId": target, "autoUpdate": True}, "browser")
        save_fixture("/state/device-address.json", "100.64.0.1")
        accounts_path = "/state/config/Sidelight/accounts.json"
        accounts = compose("exec", "-T", "api", "cat", accounts_path)
        shared = request("GET", "assets")
        check([item["id"] for item in shared["assets"]] == [asset], "shared signing file missing")
        config["services"]["api"]["environment"].update(
            SIDELIGHT_ALLOW_WEB_SETUP="0", SIDELIGHT_ALLOW_DEVICE_WRITES="0")
        restart()
        check_removal(request, compose, tablet, {"default": confirmed["id"], tablet: exported["id"]})
        for slot in (tv, studio):
            remove_device(request, slot)
        restart()
        check([one["id"] for one in request("GET", "devices")["devices"]] == [direct], "removed device returned")
        surviving = setup_status(request, direct)
        check(surviving["enrolled"] and surviving["address"] == "100.64.0.31", "surviving TV pairing changed")
        if browser is not None:
            browser(port, basic, last=direct)
        else:
            remove_device(request, direct)
            check(request("GET", "devices") == {"devices": []}, "last device was not removed")
            add_device("Lab TV", "tvos")
        fresh, = request("GET", "devices")["devices"]
        check(fresh["name"] == "Lab TV" and fresh["platform"] == "tvos" and fresh["id"] != direct,
              "re-added TV reused a deleted slot")
        # A delayed confirmation from an old tab must not remove the same-named replacement.
        stale = request("DELETE", "devices/" + direct, 404, auth="browser")
        check(stale["error"]["code"] == "device_not_found" and device(fresh["id"]) == fresh,
              "stale removal affected the replacement TV")
        setup = setup_status(request, fresh["id"])
        check(not setup["enrolled"] and not setup["address"], "re-added TV inherited private state")
        compose("exec", "-T", "api", "test", "!", "-e", "/state/devices/" + direct)
        # A malformed subscription file must not turn a refused removal into
        # a permanent outage. Then simulate a failure after the durable marker.
        sources = json.loads(compose("exec", "-T", "api", "cat", "/data/sources.json"))
        save_fixture("/data/sources.json", {"invalid": True})
        path = "devices/" + fresh["id"]
        request("DELETE", path, 503, auth="browser")
        check(device(fresh["id"]) == fresh, "failed preflight changed the device")
        registry = json.loads(compose("exec", "-T", "api", "cat", "/state/devices.json"))
        check(len(registry) == 1 and registry[0]["id"] == fresh["id"] and not registry[0].get("removing"),
              "failed preflight marked the device")
        registry[0]["removing"] = True
        save_fixture("/state/devices.json", registry)
        restart()
        pending = device(fresh["id"])
        check(not pending["ready"] and "Remove device" in pending["reason"], "missing removal retry")
        check(request("GET", "apps/" + first + "/ipa") == original, "incomplete removal blocked the library")
        save_fixture("/data/sources.json", sources)
        print("PASS  Broken subscriptions refused before deletion, library and retry available after restart")
        check_logs()
        remove_device(request, fresh["id"])
        restart()
        check(request("GET", "devices") == {"devices": []}, "empty registry did not survive restart")
        check(request("GET", "operations") == {"operations": [], "installations": []}, "device records returned")
        source, = request("GET", "sources")["sources"]
        check(source["id"] == feed["id"] and not source["autoUpdateDevices"], "source lost or still bound")
        check(request("GET", "apps/" + first + "/ipa") == original
              and request("GET", "apps/" + second + "/ipa") == update, "shared IPA changed")
        check(compose("exec", "-T", "api", "cat", accounts_path) == accounts, "shared account changed")
        check(request("GET", "assets") == shared, "shared signing file changed")
        request("DELETE", "assets/" + asset, 204, auth="browser")
        check(not request("GET", "assets")["assets"], "deleted asset still present")
        print("PASS  Last device removed, new setup required, empty registry and shared data preserved on restart")
        check_logs()
    finally:
        compose("down", "--volumes")


def web_flow(port, basic, first=None, second=None, last=None, tv_app=None):
    # Only the generated token for this isolated Compose project reaches Chrome.
    command = ["node", str(Path(__file__).with_name("test-web.cjs"))]
    pairing = base64.b64encode(synthetic_pairing()).decode() if not first and not last else None
    subprocess.run(command, input=json.dumps(dict(port=port, basic=basic, first=first, second=second, last=last,
                                                   tvApp=tv_app, pairing=pairing)),
                   text=True, check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", action="store_true", help="Also exercise Chrome with Node and Playwright")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as scratch:
        callback = web_flow if args.browser else None
        smoke(Path(scratch), browser=callback, setup_browser=callback)
