#!/usr/bin/env python3
"""Upgrade only generated volumes from the previous three local images.

Run before removing the old sidelight-api:local and sidelight-worker:local
images. Both versions use the same disposable project, with no external server
access. No caller-supplied volume names, credentials or pairings are accepted.
"""

import argparse
from datetime import datetime
import http.client
import json
from pathlib import Path
import plistlib
import re
import runpy
import subprocess
import tempfile

STORE = runpy.run_path(str(Path(__file__).with_name("test-store.py")))
WORKER = runpy.run_path(str(Path(__file__).with_name("test-worker.py")))
check = STORE["check"]
PROJECT = STORE["PROJECT"]
ROOT = STORE["ROOT"]
PAIRING = "synthetic-pairing-only"
SERVER = "/usr/local/bin/sidelight-server"


class LegacyHistoryError(RuntimeError):
    """The previous API strictly rejects fields added by the Rust server."""


def run(tmp, prepare_only, check_downgrade):
    signer = tmp / "stand-in"
    signer.write_text(WORKER["STAND_IN"])
    signer.chmod(0o755)
    legacy = tmp / "legacy.json"
    restricted = {"read_only": True, "cap_drop": ["ALL"], "security_opt": ["no-new-privileges:true"]}
    legacy.write_text(json.dumps({
        "services": {
            "api": {**restricted, "image": "sidelight-api:local", "networks": ["library"],
                    "environment": {"SIDELIGHT_JOBS_DIR": "/jobs"}, "volumes": ["library:/data", "jobs:/jobs"]},
            "worker": {**restricted, "image": "sidelight-worker:local", "network_mode": "none",
                       "environment": {"SIDELIGHT_DEVICE_ADDRESS": "100.64.0.1", "SIDELIGHT_ALLOW_DEVICE_WRITES": "1"},
                       "volumes": ["worker-state:/state", "jobs:/jobs",
                                   f"{signer}:/usr/local/bin/sidelight-enroll:ro"]},
            "web": {**restricted, "image": "sidelight-web:local", "networks": ["default", "library"],
                    "ports": ["127.0.0.1::8080"], "tmpfs": ["/tmp:size=4m,mode=1777,noexec,nosuid,nodev"]},
        },
        "networks": {"library": {"internal": True}},
        "volumes": {"library": {}, "jobs": {}, "worker-state": {}},
    }))
    isolated = tmp / "isolated.json"
    isolated.write_text(json.dumps({"networks": {"storage": {"internal": True}}}))
    env = dict(STORE["ENV"], SIDELIGHT_DEVICE_ADDRESS="100.64.0.1", SIDELIGHT_ALLOW_DEVICE_WRITES="1")

    def compose(*args, stdin=None):
        files = ["-f", str(legacy)] if old else ["-f", "compose.yaml", "-f", str(isolated)]
        result = subprocess.run(["docker", "compose", "-p", PROJECT, *files, *args], cwd=ROOT,
                                env=env, input=stdin, text=True, stdout=subprocess.PIPE,
                                check=True, timeout=100)
        return result.stdout.strip()

    def start():
        try:
            compose(*STORE["UP"])
        except subprocess.CalledProcessError as err:
            diagnostics = compose("logs", "--no-color", "api").splitlines()
            if old and any('open operation history: json: unknown field "identity"' in line for line in diagnostics):
                raise LegacyHistoryError from err
            messages = [line.partition("Error: ")[2] for line in diagnostics if "Error: " in line]
            if messages:
                reason = re.sub(r"[a-f0-9]{32,}", "[redacted]", messages[-1])
                raise RuntimeError("API failed to start: " + reason) from err
            raise
        host, port = compose("port", "web", "8080").rsplit(":", 1)
        check(host == "127.0.0.1", "expected a loopback-only server")
        return int(port)

    def read_token():
        return compose("exec", "-T", "api", "/sidelight-api" if old else SERVER, "token")

    def call(method, path, status=200, body=None):
        headers = {"Authorization": "Bearer " + token}
        if isinstance(body, dict):
            headers["Content-Type"] = "application/json"
            body = json.dumps(body)
        elif body is not None:
            headers["Content-Type"] = "application/octet-stream"
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=20)
        try:
            conn.request(method, "/api/v1/" + path, body, headers)
            res = conn.getresponse()
            data = res.read()
            check(res.status == status, f"{method} {path} returned {res.status}")
            return json.loads(data) if res.getheader("Content-Type", "").startswith("application/json") else data
        finally:
            conn.close()

    def write_fixture(path, data):
        compose("exec", "-T", "worker", "tee", path, stdin=data)
        compose("exec", "-T", "worker", "chmod", "0600", path)

    def verify():
        check(read_token() == token, "owner token changed")
        check(call("GET", "bundles/org.example.test/ipa") == ipa, "default archive bytes changed")
        check(call("GET", "apps")["apps"][0]["id"] == app, "archive ID changed")
        WORKER["wait_for"](lambda: call("GET", "devices")["devices"],
                           lambda rows: any(d["id"] == device and d["ready"] for d in rows), "old device ID lost")
        record, = call("GET", "operations")["installations"]
        for key in ("appId", "deviceId", "installedBundleId", "autoRefresh"):
            check(record[key] == scheduled[key], "changed installation field " + key)
        for key in ("expiresAt", "nextRefreshAt"):
            check(datetime.fromisoformat(record[key].replace("Z", "+00:00")) ==
                  datetime.fromisoformat(scheduled[key].replace("Z", "+00:00")), "changed schedule " + key)
        service = "worker" if old else "api"
        check(compose("exec", "-T", service, "cat", "/state/enrollment/ipad.plist") == PAIRING, "pairing changed")
        if not old:
            folder = compose("exec", "-T", "api", "stat", "-c", "%u:%g:%a", "/state/config/Sidelight")
            check(folder == "65532:65532:700", "CLI settings folder not secured")
            accounts = call("POST", "accounts", body={"action": "accounts"})["accounts"]
            check(len(accounts) == 1 and accounts[0]["selected"] and accounts[0]["teamId"] == "ABCDE12345",
                  "old account selection lost")

    old = True
    try:
        port = start()
        token = read_token()
        email = "fixture@example.invalid"
        account = {"email": email, "first_name": "Fixture", "team_id": "ABCDE12345",
                   "adsid": "synthetic-id", "xcode_gs_token": "synthetic-session"}
        # Reproduce actual directory ownership and modes from a terminal login.
        compose("exec", "-T", "worker", "sidelight-cli", "account", "list")
        mode = compose("exec", "-T", "worker", "stat", "-c", "%u:%g:%a", "/state/config/Sidelight")
        print("Legacy CLI created /state/config/Sidelight with", mode)
        write_fixture("/state/config/Sidelight/accounts.json",
                      json.dumps({"selected_account": email, "accounts": {email: account}}))
        write_fixture("/state/enrollment/approved-server.json", '{"server":"fixture","owner":42}')
        write_fixture("/state/enrollment/ipad.plist", PAIRING)
        device = WORKER["wait_for"](lambda: call("GET", "devices")["devices"][0], lambda d: d["ready"],
                                    "legacy worker did not load synthetic state")["id"]
        ipa = STORE["ipa"]("1", plistlib.FMT_XML)
        app = call("POST", "apps", 201, ipa)["id"]
        call("PUT", "apps/" + app + "/default", 204)
        job = call("POST", "operations", 202, {"action": "install", "deviceId": device, "appId": app,
                                               "autoRefresh": True})
        result = WORKER["wait_for"](lambda: call("GET", "operations/" + job["id"]),
                                    lambda op: op["status"] not in ("queued", "running"), "legacy operation pending")
        check(result["status"] == "succeeded", "legacy stand-in install failed")
        scheduled, = call("GET", "operations")["installations"]
        check(scheduled["autoRefresh"] and scheduled["nextRefreshAt"], "legacy schedule missing")
        verify()
        print("PASS  Legacy images created a synthetic pairing, archive, default and scheduled installation")
        if prepare_only:
            return
        compose("down")
        old = False
        port = start()
        verify()
        print("PASS  Rust server secured CLI settings and retained account, token, pairing, ID, archive, default and schedule")
        if check_downgrade:
            # Confirm the documented rollback limit on these disposable volumes only.
            compose("down")
            old = True
            try:
                start()
            except LegacyHistoryError:
                print("PASS  Old API refused the new identity field. Rollback requires pre-upgrade backups.")
            else:
                raise RuntimeError("old API accepted new history, recheck the documented rollback limit")
    finally:
        try:
            if not old:
                compose("down", "--volumes")
        finally:
            old = True
            compose("down", "--volumes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--prepare-only", action="store_true", help="Verify the old fixture and remove it")
    mode.add_argument("--check-downgrade", action="store_true", help="Confirm the old API rejects upgraded history")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as scratch:
        run(Path(scratch), args.prepare_only, args.check_downgrade)
