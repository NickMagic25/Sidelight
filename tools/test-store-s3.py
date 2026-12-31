#!/usr/bin/env python3
"""Exercise the local store against a disposable Garage bucket using synthetic IPAs."""

import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path
import plistlib
import re
import runpy
import secrets
import subprocess
import tempfile
import time
import uuid


ROOT = Path(__file__).resolve().parents[1]
GARAGE = "dxflrs/garage:v2.1.0@sha256:4c9b34c113e61358466e83fd6e7d66e6d18657ede14b776eb78a93ee8da7cf6a"
UP = ("up", "--no-build", "--pull", "never", "--wait", "--wait-timeout", "60")


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def provision(compose, bucket, access_file, secret_file):
    def garage(*args):
        return compose("exec", "-T", "garage", "/garage", *args)

    compose(*UP, "garage")
    deadline = time.monotonic() + 30
    while True:
        try:
            garage("status")
            break
        except subprocess.CalledProcessError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.5)

    node = garage("node", "id", "-q").split("@")[0]
    garage("layout", "assign", "-z", "test", "-c", "1G", node)
    garage("layout", "apply", "--version", "1")
    garage("bucket", "create", bucket)
    result = garage("key", "create", "store")
    # Parse privately. Neither the command line nor test output contains a key.
    for label, target in (("Key ID", access_file), ("Secret key", secret_file)):
        match = re.search(rf"(?im)^{label}:[ \t]*(\S+)", result)
        check(match, f"Garage did not return {label}")
        target.write_text(match[1] + "\n")
        # The temporary parent is private. Compose bind mounts these files
        # read-only for the non-root API user, which has a different UID.
        target.chmod(0o444)
    garage("bucket", "allow", "--read", "--write", bucket, "--key", "store")
    check(access_file.read_text().strip() in garage("bucket", "info", bucket),
          "Garage bucket did not list the test key")
    print("PASS  One-node Garage layout, private bucket and disposable read/write key")


def client(compose, entry, api):
    host, port = compose("port", entry, "8080").rsplit(":", 1)
    check(host == "127.0.0.1", "expected a loopback-only server")
    token = compose("exec", "-T", api, "sidelight-server", "token")
    check(re.fullmatch("[0-9a-f]{64}", token), "expected a store token")

    def request(method, path, expected=200, body=None, auth=token):
        headers = {"Authorization": "Bearer " + auth} if auth else {}
        if body is not None:
            headers["Content-Type"] = "application/octet-stream"
        conn = http.client.HTTPConnection(host, int(port), timeout=30)
        try:
            conn.request(method, path, body, headers)
            res = conn.getresponse()
            data = res.read()
            check(res.status == expected, f"{method} {path}: got {res.status}, wanted {expected}")
            check(token.encode() not in data, "token leaked in response")
            if data and res.getheader("Content-Type", "").startswith("application/json"):
                return json.loads(data)
            return data
        finally:
            conn.close()

    return request, token


def share(compose, request, first, second, third):
    """A second server, with its own data and token, uses the same bucket at the same time."""
    apps = "/api/v1/apps"
    older, newer = apps + "/" + first["id"], apps + "/" + second["id"]
    compose(*UP, "other")
    other, _ = client(compose, "other", "other")
    listed = [dict(second, isDefault=True), first]
    check(other("GET", apps)["apps"] == listed, "the second server found a different library")
    # The first server hasn't looked since, and must still respect the choice.
    other("PUT", older + "/default", 204)
    request("DELETE", older, 409)
    request("PUT", newer + "/default", 204)
    other("DELETE", newer, 409)
    added = other("POST", apps, 201, third)
    deadline = time.monotonic() + 90
    while added["id"] not in [app["id"] for app in request("GET", apps)["apps"]]:
        check(time.monotonic() < deadline, "the first server never listed the other's upload")
        time.sleep(1)
    path = apps + "/" + added["id"]
    check(request("GET", path + "/ipa") == third, "the other server's upload differs")
    request("DELETE", path, 204)
    other("DELETE", path, 404)
    # It stops without warning, which must not hold up anyone else.
    compose("kill", "other")
    compose("rm", "--force", "--volumes", "other")
    check(request("GET", apps)["apps"] == listed, "sharing changed the library")
    print("PASS  Two servers shared the bucket and respected each other's choices")


def start_store(compose, previous_token=None):
    # Remove the two store containers and their project-local /data and /state volumes.
    # Only Garage stays up. Compose creates an empty library on the next up.
    if previous_token:
        compose("down", "--volumes", "web", "api")
    compose(*UP, "api", "web")
    request, token = client(compose, "web", "api")
    check(token != previous_token, "expected a new store token on a blank volume")

    for path in ("/healthz", "/api/v1/openapi.json"):
        request("GET", path, auth=None)
        request("HEAD", path, auth=None)
    for path in ("/", "/api/v1/apps", "/api/v1/devices"):
        request("GET", path, 401, auth=None)
    if previous_token:
        request("GET", "/api/v1/apps", 401, auth=previous_token)
    return request, token


