"""Exercise the three local images without the owner's desktop, account or device.

The worker has no network and the API uses internal networks. Exercise the
real account and setup sockets, cancel before pairing, then refuse invalid
enrollment. Substitute the signer/device command for the remaining operations.
"""
import argparse
import base64
import http.client
import io
import json
import plistlib
import re
import runpy
import subprocess
import tarfile
import tempfile
import time
from pathlib import Path


store = runpy.run_path(str(Path(__file__).with_name("test-store.py")))
check, ipa = store["check"], store["ipa"]
project = store["PROJECT"]
env = dict(store["ENV"], SIDELIGHT_DEVICE_ADDRESS="100.64.0.1",
           SIDELIGHT_ALLOW_WEB_SETUP="1", SIDELIGHT_ALLOW_DEVICE_WRITES="1")

# No code in a production image selects a test executor. Mount a stand-in over
# the binary for this test project only. Each simulated result has a new expiry.
STAND_IN = r"""#!/bin/sh
set -eu
if [ "$1" = inventory ]; then
    echo '{"status":"ok","model":"Fixture Phone","system":"iOS 18.0","developerMode":false,"apps":[{"bundleId":"org.example.test","name":"Sidelight Test","teamId":"ABCDE12345","version":"1.1","build":"1","server":false,"expiresAt":"2030-06-15T00:00:00Z"}],"profiles":[{"name":"Previous profile","bundleId":"org.example.test","teamId":"ABCDE12345","expiresAt":"2025-01-01T00:00:00Z","old":true}]}'
    exit 0
fi
if [ "$1" = control ]; then
    IFS= read -r request
    case "$request" in
        *'"action":"login"'*)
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
[ "$1" = execute ] && [ "$2" = /state/enrollment ] && [ -s "$4" ]
[ "$SIDELIGHT_TEAM_ID" = ABCDE12345 ]
grep -Fq "$(sha256sum "$4" | cut -d' ' -f1)" "$3"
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
    for path, method in [("/accounts", "post"), ("/setup", "post"), ("/sources", "get"), ("/sources", "post")]:
        op = spec["paths"][path][method]
        check(op.get("security", spec["security"]) and "401" in op["responses"], "schema auth " + path)
        request(method.upper(), path[1:], 401, auth=None)

    check(request("GET", "sources") == {"sources": []}, "new server has sources")
    # Direct IPA preview parses the link locally. Never request an external download.
    preview = {"action": "preview", "url": "https://example.invalid/test.ipa"}
    result = request("POST", "sources", 200, preview, "browser")
    check(result["kind"] == "ipa" and len(result["choices"]) == 1 and result["choices"][0]["key"],
          "direct IPA preview")
    preview["url"] = "http://example.invalid/test.ipa"
    rejected = request("POST", "sources", 400, preview, "browser")
    check(rejected["error"]["code"] == "invalid_link", "insecure source accepted")


def check_setup(request, compose):
    def setup(action, **fields):
        return request("POST", "setup", 200, dict(action=action, **fields), "browser")

    for path, action in (("accounts", "accounts"), ("setup", "status")):
        request("POST", path, 403, {"action": action}, "no-origin")
    accounts = request("POST", "accounts", 200, {"action": "accounts"}, "browser")
    check(accounts == {"status": "ok", "accounts": []}, "initial account list")
    initial = setup("status")
    check(initial["enabled"] and not initial["enrolled"] and not initial["linked"], "unexpected setup state")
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
    check(setup("receive", host="store.example").get("code") == "busy", "second receiver accepted")
    setup("cancel", setupId=session)
    end = wait_for(poll, lambda s: s.get("outcome") != "working", "cancel timed out")
    check(end["outcome"] == "cancelled" and end["step"] == "idle" and not end["enrolled"] and
          "pairingCode" not in end, "cancellation did not clear setup")
    compose("exec", "-T", "worker", "test", "!", "-e", "/jobs/enroll.sock")
    logs = compose("logs", "--no-color")
    private_values = (code, session, "login.tailscale.com/")
    check(all(value not in logs for value in private_values), "setup in logs")
    # Read the fresh test volumes as tar streams in memory, before importing any IPA.
    for folder in ("api:/data", "worker:/jobs", "worker:/state"):
        archive = compose("cp", folder, "-", binary=True)
        with tarfile.open(fileobj=io.BytesIO(archive)) as files:
            for item in files:
                content = files.extractfile(item).read() if item.isfile() else b""
                check(all(value.encode() not in content and value not in item.name for value in private_values),
                      "setup saved in " + folder)
    print("PASS  Private routes and schema, source preview, empty accounts, private receiver and cancellation")


def smoke(tmp, browser=None, setup_browser=None):
    override = tmp / "isolation.json"
    config = {"services": {"worker": {"network_mode": "none"}}, "networks": {"storage": {"internal": True}}}
    override.write_text(json.dumps(config))

    def compose(*args, stdin=None, binary=False):
        command = ["docker", "compose", "-p", project, "-f", "compose.yaml",
                   "-f", "compose.worker.yaml", "-f", str(override), *args]
        output = subprocess.run(command, env=env, cwd=store["ROOT"], text=not binary, input=stdin,
                                check=True, stdout=subprocess.PIPE).stdout
        return output if binary else output.strip()

    def start(*services):
        compose(*store["UP"], *services)

    def save_fixture(path, data):
        compose("exec", "-T", "worker", "tee", path, stdin=json.dumps(data))
        compose("exec", "-T", "worker", "chmod", "0600", path)

    def check_logs():
        logs = compose("logs", "--no-color")
        check(all(value not in logs for value in (token, basic, "synthetic-session", "mock-browser-input", "473829")), "credentials in logs")

    def request(method, path, expected=200, data=None, auth="bearer"):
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
            headers["Content-Type"] = "application/octet-stream"
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        try:
            conn.request(method, "/api/v1/" + path, data, headers)
            response = conn.getresponse()
            raw = response.read()
            check(response.status == expected, f"{path} got {response.status}, expected {expected}")
            check(token.encode() not in raw, "token exposed")
            return json.loads(raw) if raw else None
        finally:
            conn.close()

    def device():
        return request("GET", "devices")["devices"][0]

    def run(action, app_id, code, status="succeeded", options=None):
        params = {"action": action, "appId": app_id, "deviceId": target}
        if options:
            params["options"] = options
        job = request("POST", "operations", 202, params, "browser")
        finished = wait_for(lambda: request("GET", "operations/" + job["id"]),
                            lambda op: op["status"] not in ("queued", "running"),
                            "no worker response")
        check((finished["status"], finished["code"]) == (status, code), str(finished))

    try:
        # Initialize the job volume from the API image to exercise its ownership.
        start("api", "web")
        host, port = compose("port", "web", "8080").rsplit(":", 1)
        check(host == "127.0.0.1", "nonlocal listener")
        token = compose("exec", "-T", "api", "/sidelight-api", "token")
        basic = "Basic " + base64.b64encode(("sidelight:" + token).encode()).decode()
        for method, path in [("GET", "operations"), ("POST", "operations"),
                             ("GET", "operations/example"), ("POST", "enrollment"),
                             ("PUT", "installations/example"), ("DELETE", "installations/example")]:
            request(method, path, 401, auth=None)
        check_sources(request)
        check(not device()["ready"], "missing worker appeared ready")
        start("worker")
        wait_for(device, lambda d: d["id"] == "setup" and not d["ready"], "no setup state")
        check(compose("exec", "-T", "worker", "stat", "-c", "%a", "/jobs") == "700", "public jobs")
        check_setup(request, compose)
        if setup_browser is not None:
            setup_browser(port, basic)
        compose("exec", "-T", "worker", "mkdir", "-p", "/state/config/Sidelight")
        email = "fixture@example.invalid"
        account = {"email": email, "first_name": "Fixture", "team_id": "ABCDE12345",
                   "adsid": "synthetic-id", "xcode_gs_token": "synthetic-session"}
        save_fixture("/state/config/Sidelight/accounts.json", {"selected_account": email, "accounts": {email: account}})
        listing = request("POST", "accounts", 200, {"action": "accounts"})
        selected, = listing["accounts"]
        check(selected["selected"] and selected["teamId"] == account["team_id"] and
              "synthetic-session" not in json.dumps(listing), "incorrect saved account view")
        save_fixture("/state/enrollment/approved-server.json", {"server": "fixture", "owner": 42})
        compose("exec", "-T", "worker", "cp", "/etc/hostname", "/state/enrollment/ipad.plist")
        target = wait_for(device, lambda d: d["ready"], "no worker heartbeat")["id"]
        repeat = request("POST", "setup", 200, {"action": "receive", "host": "store.example"}, "browser")
        check(repeat.get("code") == "not_configured", "receiver offered to replace existing pairing")
        first = request("POST", "apps", 201, ipa("1", plistlib.FMT_XML))["id"]
        second = request("POST", "apps", 201, ipa("2", plistlib.FMT_BINARY))["id"]
        run("install", first, "enrollment_invalid", "needs_attention",
            options={"removedAddons": ["Share.appex"], "singleProfile": True})
        check(not request("GET", "operations")["installations"], "bad pairing accepted")
        check_logs()
        print("PASS  Private routes, API-first volume, worker setup and real Rust enrollment refusal")

        fixture = tmp / "stand-in"
        fixture.write_text(STAND_IN)
        fixture.chmod(0o755)
        config["services"]["worker"]["volumes"] = [
            {"type": "bind", "source": str(fixture),
             "target": "/usr/local/bin/sidelight-enroll", "read_only": True}]
        override.write_text(json.dumps(config))
        start("--force-recreate", "worker")
        wait_for(device, lambda d: d["ready"] and d["id"] == target, "worker replacement failed")
        run("install", first, "installed")
        request("DELETE", "apps/" + first, 409)
        run("update", second, "updated")
        before = request("GET", "operations")["installations"][0]
        check(before["appId"] == second and before["nextRefreshAt"], "missing automatic renewal")
        start("--force-recreate")
        host, port = compose("port", "web", "8080").rsplit(":", 1)
        wait_for(device, lambda d: d["ready"] and d["id"] == target, "lost device after restart")
        check(request("GET", "operations")["installations"] == [before], "lost managed app")
        run("refresh", second, "refreshed")
        item = request("GET", "operations")["installations"][0]
        check(item["expiresAt"] > before["expiresAt"], "expiry did not advance")
        managed = "installations/" + second
        request("PUT", managed, 200, {"autoRefresh": False})
        check("nextRefreshAt" not in request("GET", "operations")["installations"][0], "still scheduled")
        request("DELETE", managed, 204)
        check(not request("GET", "operations")["installations"], "still managed")
        print("PASS  Stand-in signer and device, install, pin, update, restart, refresh and opt-out")
        if browser is not None:
            browser(port, basic, first, second)
        check_logs()
    finally:
        compose("down", "--volumes")


def web_flow(port, basic, first=None, second=None):
    # Only the generated token for this isolated Compose project reaches Chrome.
    command = ["node", str(Path(__file__).with_name("test-web.cjs"))]
    subprocess.run(command, input=json.dumps(dict(port=port, basic=basic, first=first, second=second)),
                   text=True, check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", action="store_true", help="Also exercise Chrome with Node and Playwright")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as scratch:
        callback = web_flow if args.browser else None
        smoke(Path(scratch), browser=callback, setup_browser=callback)
