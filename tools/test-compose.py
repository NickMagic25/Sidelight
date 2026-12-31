#!/usr/bin/env python3
"""Check the Compose files. --docker also runs them, with local Sidelight images only."""

import argparse
import base64
from http.client import HTTPConnection
from ipaddress import ip_address
import json
import os
from pathlib import Path
import re
import select
import subprocess
import tempfile
import time
import uuid

import yaml

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SERVER = "/usr/local/bin/sidelight-server"
IMAGES = "ghcr.io/second-light/"


def check_embedded(env):
    assert env.get("SIDELIGHT_NETWORK", "embedded") == "embedded"
    assert not any(k.startswith("SIDELIGHT_TAILSCALE_") for k in env)


def docker(*args, timeout=25, **kwargs):
    return subprocess.check_output(["docker", *args], timeout=timeout, **kwargs).strip()


def compose_env():
    # Do not read the owner's service settings, .env or secret files.
    return {k: v for k, v in os.environ.items() if not k.startswith(("SIDELIGHT_", "COMPOSE_"))}


def check_sidecar(model, env):
    services = model["services"]
    api, web, sidecar = services["api"], services["web"], services["tailscale"]
    assert all(not c.get("ports") and not c.get("expose") for c in services.values())
    assert not sidecar.get("privileged") and not sidecar.get("devices") and not sidecar.get("cap_add")
    holder = services["network"]
    assert set(holder["networks"]) == {"storage"}
    assert holder["image"] == sidecar["image"] and holder["entrypoint"] == ["/bin/sleep", "infinity"]
    assert holder["init"] and holder["read_only"] and holder["user"] == "65532:65532"
    assert not any(holder.get(k) for k in ("volumes", "secrets", "environment", "privileged", "cap_add"))
    # Compose before 5.0.2 can't `--wait` for a container whose health check is switched off.
    assert not any("healthcheck" in c for c in services.values())
    for c in (api, web, sidecar):
        assert c["network_mode"] == "service:network" and not c.get("networks")
        assert c["depends_on"]["network"]["restart"]
    assert api["environment"]["SIDELIGHT_NETWORK"] == "external"
    assert "SIDELIGHT_TAILSCALE_SERVICES" not in api["environment"]
    assert api["environment"]["SIDELIGHT_LISTEN"] == "127.0.0.2:8080"
    assert web["environment"] == {"SIDELIGHT_WEB_BIND": "127.0.0.2", "SIDELIGHT_WEB_PORT": "8081",
                                  "SIDELIGHT_API_UPSTREAM": api["environment"]["SIDELIGHT_LISTEN"]}
    proxy = api["environment"]["SIDELIGHT_TAILSCALE_SOCKS5"]
    assert proxy == "127.0.0.2:1055"
    assert re.fullmatch(r"tailscale/tailscale:v\d+\.\d+\.\d+@sha256:[a-f0-9]{64}", sidecar["image"])
    assert sidecar["environment"] == {
        "TS_HOSTNAME": env.get("SIDELIGHT_TAILSCALE_HOSTNAME", "sidelight"),
        "TS_AUTHKEY": "file:/run/secrets/tailscale_authkey", "TS_AUTH_ONCE": "true",
        "TS_STATE_DIR": "/var/lib/tailscale", "TS_USERSPACE": "true", "TS_ACCEPT_DNS": "false",
        "TS_SOCKS5_SERVER": proxy, "TS_SERVE_CONFIG": "/config/serve.json",
    }
    assert model["secrets"]["tailscale_authkey"]["file"] == env["SIDELIGHT_TAILSCALE_AUTHKEY_FILE"]
    key, = sidecar["secrets"]
    assert key["source"] == "tailscale_authkey"
    assert key.get("target", key["source"]) in {"tailscale_authkey", "/run/secrets/tailscale_authkey"}
    mounts = {v["target"]: v for v in sidecar["volumes"]}
    assert set(mounts) == {"/config", "/var/lib/tailscale"}
    state = mounts["/var/lib/tailscale"]
    assert state["type"] == "volume" and state["source"] == "tailscale-state" and not state.get("read_only")
    config = mounts["/config"]
    assert config["type"] == "bind" and config["read_only"]
    directory = Path(config["source"])
    assert directory == ROOT / "deploy/tailscale"
    assert json.loads((directory / "serve.json").read_text()) == {
        "TCP": {"443": {"HTTPS": True}},
        "Web": {"${TS_CERT_DOMAIN}:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.2:8081"}}}},
    }


