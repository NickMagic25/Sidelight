"""Exercise the three local images without the owner's desktop, account or device.

The worker has no network. First use the production executor to refuse an
invalid enrollment. Then substitute only the signer/device command, on a
throwaway worker, to check the rest of the request and recovery path.
"""
import base64
import http.client
import json
import plistlib
import runpy
import subprocess
import tempfile
import time
from pathlib import Path


store = runpy.run_path(str(Path(__file__).with_name("test-store.py")))
check, ipa = store["check"], store["ipa"]
project = store["PROJECT"]
env = dict(store["ENV"], SIDELIGHT_DEVICE_ADDRESS="100.64.0.1",
           SIDELIGHT_TEAM_ID="ABCDE12345", SIDELIGHT_ALLOW_DEVICE_WRITES="1")

# No code in a production image selects a test executor. Mount a stand-in over
# the binary for this test project only. Each simulated result has a new expiry.
STAND_IN = r"""#!/bin/sh
set -eu
[ "$1" = execute ] && [ "$2" = /state/enrollment ] && [ -s "$4" ]
grep -Fq "$(sha256sum "$4" | cut -d' ' -f1)" "$3"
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


def smoke(tmp, browser=None):
    override = tmp / "isolation.json"
    config = {"services": {"worker": {"network_mode": "none"}}}
    override.write_text(json.dumps(config))

    def compose(*args):
        command = ["docker", "compose", "-p", project, "-f", "compose.yaml",
                   "-f", "compose.worker.yaml", "-f", str(override), *args]
        return subprocess.run(command, env=env, cwd=store["ROOT"], text=True,
                              check=True, stdout=subprocess.PIPE).stdout.strip()

    def start(*services):
        compose(*store["UP"], *services)

    def request(method, path, expected=200, data=None, auth="bearer"):
        headers = {}
        if auth == "bearer":
            headers["Authorization"] = "Bearer " + token
        if auth == "browser":
            headers.update({"Authorization": basic, "X-Sidelight-Client": "web"})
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

    def run(action, app_id, code, status="succeeded"):
        params = {"action": action, "appId": app_id, "deviceId": target}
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
        check(not device()["ready"], "missing worker appeared ready")
        start("worker")
        wait_for(device, lambda d: d["id"] == "setup" and not d["ready"], "no setup state")
        check(compose("exec", "-T", "worker", "stat", "-c", "%a", "/jobs") == "700", "public jobs")
        compose("exec", "-T", "worker", "mkdir", "-p", "/state/config/Sidelight")
        for path in ("enrollment/approved-server.json", "config/Sidelight/accounts.json"):
            compose("exec", "-T", "worker", "touch", "/state/" + path)
        compose("exec", "-T", "worker", "cp", "/etc/hostname", "/state/enrollment/ipad.plist")
        target = wait_for(device, lambda d: d["ready"], "no worker heartbeat")["id"]
        first = request("POST", "apps", 201, ipa("1", plistlib.FMT_XML))["id"]
        second = request("POST", "apps", 201, ipa("2", plistlib.FMT_BINARY))["id"]
        run("install", first, "enrollment_invalid", "needs_attention")
        check(not request("GET", "operations")["installations"], "bad pairing accepted")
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
        logs = compose("logs", "--no-color")
        check(token not in logs and basic not in logs, "credentials in logs")
    finally:
        compose("down", "--volumes")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as scratch:
        smoke(Path(scratch))