def exercise(compose):
    ipa = runpy.run_path(str(ROOT / "tools/test-store.py"))["ipa"]
    original = ipa("1", plistlib.FMT_XML)
    update = ipa("2", plistlib.FMT_BINARY)
    apps = "/api/v1/apps"
    request, token = start_store(compose)
    check(request("GET", apps) == {"apps": []}, "expected an empty bucket")
    first = request("POST", apps, 201, original)
    second = request("POST", apps, 201, update)
    for app, build, data in ((first, "1", original), (second, "2", update)):
        check(app["id"] == hashlib.sha256(data).hexdigest(), "incorrect IPA digest")
        check(app["sizeBytes"] == len(data) and app["build"] == build, "incorrect IPA metadata")
        check(app["isDefault"] is False, "upload silently selected an archive")
    check(first["bundleId"] == second["bundleId"], "expected two versions of the same app")
    older, newer = apps + "/" + first["id"], apps + "/" + second["id"]
    distribution = "/api/v1/bundles/" + first["bundleId"] + "/ipa"
    request("GET", distribution, 404)
    request("PUT", newer + "/default", 204)
    check(request("GET", distribution) == update, "wrong distribution before restart")
    print("PASS  Uploaded two versions and explicitly selected the newer one")
    share(compose, request, first, second, ipa("3", plistlib.FMT_XML))

    request, token = start_store(compose, token)
    check(request("GET", apps)["apps"] == [dict(second, isDefault=True), first],
          "catalog or selection changed on a fresh disk")
    for path, data in ((older + "/ipa", original), (newer + "/ipa", update), (distribution, update)):
        request("GET", path, 401, auth=None)
        check(request("GET", path) == data, f"recovered bytes differ at {path}")
    request("DELETE", newer, 409)
    request("PUT", older + "/default", 401, auth=None)
    request("DELETE", older, 401, auth=None)
    print("PASS  Fresh token required, both archives and selected download recovered from S3")

    request("PUT", older + "/default", 204)
    check(request("GET", distribution) == original, "rollback did not restore original bytes")
    request("DELETE", older, 409)
    request("DELETE", newer, 204)
    request("GET", newer, 404)

    request, _ = start_store(compose, token)
    check(request("GET", apps)["apps"] == [dict(first, isDefault=True)],
          "rollback or version-specific deletion lost on restart")
    request("GET", newer + "/ipa", 404)
    check(request("GET", distribution) == original, "rolled-back version lost on restart")
    request("DELETE", older + "/default", 204)
    request("GET", distribution, 404)
    request("DELETE", older, 204)
    check(request("GET", apps) == {"apps": []}, "expected an empty library after deletion")
    print("PASS  Rollback and deletion persisted on another fresh disk, selection cleared")


def run(directory, garage_only):
    project = bucket = "sidelight-s3-" + uuid.uuid4().hex
    print(f"Disposable Compose project {project}", flush=True)
    config = directory / "garage.toml"
    config.write_text(f"""\
metadata_dir = "/tmp/meta"
data_dir = "/tmp/data"
db_engine = "sqlite"
replication_factor = 1
rpc_bind_addr = "127.0.0.1:3901"
rpc_public_addr = "127.0.0.1:3901"
rpc_secret = "{secrets.token_hex(32)}"

[s3_api]
s3_region = "garage"
api_bind_addr = "0.0.0.0:3900"
""")
    overlay = directory / "fixture.yaml"
    overlay.write_text(json.dumps({
        "services": {"garage": {
            "image": GARAGE,
            "volumes": [f"{config}:/etc/garage.toml:ro"],
            "networks": ["storage"],
        }, "other": {
            "image": "ghcr.io/second-light/sidelight-server:latest",
            "environment": {
                "SIDELIGHT_LISTEN": "0.0.0.0:8080",
                "SIDELIGHT_STORAGE": "s3",
                "SIDELIGHT_S3_ENDPOINT": "http://garage:3900",
                "SIDELIGHT_S3_REGION": "garage",
                "SIDELIGHT_S3_BUCKET": bucket,
                "SIDELIGHT_S3_PREFIX": "fixture",
                "SIDELIGHT_S3_ACCESS_KEY_FILE": "/run/secrets/s3_access_key",
                "SIDELIGHT_S3_SECRET_KEY_FILE": "/run/secrets/s3_secret_key",
                "SIDELIGHT_S3_ALLOW_HTTP": "true",
            },
            "secrets": ["s3_access_key", "s3_secret_key"],
            "volumes": ["/data", "/state"],
            "ports": ["127.0.0.1::8080"],
            "networks": ["default", "storage"],
        }},
        "networks": {"storage": {"internal": True}},
    }))
    access_file, secret_file = directory / "access", directory / "secret"
    env = {k: v for k, v in os.environ.items() if not k.startswith(("COMPOSE_", "SIDELIGHT_"))}
    env.update(
        COMPOSE_DISABLE_ENV_FILE="true",
        SIDELIGHT_PORT="0",
        SIDELIGHT_LIBRARY="library",
        SIDELIGHT_S3_REGION="garage",
        SIDELIGHT_S3_ENDPOINT="http://garage:3900",
        SIDELIGHT_S3_BUCKET=bucket,
        SIDELIGHT_S3_PREFIX="fixture",
        SIDELIGHT_S3_ACCESS_KEY_FILE=str(access_file),
        SIDELIGHT_S3_SECRET_KEY_FILE=str(secret_file),
        SIDELIGHT_S3_ALLOW_HTTP="true",
    )

    def compose(*args):
        result = subprocess.run(
            ["docker", "compose", "-p", project, "-f", "compose.yaml", "-f", "compose.s3.yaml",
             "-f", str(overlay), *args],
            cwd=ROOT, env=env, check=True, text=True, capture_output=True, timeout=100,
        )
        return result.stdout.strip()

    try:
        provision(compose, bucket, access_file, secret_file)
        if not garage_only:
            exercise(compose)
    finally:
        compose("down", "--volumes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--garage-only", action="store_true", help="test only the Garage fixture")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="sidelight-s3-") as temp:
        run(Path(temp).resolve(), args.garage_only)