def check_compose(s3, external=False):
    env = compose_env()
    unlimited = dict.fromkeys(("SIDELIGHT_FOLLOWED_MAX_APPS", "SIDELIGHT_FOLLOWED_APP_MAX_MB",
                               "SIDELIGHT_FOLLOWED_TOTAL_MAX_MB", "SIDELIGHT_FOLLOWED_TOTAL_MAX_RELEASES"), "-1")
    env.update(unlimited, SIDELIGHT_FOLLOWED_APP_MAX_RELEASES="5")
    files = ["compose.yaml"]
    config = ["compose", "--env-file", os.devnull, "config", "--format", "json"]
    if external:
        files.append("compose.tailscale.yaml")
        env["COMPOSE_FILE"] = os.pathsep.join(files)
        if not s3:
            missing = subprocess.run(["docker", *config], cwd=ROOT, env=env, capture_output=True, timeout=15)
            assert missing.returncode and b"SIDELIGHT_TAILSCALE_AUTHKEY_FILE" in missing.stderr
        else:
            env["SIDELIGHT_TAILSCALE_HOSTNAME"] = "fixture-store"
        env["SIDELIGHT_TAILSCALE_AUTHKEY_FILE"] = "/unused/auth-key"
    if s3:
        files.append("compose.s3.yaml")
        env.update(SIDELIGHT_S3_BUCKET="fixture", SIDELIGHT_S3_REGION="fixture",
                   SIDELIGHT_S3_ENDPOINT="https://storage.example.invalid", SIDELIGHT_ALLOW_WEB_SETUP="1",
                   SIDELIGHT_S3_ACCESS_KEY_FILE="/unused/access-key", SIDELIGHT_S3_SECRET_KEY_FILE="/unused/secret-key")
    env["COMPOSE_FILE"] = os.pathsep.join(files)
    model = json.loads(docker(*config, cwd=ROOT, env=env))
    staging_env = dict(env, COMPOSE_FILE=os.pathsep.join([*files, "compose.staging.yaml"]),
                       SIDELIGHT_STAGING_DIR="/unused/staging")
    staged = json.loads(docker(*config, cwd=ROOT, env=staging_env))
    staged_api = staged["services"]["api"]
    assert staged_api["environment"].pop("SIDELIGHT_STAGING_DIR") == "/staging"
    mount, = (v for v in staged_api["volumes"] if v["target"] == "/staging")
    assert mount["type"] == "bind" and mount["source"] == "/unused/staging"
    assert not mount.get("bind", {}).get("create_host_path")
    staged_api["volumes"].remove(mount)
    assert staged == model
    assert set(model["services"]) == ({"api", "web", "tailscale", "network"} if external else {"api", "web"})
    api, web = model["services"]["api"], model["services"]["web"]
    assert unlimited.items() <= api["environment"].items()
    assert api["environment"]["SIDELIGHT_FOLLOWED_APP_MAX_RELEASES"] == "5"
    assert "ports" not in api and api["image"] == IMAGES + "sidelight-server:latest"
    assert web["image"] == IMAGES + "sidelight-web:latest"
    assert {v["target"]: v["source"] for v in api["volumes"]} == {"/data": "library", "/state": "worker-state"}
    assert set(model["volumes"]) == ({"library", "worker-state", "tailscale-state"} if external
                                     else {"library", "worker-state"})
    assert not web.get("volumes") and web["depends_on"]["api"]["condition"] == "service_healthy"
    for c in model["services"].values():
        assert c["cap_drop"] == ["ALL"] and c["security_opt"] == ["no-new-privileges:true"]
    assert all("pull_policy" not in c and c["read_only"] for c in (api, web))
    assert not model["networks"]["storage"].get("internal")
    if external:
        check_sidecar(model, env)
        tv_files = [*files[:2], "compose.apple-tv.yaml", *files[2:]]
        env["COMPOSE_FILE"] = os.pathsep.join(tv_files)
        missing = subprocess.run(["docker", *config], cwd=ROOT, env=env, capture_output=True, timeout=15)
        assert missing.returncode and b"SIDELIGHT_TV_LAN" in missing.stderr
        env["SIDELIGHT_TV_LAN"] = "fixture-lan"
        lan = json.loads(docker(*config, cwd=ROOT, env=env))
        attached = lan["networks"].pop("tv-lan")
        assert attached["external"] and attached["name"] == "fixture-lan"
        routes = lan["services"]["network"]["networks"]
        assert set(routes) == {"storage", "tv-lan"}
        assert routes["storage"]["gw_priority"] > (routes["tv-lan"] or {}).get("gw_priority", 0)
        lan["services"]["network"]["networks"] = model["services"]["network"]["networks"]
        assert lan == model
    else:
        check_embedded(api["environment"])
        port, = web["ports"]
        assert port["host_ip"] == "127.0.0.1" and port["target"] == 8080 and port["published"] == "8787"
        assert "storage" in api["networks"]
        assert api["environment"]["SIDELIGHT_LISTEN"] == "0.0.0.0:8080"
    assert api["environment"]["SIDELIGHT_ALLOW_WEB_SETUP"] == ("1" if s3 else "0")
    assert not api["environment"]["SIDELIGHT_TEAM_ID"] and not api["environment"]["SIDELIGHT_DEVICE_ADDRESS"]
    assert "SIDELIGHT_JOBS_DIR" not in api["environment"]
    for flag in ("SIDELIGHT_ALLOW_DEVICE_WRITES", "SIDELIGHT_ALLOW_NEW_CERTIFICATE"):
        assert api["environment"][flag] == "0"
    assert not web.get("secrets")
    assert {s["source"] for s in api.get("secrets", [])} == ({"s3_access_key", "s3_secret_key"} if s3 else set())
    assert (api["environment"].get("SIDELIGHT_STORAGE") == "s3") == s3
    print("PASS Compose", "+".join(files), "listeners, API egress and secret isolation")


