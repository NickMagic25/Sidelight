#!/usr/bin/env python3
"""Render local/S3 and embedded/external variants offline. --docker uses local Sidelight images only."""

import argparse
import base64
from contextlib import ExitStack
from http.client import HTTPConnection
from ipaddress import ip_address, ip_network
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
ROOT = HERE.parents[1]
SERVER = "/usr/local/bin/sidelight-server"
PRIVATE = ["--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
           "--user=65532:65532", "--pull=never"]


def named(items):
    return {item["name"]: item for item in items}


def environment(container):
    return {e["name"]: e.get("value", e.get("valueFrom")) for e in container["env"]}


def check_routes(resources, env, svc):
    ingress, = [r for r in resources if r["kind"] == "Ingress"]
    assert ingress["metadata"]["annotations"] == {"tailscale.com/tags": "tag:sidelight-web"}
    host, = ingress["spec"]["tls"][0]["hosts"]
    assert re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", host)
    assert ingress["spec"] == {
        "ingressClassName": "tailscale",
        "tls": [{"hosts": [host]}],
        "defaultBackend": {"service": {"name": "sidelight", "port": {"number": svc["ports"][0]["port"]}}},
    }
    assert env["SIDELIGHT_NETWORK"] == "external" and "SIDELIGHT_TAILSCALE_SOCKS5" not in env
    pairs = json.loads(env["SIDELIGHT_TAILSCALE_SERVICES"], object_pairs_hook=list)
    devices = [r for r in resources if r["kind"] == "Service" and r["metadata"]["name"] != "sidelight"]
    assert devices and len(devices) == len(pairs) == len(resources) - 4
    targets = {}
    for service in devices:
        name = service["metadata"]["name"]
        assert re.fullmatch(r"[a-z](?:[a-z0-9-]{0,61}[a-z0-9])?", name)
        assert service["spec"] == {"type": "ExternalName", "externalName": "pending.invalid"}
        annotations = service["metadata"]["annotations"]
        # Standalone DNAT preserves the device's chosen port. No ProxyGroup or port list.
        assert set(annotations) == {"tailscale.com/tailnet-ip", "tailscale.com/tags"}
        assert annotations["tailscale.com/tags"] == "tag:sidelight-egress"
        address = ip_address(annotations["tailscale.com/tailnet-ip"])
        assert address in ip_network("100.64.0.0/10") or address in ip_network("fd7a:115c:a1e0::/48")
        assert str(address) not in {"100.100.100.100", "fd7a:115c:a1e0::53"}
        assert address not in targets and name not in targets.values()
        targets[address] = name
    assert {ip_address(a): n for a, n in pairs} == targets


def check_embedded(env):
    assert env.get("SIDELIGHT_NETWORK", "embedded") == "embedded"
    assert not any(k.startswith("SIDELIGHT_TAILSCALE_") for k in env)


