#!/usr/bin/env python3
"""Render both variants offline. --docker also exercises the Pod layout with local images."""

import argparse
import base64
from contextlib import ExitStack
import json
import os
from pathlib import Path
import select
import subprocess
import time
import uuid

import yaml

HERE = Path(__file__).resolve().parent
SERVER = "/usr/local/bin/sidelight-server"
PRIVATE = ["--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
           "--user=65532:65532", "--pull=never"]


def named(items):
    return {item["name"]: item for item in items}


def environment(container):
    return {e["name"]: e.get("value", e.get("valueFrom")) for e in container["env"]}


def render(s3):
    path = HERE / "s3" if s3 else HERE
    resources = list(yaml.safe_load_all(subprocess.check_output(["kustomize", "build", path])))
    assert len(resources) == 3 and all(r["metadata"]["name"] == "sidelight" for r in resources)
    specs = {r["kind"]: r["spec"] for r in resources}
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
    assert environment(web) == {"SIDELIGHT_WEB_PORT": "8081", "SIDELIGHT_API_UPSTREAM": "127.0.0.1:8080"}
    env = environment(api)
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
    print("PASS", path.name, "one private Pod, Service, probes, storage and credentials")
    return init, services


def docker(*args, **kwargs):
    return subprocess.check_output(["docker", *args], timeout=25, **kwargs).strip()


def check_compose(s3):
    # Do not read the owner's environment, .env file or S3 key files.
    env = {k: v for k, v in os.environ.items() if not k.startswith(("SIDELIGHT_", "COMPOSE_"))}
    config = ["compose", "--env-file", os.devnull, "-f", "compose.yaml"]
    if s3:
        config.extend(["-f", "compose.s3.yaml"])
        env.update(SIDELIGHT_S3_BUCKET="fixture", SIDELIGHT_S3_REGION="fixture",
                   SIDELIGHT_S3_ENDPOINT="https://storage.example.invalid", SIDELIGHT_ALLOW_WEB_SETUP="1",
                   SIDELIGHT_S3_ACCESS_KEY_FILE="/unused/access-key", SIDELIGHT_S3_SECRET_KEY_FILE="/unused/secret-key")
    config.extend(["config", "--format", "json"])
    model = json.loads(docker(*config, cwd=HERE.parents[1], env=env))
    assert set(model["services"]) == {"api", "web"}
    api, web = model["services"]["api"], model["services"]["web"]
    assert "ports" not in api and api["image"] == "sidelight-server:local"
    assert web["image"] == "sidelight-web:local"
    assert {v["target"]: v["source"] for v in api["volumes"]} == {"/data": "library", "/state": "worker-state"}
    assert set(model["volumes"]) == {"library", "worker-state"} and not web.get("volumes")
    port, = web["ports"]
    assert port["host_ip"] == "127.0.0.1" and port["target"] == 8080
    assert all(c["pull_policy"] == "never" and c["read_only"] for c in (api, web))
    assert "storage" in api["networks"] and not model["networks"]["storage"].get("internal")
    assert api["environment"]["SIDELIGHT_LISTEN"] == "0.0.0.0:8080"
    assert api["environment"]["SIDELIGHT_ALLOW_WEB_SETUP"] == ("1" if s3 else "0")
    assert not api["environment"]["SIDELIGHT_TEAM_ID"] and not api["environment"]["SIDELIGHT_DEVICE_ADDRESS"]
    assert "SIDELIGHT_JOBS_DIR" not in api["environment"]
    for flag in ("SIDELIGHT_ALLOW_DEVICE_WRITES", "SIDELIGHT_ALLOW_NEW_CERTIFICATE"):
        assert api["environment"][flag] == "0"
    assert not web.get("secrets") and bool(api.get("secrets")) == s3
    print("PASS Compose", "S3" if s3 else "local", "loopback port, API egress and server permissions")


def wait_for(container, *command):
    for _ in range(30):
        try:
            docker("exec", container, *command, stderr=subprocess.DEVNULL)
            return
        except subprocess.CalledProcessError:
            time.sleep(0.25)
    raise RuntimeError("Timed out waiting for " + container)


def exercise(web, api):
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
        command = ["docker", "exec", "-i", web, "nc", "-w", "3", "127.0.0.1", "8081"]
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

        containers = {}
        for name in ("api", "web"):
            c = services[name]
            net = "none" if name == "api" else "container:" + containers["api"]
            args = ["run", "-d", *PRIVATE, "--network", net]
            for key, value in environment(c).items():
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
        wait_for(containers["web"], "wget", "-q", "-O", "/dev/null", "http://127.0.0.1:8081/healthz")
        tcp = docker("exec", containers["web"], "cat", "/proc/net/tcp", "/proc/net/tcp6")
        api_listeners = [line.split()[1] for line in tcp.splitlines()
                         if line.split()[3] == b"0A" and line.split()[1].endswith(b":1F90")]
        assert api_listeners == [b"0100007F:1F90"], "API must listen only on 127.0.0.1:8080"
        exercise(**containers)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions required. Disable Python optimization.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compose", action="store_true", help="Also render local and S3 Compose models")
    parser.add_argument("--docker", action="store_true")
    parser.add_argument("--tag", default="local", help="Use this local Docker image tag for both services")
    args = parser.parse_args()
    manifest = render(False)
    render(True)
    if args.compose or args.docker:
        check_compose(False)
        check_compose(True)
    if args.docker:
        smoke(*manifest, args.tag)