def check_settings_file():
    """The guides keep settings in .env, so a later `up` in a new terminal can't lose them."""
    settings = {"SIDELIGHT_ALLOW_DEVICE_WRITES": "1", "SIDELIGHT_TEAM_ID": "ABCDE12345"}
    with tempfile.TemporaryDirectory() as folder:
        for name in ("compose.yaml", "compose.tailscale.yaml"):
            (Path(folder) / name).write_text((ROOT / name).read_text())
        lines = {"COMPOSE_FILE": "compose.yaml:compose.tailscale.yaml",
                 "SIDELIGHT_TAILSCALE_AUTHKEY_FILE": "/unused/auth-key", **settings}
        (Path(folder) / ".env").write_text("".join(f"{k}={v}\n" for k, v in lines.items()))
        model = json.loads(docker("compose", "config", "--format", "json", cwd=folder, env=compose_env()))
    assert "tailscale" in model["services"]
    assert settings.items() <= model["services"]["api"]["environment"].items()
    for guide in ("docs/server-worker.md", "docs/server-store.md", "deploy/APPLE-TV.md"):
        assert not re.search(r"^export (SIDELIGHT|COMPOSE)_", (ROOT / guide).read_text(), re.M), guide
    print("PASS Settings file: read in a new terminal, and used by every guide")


def wait_for(container, *command):
    for _ in range(30):
        try:
            docker("exec", container, *command, stderr=subprocess.DEVNULL)
            return
        except subprocess.CalledProcessError:
            time.sleep(0.25)
    raise RuntimeError("Timed out waiting for " + container)


def check_listener(container, port, expected_ip):
    """A successful GET alone would also pass with a wildcard or extra interface."""
    tcp = docker("exec", container, "cat", "/proc/net/tcp", "/proc/net/tcp6")
    listeners = [line.split()[1] for line in tcp.splitlines()
                 if line.split()[3] == b"0A" and line.split()[1].endswith(f":{port:04X}".encode())]
    # Linux prints the IPv4 address as a native-endian word on the supported amd64 and arm64 images.
    address = ip_address(expected_ip).packed[::-1].hex().upper()
    assert listeners == [f"{address}:{port:04X}".encode()], (port, expected_ip, listeners)