def render(s3, external=False):
    variant = ("tailscale-s3" if s3 else "tailscale") if external else ("s3" if s3 else "")
    path = HERE / variant
    resources = list(yaml.safe_load_all(subprocess.check_output(["kustomize", "build", path])))
    with tempfile.TemporaryDirectory() as tmp:
        scratch = Path(tmp).resolve()
        overlay = {"apiVersion": "kustomize.config.k8s.io/v1beta1", "kind": "Kustomization",
                   "resources": [os.path.relpath(path, scratch)],
                   "components": [os.path.relpath(HERE / "staging", scratch)]}
        (scratch / "kustomization.yaml").write_text(yaml.safe_dump(overlay))
        staged = list(yaml.safe_load_all(subprocess.check_output(["kustomize", "build", scratch])))
    deployment, = (r for r in staged if r["kind"] == "Deployment")
    pod = deployment["spec"]["template"]["spec"]
    claim = named(pod["volumes"])["signing"]["ephemeral"]["volumeClaimTemplate"]["spec"]
    assert claim == {"accessModes": ["ReadWriteOnce"], "resources": {"requests": {"storage": "10Gi"}}}
    for c in pod["containers"]:
        expected = c["name"] == "api"
        assert (environment(c).get("SIDELIGHT_STAGING_DIR") == "/staging") == expected
        assert ({"name": "signing", "mountPath": "/staging"} in c["volumeMounts"]) == expected
    if external:
        # Applying the optional TV attachment must change only the Pod annotation.
        with tempfile.TemporaryDirectory() as tmp:
            scratch = Path(tmp).resolve()
            overlay = {"apiVersion": "kustomize.config.k8s.io/v1beta1", "kind": "Kustomization",
                       "resources": [os.path.relpath(path, scratch)],
                       "components": [os.path.relpath(HERE / "apple-tv", scratch)]}
            (scratch / "kustomization.yaml").write_text(yaml.safe_dump(overlay))
            lan = list(yaml.safe_load_all(subprocess.check_output(["kustomize", "build", scratch])))
        deployment, = (r for r in lan if r["kind"] == "Deployment")
        meta = deployment["spec"]["template"]["metadata"]
        assert meta.pop("annotations") == {"k8s.v1.cni.cncf.io/networks": "sidelight-tv-lan"}
        assert lan == resources
    assert len({r["metadata"].get("namespace") for r in resources}) == 1
    specs = {r["kind"]: r["spec"] for r in resources if r["metadata"]["name"] == "sidelight"}
    deploy = specs["Deployment"]
    svc = specs["Service"]
    assert specs["PersistentVolumeClaim"]["accessModes"] == ["ReadWriteOnce"]
    assert deploy["replicas"] == 1 and deploy["strategy"]["type"] == "Recreate"
    assert svc["selector"] == deploy["selector"]["matchLabels"] == deploy["template"]["metadata"]["labels"]
    assert svc["type"] == "ClusterIP" and svc["ports"] == [{"name": "http", "port": 80, "targetPort": "web"}]
    pod = deploy["template"]["spec"]
    assert not pod.get("hostNetwork") and pod["automountServiceAccountToken"] is False
    security = pod["securityContext"]
    assert security["runAsNonRoot"] and security["runAsUser"] == security["runAsGroup"] == security["fsGroup"] == 65532
    assert security["fsGroupChangePolicy"] == "OnRootMismatch"
    assert security["seccompProfile"]["type"] == "RuntimeDefault"
    volumes = named(pod["volumes"])
    assert set(volumes) == ({"storage", "web-tmp", "s3"} if s3 else {"storage", "web-tmp"})
    assert volumes["storage"]["persistentVolumeClaim"]["claimName"] == "sidelight"
    assert "emptyDir" in volumes["web-tmp"]
    init, = pod["initContainers"]
    services = named(pod["containers"])
    assert set(services) == {"web", "api"} and len(pod["containers"]) == 2
    web, api = services["web"], services["api"]
    assert init["image"] == api["image"] == "sidelight-server:local"
    assert web["image"] == "sidelight-web:local"
    for c in [init, web, api]:
        assert c["securityContext"] == {"allowPrivilegeEscalation": False,
                                        "readOnlyRootFilesystem": True, "capabilities": {"drop": ["ALL"]}}
        assert c["imagePullPolicy"] == "Never"
        if c is not web:
            assert "ports" not in c
    assert web["ports"] == [{"name": "web", "containerPort": 8081}]
    assert web["readinessProbe"]["httpGet"] == {"path": "/healthz", "port": "web"}
    web_env = {"SIDELIGHT_WEB_PORT": "8081", "SIDELIGHT_API_UPSTREAM": "127.0.0.1:8080"}
    env = environment(api)
    if external:
        check_routes(resources, env, svc)
        web_env["SIDELIGHT_WEB_BIND"] = {"fieldRef": {"fieldPath": "status.podIP"}}
    else:
        assert len(resources) == 3
        check_embedded(env)
    assert environment(web) == web_env
    assert env["SIDELIGHT_LISTEN"] == "127.0.0.1:8080"
    assert not env["SIDELIGHT_DEVICE_ADDRESS"] and not env["SIDELIGHT_TEAM_ID"]
    assert "SIDELIGHT_JOBS_DIR" not in env
    for probe in ("startupProbe", "readinessProbe", "livenessProbe"):
        assert api[probe]["exec"]["command"] == [SERVER, "healthcheck"]
    for flag in ("SIDELIGHT_ALLOW_WEB_SETUP", "SIDELIGHT_ALLOW_DEVICE_WRITES", "SIDELIGHT_ALLOW_NEW_CERTIFICATE"):
        assert env[flag] == "0"
    assert web["volumeMounts"] == [{"name": "web-tmp", "mountPath": "/tmp"}]
    assert init["volumeMounts"] == [{"name": "storage", "mountPath": "/volume"}]
    mounts = [m for m in api["volumeMounts"] if m["name"] == "storage"]
    assert {m["subPath"] for m in mounts} == {"data", "state"}
    assert all(m["mountPath"] == "/" + m["subPath"] for m in mounts)
    assert len(api["volumeMounts"]) == 2 + int(s3)
    if s3:
        assert env["SIDELIGHT_STORAGE"] == "s3" and "SIDELIGHT_S3_ALLOW_HTTP" not in env
        for field in ("endpoint", "region", "bucket"):
            ref = env["SIDELIGHT_S3_" + field.upper()]["secretKeyRef"]
            assert ref == {"name": "sidelight-s3", "key": field}
        secret = volumes["s3"]["secret"]
        assert secret["secretName"] == "sidelight-s3" and secret["defaultMode"] == 0o440
        assert {"name": "s3", "mountPath": "/run/secrets/s3", "readOnly": True} in api["volumeMounts"]
        for key in ("access-key", "secret-key"):
            assert {"key": key, "path": key} in secret["items"]
            assert env["SIDELIGHT_S3_" + key.upper().replace("-", "_") + "_FILE"] == "/run/secrets/s3/" + key
    else:
        assert "SIDELIGHT_STORAGE" not in env
    print("PASS Kubernetes", variant or "base", "private Pod, routing, probes, storage and credentials")
    return init, services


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
    assert "ports" not in api and api["image"] == "sidelight-server:local"
    assert web["image"] == "sidelight-web:local"
    assert {v["target"]: v["source"] for v in api["volumes"]} == {"/data": "library", "/state": "worker-state"}
    assert set(model["volumes"]) == ({"library", "worker-state", "tailscale-state"} if external
                                     else {"library", "worker-state"})
    assert not web.get("volumes") and web["depends_on"]["api"]["condition"] == "service_healthy"
    for c in model["services"].values():
        assert c["cap_drop"] == ["ALL"] and c["security_opt"] == ["no-new-privileges:true"]
    assert all(c["pull_policy"] == "never" and c["read_only"] for c in (api, web))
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


