"""Exercise local store images using only a disposable volume and synthetic IPAs."""

import base64
import hashlib
import http.client
import io
import json
import os
from pathlib import Path
import plistlib
import subprocess
import uuid
import zipfile


ROOT = Path(__file__).resolve().parents[1]
SERVER = "/usr/local/bin/sidelight-server"
PROJECT = "sidelight-test-" + uuid.uuid4().hex[:14]
ENV = {k: v for k, v in os.environ.items() if not k.startswith(("COMPOSE_", "SIDELIGHT_"))}
ENV.update(COMPOSE_DISABLE_ENV_FILE="true", SIDELIGHT_PORT="0", SIDELIGHT_LIBRARY="library")
UP = ["up", "--no-build", "--pull", "never", "--wait", "--wait-timeout", "60"]


def compose(*args, capture_error=False):
    result = subprocess.run(
        ["docker", "compose", "-f", "compose.yaml", "-f", "-", "-p", PROJECT, *args],
        cwd=ROOT, env=ENV, check=True, text=True, timeout=100, stdout=subprocess.PIPE,
        input=json.dumps({"networks": {"storage": {"internal": True}}}),
        stderr=subprocess.PIPE if capture_error else None,
    )
    return result.stdout.strip()


def check(condition, label):
    if not condition:
        raise RuntimeError(label)


def ipa(build, fmt, bundle="org.example.test"):
    buf = io.BytesIO()
    metadata = {
        "CFBundleDisplayName": "Sidelight Test",
        "CFBundleIdentifier": bundle,
        "CFBundleShortVersionString": "1." + build,
        "CFBundleVersion": build,
        "CFBundlePackageType": "APPL",
        "CFBundleExecutable": "Test",
    }
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr("Payload/Test.app/Info.plist", plistlib.dumps(metadata, fmt=fmt))
        z.writestr("Payload/Test.app/Test", b"test data only")
        addon = "Share" if build == "1" else "New"
        for name in ["Widget", addon]:
            z.writestr("Payload/Test.app/PlugIns/" + name + ".appex/Info.plist",
                       plistlib.dumps({"CFBundleIdentifier": bundle + "." + name}, fmt=fmt))
        z.writestr("Payload/Test.app/Fixture", bytes(4 * 1024 * 1024))
    return buf.getvalue()


def web_port():
    host, port = compose("port", "web", "8080").rsplit(":", 1)
    check(host == "127.0.0.1", "expected a loopback-only web server")
    return int(port)