def exercise(web, api, web_ip="127.0.0.1", network="embedded"):
    assert docker("exec", api, "printenv", "HOME", "XDG_CONFIG_HOME", "TMPDIR",
                  "SIDELIGHT_ENROLL_SOCKET_PATH").splitlines() == [
        b"/state", b"/state/config", b"/state/tmp", b"/state/enroll.sock"]
    for tool in ("sidelight-server", "sidelight-enroll", "sidelight-cli", "sidelight-tailnet"):
        docker("exec", api, "test", "-x", "/usr/local/bin/" + tool)
    docker("exec", api, "test", "-s", "/etc/ssl/certs/ca-certificates.crt")
    assert b"--for-server" in docker("exec", api, "sidelight-cli", "apple-tv", "pair", "--help")
    print("PASS private server image paths, system trust store and offline TV command")
    token = docker("exec", api, SERVER, "token")
    bearer = "Bearer " + token.decode()
    basic = "Basic " + base64.b64encode(b"sidelight:" + token).decode()

    def expect(method, path, status, headers=None, body="", host="store.example:8443"):
        # Send via stdin to the Pod's loopback. No published ports or token in argv.
        fields = {"Host": host, "Connection": "close", "Content-Length": str(len(body))}
        fields.update(headers or {})
        wire = f"{method} {path} HTTP/1.1\r\n" + "".join(f"{k}: {v}\r\n" for k, v in fields.items())
        # Closing stdin before the proxy replies half-closes the TCP connection,
        # which Caddy can interpret as a cancelled request (HTTP 499).
        command = ["docker", "exec", "-i", web, "nc", "-w", "3", web_ip, "8081"]
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as client:
            client.stdin.write((wire + "\r\n" + body).encode())
            client.stdin.flush()
            if not select.select([client.stdout], [], [], 10)[0]:
                client.kill()
                raise RuntimeError(f"No response to {method} {path}")
            try:
                reply, _ = client.communicate(timeout=6)
            except subprocess.TimeoutExpired:
                client.kill()
                raise
        assert reply.startswith(f"HTTP/1.1 {status} ".encode()), (method, path, status, reply.split(b"\r\n")[0][:40])
        return reply

    for public in ("/healthz", "/api/v1/openapi.json"):
        for method in ("GET", "HEAD"):
            expect(method, public, 200)
        expect("POST", public, 401)
    for private in ("/", "/app.js", "/api/v1/session", "/api/v1/apps", "/api/v1/devices", "/healthz/"):
        expect("GET", private, 401)
    expect("GET", "/", 200, {"Authorization": basic})
    expect("GET", "/api/v1/session", 204, {"Authorization": bearer})
    path = "/api/v1/accounts"
    headers = {"Content-Type": "application/json", "Authorization": basic, "X-Sidelight-Client": "web"}
    expect("POST", path, 403, headers, "{}")
    for origin in ("http://store.example:8443", "https://other.example"):
        expect("POST", path, 403, dict(headers, Origin=origin), "{}")
    expect("POST", path, 400, dict(headers, Origin="http://localhost:8081"), "{}", host="localhost:8081")
    headers["Origin"] = "https://store.example:8443"
    expect("POST", path, 400, headers, '{"action":"wrong","password":"unlogged-test-value"}')
    data = expect("POST", path, 200, headers, '{"action":"accounts"}')
    assert json.loads(data.split(b"\r\n\r\n", 1)[1])["accounts"] == []
    data = expect("POST", "/api/v1/setup", 200, headers, '{"deviceId":"default","action":"status"}')
    status = json.loads(data.split(b"\r\n\r\n", 1)[1])
    assert status["network"] == network and status["linked"] == (network == "external")
    data = expect("POST", "/api/v1/setup", 200, headers,
                  '{"deviceId":"default","action":"receive","host":"store.example"}')
    assert json.loads(data.split(b"\r\n\r\n", 1)[1])["code"] == "not_configured"
    print("PASS private assets, public exceptions, HTTPS and loopback origins, accounts and disabled web setup")

    path = "/api/v1/enrollment"
    upgrade = {"Authorization": bearer, "Connection": "Upgrade", "Upgrade": "sidelight-enrollment-v1"}
    expect("POST", path, 403, dict(upgrade, Origin=headers["Origin"]))
    expect("POST", path, 409, upgrade)
    # Open a real receiver on an empty, offline server. Discard its single-use code.
    docker("exec", "-dit", api,
           "sidelight-enroll", "receive", "/state/enrollment", "store.example")
    wait_for(api, "test", "-S", "/state/enroll.sock")
    expect("POST", path, 101, upgrade)
    for name in (web, api):
        logs = docker("logs", name, stderr=subprocess.STDOUT)
        assert all(value not in logs for value in (token, basic.encode(), b"unlogged-test-value"))
    print("PASS authenticated enrollment Upgrade and no test secrets in container logs")