def smoke(init, services, tag):
    def image(c):
        return c["image"].replace(":local", ":" + tag)

    prefix = "sidelight-pod-" + uuid.uuid4().hex[:12]
    with ExitStack() as cleanup:
        volume = docker("volume", "create", prefix).decode()
        cleanup.callback(docker, "volume", "rm", volume)
        run = ["run", "--rm", *PRIVATE, "--network=none", "--entrypoint=/bin/sh"]
        # Seed a disposable, group-writable root from the server image's owned directory.
        docker(*run, "-v", volume + ":/state", image(init), "-ec", "chmod 2770 /state")
        prepare = [*run, "-v", volume + ":/volume", image(init), *init["command"][1:]]
        docker(*prepare, "ln -s /tmp /volume/data")
        invalid = subprocess.run(["docker", *prepare, *init["args"]], capture_output=True, timeout=10)
        assert invalid.returncode != 0 and b"Unsafe storage path data" in invalid.stderr
        docker(*prepare, "unlink /volume/data")
        docker(*prepare, *init["args"])
        docker(*prepare, "touch /volume/state/tmp/keep && chmod 775 /volume/state/devices /volume/state/assets /volume/state/exports")
        docker(*prepare, *init["args"])
        docker(*prepare, "test -f /volume/state/tmp/keep")
        paths = ("data state state/config state/config/Sidelight state/devices state/enrollment "
                 "state/enrollment/apps state/assets state/exports state/tmp")
        modes = docker(*prepare, "cd /volume && stat -c '%u:%g:%a' " + paths)
        assert modes.splitlines() == [b"65532:65532:700"] * len(paths.split())
        print("PASS unsafe path rejected, repeated non-root initialization preserved data and restored private modes")

        external = environment(services["api"]).get("SIDELIGHT_NETWORK") == "external"
        web_ip = "127.0.0.2" if external else "127.0.0.1"
        containers = {}
        for name in ("api", "web"):
            c = services[name]
            net = "none" if name == "api" else "container:" + containers["api"]
            args = ["run", "-d", *PRIVATE, "--network", net]
            for key, value in environment(c).items():
                if key == "SIDELIGHT_WEB_BIND":
                    value = web_ip  # Stand-in for the Pod's primary IP with networking disabled.
                args.extend(["--env", key + "=" + value])
            for mount in c["volumeMounts"]:
                target = mount["mountPath"]
                if mount["name"] == "web-tmp":
                    args.extend(["--tmpfs", target + ":size=4m,noexec,nosuid,nodev"])
                else:
                    args.extend(["--mount", f"type=volume,src={volume},dst={target},volume-nocopy,"
                                 f"volume-subpath={mount['subPath']}"])
            cid = docker(*args, image(c)).decode()
            containers[name] = cid
            cleanup.callback(docker, "rm", "-f", cid)
        wait_for(containers["api"], *services["api"]["livenessProbe"]["exec"]["command"])
        wait_for(containers["web"], "wget", "-q", "-O", "/dev/null", f"http://{web_ip}:8081/healthz")
        check_listener(containers["web"], 8080, "127.0.0.1")
        if external:
            check_listener(containers["web"], 8081, web_ip)
        exercise(**containers, web_ip=web_ip, network="external" if external else "embedded")
        print("PASS simulated Pod", "operator" if external else "embedded", "listeners and setup status")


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
            "services": {"api": {"image": "sidelight-server:" + tag},
                         "web": {"image": "sidelight-web:" + tag}},
        }))
        fake.write_text(yaml.safe_dump({"services": {
            "network": {"image": "sidelight-web:" + tag, "pull_policy": "never"},
            "tailscale": {"image": "sidelight-web:" + tag, "entrypoint": ["/bin/sleep", "600"],
                          "healthcheck": {"disable": True}, "pull_policy": "never"},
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
            compose(True, "down", "--volumes", "--remove-orphans")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions required. Disable Python optimization.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compose", action="store_true", help="Also render Compose models with and without the TV LAN")
    parser.add_argument("--docker", action="store_true")
    parser.add_argument("--tag", default="local", help="Use this local Docker image tag for both services")
    args = parser.parse_args()
    pods = []
    for external in (False, True):
        for s3 in (False, True):
            pod = render(s3, external)
            if not s3:
                pods.append(pod)
            if args.compose or args.docker:
                check_compose(s3, external)
    if args.docker:
        smoke_compose(args.tag)
        for pod in pods:
            smoke(*pod, args.tag)