def smoke():
    compose(*UP, "api")
    compose("exec", "-T", "-e", "SIDELIGHT_TOKEN_FILE=/missing", "api", SERVER, "healthcheck")
    token = compose("exec", "-T", "api", SERVER, "token")
    check(len(token) == 64, "token length")
    # A second process must fail before opening the same library.
    try:
        compose("exec", "-T", "api", SERVER, capture_error=True)
    except subprocess.CalledProcessError as exc:
        check("run only one server" in exc.stderr, "second process failed for the wrong reason")
    else:
        raise RuntimeError("a second writer started")

    compose(*UP)
    port = web_port()

    def request(method, path, expected=200, body=None, auth=True, headers=None):
        h = dict(headers or {})
        if auth:
            h["Authorization"] = "Bearer " + token
        if body is not None:
            h.setdefault("Content-Type", "application/octet-stream")
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
        try:
            conn.request(method, path, body, h)
            res = conn.getresponse()
            data = res.read()
            allowed = expected if isinstance(expected, tuple) else (expected,)
            check(res.status in allowed, f"{method} {path}: got {res.status}, wanted {expected}")
            check(token.encode() not in data, "token leaked in response")
            if expected == 401:
                check(res.getheader("WWW-Authenticate"), "missing auth challenge")
            if method == "HEAD":
                return data
            if res.getheader("Content-Type", "").startswith("application/json"):
                return json.loads(data)
            return data
        finally:
            conn.close()

    basic = "Basic " + base64.b64encode(("sidelight:" + token).encode()).decode()
    browser = {"Authorization": basic}
    assets = ROOT / "apps/sidelight-web/public"
    # The sign-in page has to open before anyone is signed in. Nothing else may.
    public = {"signin.js", "handoff.js", "app.css", "icon.png"}
    for asset in assets.iterdir():
        url = "/" + asset.name
        if asset.name in public:
            check(request("GET", url, auth=False) == asset.read_bytes(), f"public {url}")
            request("POST", url, 401, b"", auth=False)
        else:
            request("GET", url, 401, auth=False)
        check(request("GET", url, auth=False, headers=browser) == asset.read_bytes(), f"stale {url}")
    for url in ["/", "/unknown", "/healthz/", "/api/v1/openapi.json/extra", "/api/v1/session",
                "/api/v1/capabilities", "/api/v1/devices", "/api/v1/unknown"]:
        request("GET", url, 401, auth=False)
        request("HEAD", url, 401, auth=False)
        request("GET", url, 401, auth=False, headers={"Authorization": "Bearer wrong"})
    check(request("GET", "/signin", auth=False) == (assets/"signin.html").read_bytes(), "public sign-in page")
    request("HEAD", "/signin", auth=False)
    request("GET", "/signin/", 401, auth=False)
    for url in ("/api/v1/auth/login", "/api/v1/auth/callback"):
        request("GET", url, 404, auth=False)  # no identity provider here
    check(request("GET", "/api/v1/me") == {"mode": "token", "role": "admin", "user": None}, "token mode")
    check(request("GET", "/", auth=False, headers=browser) == (assets/"index.html").read_bytes(), "index")
    for url in ("/healthz", "/api/v1/openapi.json"):
        request("HEAD", url, auth=False)
        request("POST", url, 401, auth=False)
        request("GET", url, auth=False, headers={"Authorization": "Bearer wrong"})
    check(request("GET", "/healthz", auth=False) == {"status": "ok"}, "anonymous health check")
    request("GET", "/api/v1/session", 204, auth=False, headers=browser)
    spec = request("GET", "/api/v1/openapi.json", auth=False)
    check(spec == json.loads((ROOT / "apps/sidelight-server/openapi.json").read_text()), "API spec")
    path = "/api/v1/apps"
    request("GET", path, 401, auth=False)
    request("POST", path, 401, b"bad", auth=False)
    request("POST", path, 403, b"bad", auth=False, headers=browser)
    web = {**browser, "X-Sidelight-Client": "web", "Origin": f"http://127.0.0.1:{port}"}
    request("POST", path, 403, b"bad", auth=False, headers={**web, "Sec-Fetch-Site": "cross-site"})
    request("POST", path, 422, b"broken")
    check(request("GET", path) == {"apps": []}, "empty library")
    caps = request("GET", "/api/v1/capabilities")
    check(caps["version"] == "v1" and caps["uploadLimitBytes"] == 1073741824 and caps["reason"],
          "capability metadata")
    device, = request("GET", "/api/v1/devices")["devices"]
    check(device["id"] == "default" and device["platform"] == "ios" and not device["ready"],
          "expected a fresh, unpaired default iOS device")
    for folder in ("/data", "/state", "/state/devices", "/state/config", "/state/tmp", "/state/enrollment",
                   "/state/assets", "/state/exports"):
        check(compose("exec", "-T", "api", "stat", "-c", "%u:%g:%a", folder) == "65532:65532:700",
              "unexpected ownership or permissions on " + folder)
    original = ipa("1", plistlib.FMT_XML)
    updated = ipa("2", plistlib.FMT_BINARY)
    first = request("POST", path, 201, original, auth=False, headers=web)
    second = request("POST", path, 201, updated)
    check(first.get("addons") == ["Share.appex", "Widget.appex"], "first add-on list")
    check(second.get("addons") == ["New.appex", "Widget.appex"], "updated add-on list")
    check(second["id"] == hashlib.sha256(updated).hexdigest(), "incorrect IPA digest")
    check(second["sizeBytes"] == len(updated), "incorrect size")
    request("POST", path, 409, updated)
    check(request("GET", path)["apps"] == [second, first], "ordering or metadata")
    for action in ("install", "refresh", "update", "export"):
        job = json.dumps({"action": action, "appId": second["id"], "deviceId": "default"})
        response = request("POST", "/api/v1/operations", (403, 409, 422), job.encode(),
                           headers={"Content-Type": "application/json"})
        check(response["error"]["code"], "disabled operation did not explain the refusal")
    check(not request("GET", "/api/v1/operations")["installations"], "unexpected installation")
    print("PASS  Rust server, matching assets, private proxy, browser writes and disabled operations")
    first_path = path + "/" + first["id"]
    second_path = path + "/" + second["id"]
    stable = "/api/v1/bundles/org.example.test/ipa"
    request("GET", stable, 401, auth=False)
    request("GET", stable, 404)
    request("PUT", second_path + "/default", 401, auth=False)
    request("PUT", second_path + "/default", 204, auth=False, headers=web)
    check(request("GET", stable) == updated, "new default")
    request("PUT", first_path + "/default", 204)
    request("DELETE", second_path + "/default", 409)
    request("DELETE", first_path, 409)
    first["isDefault"] = True
    check(request("GET", stable, auth=False, headers=browser) == original, "rollback")
    check(request("GET", stable, headers={"Range": "bytes=0-20", "If-Range": '"' + second["id"] + '"'}) == original,
          "mixed versions across a resumed download")

    # Replace both containers, including their writable layers. Reuse only
    # this test project's named volumes and the token from the first process.
    compose(*UP, "--force-recreate")
    port = web_port()
    check(request("GET", path)["apps"] == [second, first], "library or token lost")
    check(request("GET", stable) == original, "distribution rollback lost")
    request("DELETE", first_path + "/default", 204)
    request("GET", stable, 404)
    request("DELETE", first_path, 401, auth=False)
    request("DELETE", first_path, 204)
    request("GET", first_path, 404)
    check(request("GET", path)["apps"] == [second], "deleted wrong version")
    check(request("GET", second_path) == second, "metadata mismatch after restart")
    download = second_path + "/ipa"
    check(request("GET", download) == updated, "download mismatch")
    check(request("GET", download, 206, headers={"Range": "bytes=2-12"}) == updated[2:13], "range")
    request("GET", download, 416, headers={"Range": "bytes=999999999-"})
    logs = compose("logs", "--no-color")
    check(token not in logs and basic not in logs, "credentials in logs")
    print("PASS  Replacement, token reuse, distribution rollback, byte ranges and version-specific deletion")


if __name__ == "__main__":
    try:
        smoke()
    finally:
        # Never remove the user's default project, containers or library.
        compose("down", "--volumes")