def smoke_compose(tag):
    """Switch a private project in both directions. Never start tailscaled or use a real key."""
    project = "sidelight-net-" + uuid.uuid4().hex[:12]
    with tempfile.TemporaryDirectory() as tmp:
        secret = Path(tmp) / "unused"
        secret.write_text("synthetic")
        # Isolate API egress and the entire sidecar namespace. Leave the base web
        # bridge unchanged so Docker can publish a random host loopback port.
        isolated = Path(tmp) / "isolated.yaml"
        fake = Path(tmp) / "namespace.yaml"
        isolated.write_text(yaml.safe_dump({
            "networks": {"storage": {"internal": True}},
            "services": {"api": {"image": IMAGES + "sidelight-server:" + tag},
                         "web": {"image": IMAGES + "sidelight-web:" + tag}},
        }))
        healthy = {"test": ["CMD", "true"], "interval": "1s"}
        fake.write_text(yaml.safe_dump({"services": {
            "network": {"image": IMAGES + "sidelight-web:" + tag, "healthcheck": healthy, "pull_policy": "never"},
            "tailscale": {"image": IMAGES + "sidelight-web:" + tag, "entrypoint": ["/bin/sleep", "600"],
                          "healthcheck": healthy, "pull_policy": "never"},
        }}))

        def compose(external, *command):
            files = ["compose.yaml", str(isolated)]
            if external:
                files.extend(["compose.tailscale.yaml", str(fake)])
            env = compose_env()
            env.update(COMPOSE_FILE=os.pathsep.join(files), SIDELIGHT_TAILSCALE_AUTHKEY_FILE=str(secret),
                       SIDELIGHT_PORT="0")
            return docker("compose", "--env-file", os.devnull, "-p", project, *command, env=env,
                          cwd=ROOT, timeout=90, stderr=subprocess.PIPE)

        def start(external, *extra):
            print("Starting isolated Compose", "external" if external else "embedded", flush=True)
            compose(external, "up", "-d", "--no-build", "--pull", "never", "--wait", "--wait-timeout", "55", *extra)
            api = compose(external, "ps", "-q", "api").decode()
            token = docker("exec", api, SERVER, "token")
            if not external:
                host, port = compose(False, "port", "web", "8080").decode().rsplit(":", 1)
                assert host == "127.0.0.1" and int(port) > 0
                auth = "Basic " + base64.b64encode(b"sidelight:" + token).decode()
                for headers, expected in [({}, 401), ({"Authorization": auth}, 200)]:
                    conn = HTTPConnection(host, int(port), timeout=10)
                    try:
                        conn.request("GET", "/", headers=headers)
                        response = conn.getresponse()
                        assert response.status == expected
                        if expected == 200:
                            assert b"Sidelight" in response.read()
                    finally:
                        conn.close()
            return token

        try:
            token = start(False)
            assert token and start(True) == token
            proxy = compose(True, "ps", "-q", "tailscale").decode()
            api = compose(True, "ps", "-q", "api").decode()
            web = compose(True, "ps", "-q", "web").decode()
            assert not docker("port", proxy)
            # Restart only the sidecar, outside Compose. It must still be able to
            # reach both listeners without restarting the API or the web page.
            wait_for(proxy, "wget", "-q", "-O", "/dev/null", "http://127.0.0.2:8081/healthz")
            docker("restart", "-t", "2", proxy)
            check_listener(proxy, 8080, "127.0.0.2")
            check_listener(proxy, 8081, "127.0.0.2")
            wait_for(proxy, "wget", "-q", "-O", "/dev/null", "http://127.0.0.2:8081/healthz")
            exercise(web, api, web_ip="127.0.0.2", network="external")
            assert start(False, "--remove-orphans") == token
            assert set(compose(False, "ps", "--services").split()) == {b"api", b"web"}
            print("PASS Compose embedded → isolated sidecar → sidecar restart → embedded, private binds and retained token")
        except subprocess.CalledProcessError as err:
            if err.stderr:
                print(err.stderr.decode()[-1200:])
            raise
        finally:
            for external in (True, False):  # each knows networks and volumes the other doesn't
                compose(external, "down", "--volumes", "--remove-orphans")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions required. Disable Python optimization.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--docker", action="store_true")
    parser.add_argument("--tag", default="latest", help="Use this local Docker image tag for both services")
    args = parser.parse_args()
    for external in (False, True):
        for s3 in (False, True):
            check_compose(s3, external)
    check_settings_file()
    if args.docker:
        smoke_compose(args.tag)
