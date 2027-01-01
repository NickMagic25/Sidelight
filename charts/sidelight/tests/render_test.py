#!/usr/bin/env python3
"""Render the chart offline. Needs Helm and PyYAML."""

import json
from pathlib import Path
import subprocess
import tempfile

import yaml

CHART = Path(__file__).resolve().parents[1]
MOCK = CHART / "tests/gateway-s3.values.yaml"


def helm(values=None, files=(), release="sidelight", namespace="apps"):
    with tempfile.NamedTemporaryFile("w", suffix=".yaml") as f:
        yaml.safe_dump(values or {}, f)
        f.flush()
        args = [a for path in [*files, f.name] for a in ("-f", str(path))]
        return subprocess.run(["helm", "template", release, str(CHART), "-n", namespace, *args],
                              capture_output=True, text=True)


def render(values=None, files=(), **where):
    out = helm(values, files, **where)
    assert out.returncode == 0, out.stderr
    found = {}
    for r in filter(None, yaml.safe_load_all(out.stdout)):
        key = r["kind"], r["metadata"]["name"]
        assert key not in found, key
        found[key] = r
    return found


def refuse(text, values):
    out = helm(values)
    assert out.returncode and text in out.stderr, (text, out.stderr or "rendered")


def pod(found):
    return next(r for (kind, _), r in found.items() if kind == "Deployment")["spec"]["template"]["spec"]


def container(found, name):
    c, = (c for c in pod(found)["containers"] if c["name"] == name)
    return c, {e["name"]: e.get("value", e.get("valueFrom")) for e in c["env"]}


def defaults():
    found = render()
    assert set(found) == {("ServiceAccount", "sidelight"), ("PersistentVolumeClaim", "sidelight-data"),
                          ("Service", "sidelight"), ("Deployment", "sidelight")}
    claim = found["PersistentVolumeClaim", "sidelight-data"]
    assert claim["metadata"]["annotations"] == {"helm.sh/resource-policy": "keep"}
    assert "storageClassName" not in claim["spec"]
    assert claim["spec"]["resources"]["requests"]["storage"] == "20Gi"
    deploy = found["Deployment", "sidelight"]["spec"]
    assert deploy["replicas"] == 1 and deploy["strategy"] == {"type": "Recreate"}
    labels = deploy["template"]["metadata"]["labels"]
    assert found["Service", "sidelight"]["spec"]["selector"] == deploy["selector"]["matchLabels"] == labels
    spec = pod(found)
    assert spec["automountServiceAccountToken"] is False and not spec.get("hostNetwork")
    for c in spec["initContainers"] + spec["containers"]:
        assert c["securityContext"] == {"allowPrivilegeEscalation": False, "readOnlyRootFilesystem": True,
                                        "capabilities": {"drop": ["ALL"]}}
    _, web = container(found, "web")
    api, env = container(found, "api")
    assert "SIDELIGHT_WEB_BIND" not in web and "ports" not in api
    assert env["SIDELIGHT_LISTEN"] == web["SIDELIGHT_API_UPSTREAM"] == "127.0.0.1:8080"
    for flag in ("WEB_SETUP", "DEVICE_WRITES", "NEW_CERTIFICATE"):
        assert env["SIDELIGHT_ALLOW_" + flag] == "0"
    assert env["SIDELIGHT_FOLLOWED_TOTAL_MAX_MB"] == "10000"
    assert not any(k.startswith(("SIDELIGHT_S3", "SIDELIGHT_TAILSCALE", "SIDELIGHT_TEAM")) for k in env)
    assert {v["name"] for v in spec["volumes"]} == {"storage", "web-tmp"}
    assert not {"SIDELIGHT_NETWORK", "SIDELIGHT_STORAGE", "SIDELIGHT_TOKEN_FILE", "SIDELIGHT_STAGING_DIR",
                "SIDELIGHT_SCRATCH_DIR", "TMPDIR", "SIDELIGHT_CERTIFICATES_DIR"} & set(env)


def mock():
    found = render(files=[MOCK])
    _, web = container(found, "web")
    api, env = container(found, "api")
    assert web["SIDELIGHT_WEB_BIND"] == {"fieldRef": {"fieldPath": "status.podIP"}}
    routes = json.loads(env["SIDELIGHT_TAILSCALE_SERVICES"])
    assert env["SIDELIGHT_NETWORK"] == "external" and len(routes) == 2
    for address, name in routes.items():
        service = found["Service", name]
        assert service["metadata"]["annotations"]["tailscale.com/tailnet-ip"] == address
        assert service["spec"] == {"type": "ExternalName", "externalName": "pending.invalid"}
    mounts = {m["name"]: m["mountPath"] for m in api["volumeMounts"]}
    assert mounts["s3"] == "/run/secrets/s3" and mounts["signing"] == env["SIDELIGHT_STAGING_DIR"]
    volumes = {v["name"]: v for v in pod(found)["volumes"]}
    # One small claim. Everything a new Pod can do without is on the node's disk.
    claim, = (r for (kind, _), r in found.items() if kind == "PersistentVolumeClaim")
    assert claim["spec"]["resources"]["requests"]["storage"] == "2Gi"
    assert volumes["scratch"]["emptyDir"] == {"sizeLimit": "20Gi"}
    assert mounts["scratch"] == env["SIDELIGHT_SCRATCH_DIR"] and env["TMPDIR"] == mounts["scratch"] + "/tmp"
    init, = pod(found)["initContainers"]
    assert {"name": "scratch", "mountPath": "/scratch"} in init["volumeMounts"]
    assert "/scratch/work /scratch/work/tmp;" in init["args"][0]
    for name in ("s3", "auth"):
        secret = volumes[name]["secret"]
        assert secret["defaultMode"] == 0o440 and ("ExternalSecret", secret["secretName"]) in found
        for item in secret["items"]:
            assert f"{mounts[name]}/{item['path']}" in env.values()
    # A certificate's Secret is mounted whole, and its key is opened in memory.
    secret = volumes["certificate-work"]["secret"]
    assert secret == {"secretName": "sidelight-certificate", "defaultMode": 0o440}
    assert ("ExternalSecret", secret["secretName"]) in found
    assert mounts["certificate-work"] == env["SIDELIGHT_CERTIFICATES_DIR"] + "/work"
    assert not any("subPath" in m for m in api["volumeMounts"] if m["name"] == "certificate-work")
    assert mounts["opened-certificates"] == env["SIDELIGHT_CERTIFICATES_WORK_DIR"]
    assert volumes["opened-certificates"]["emptyDir"]["medium"] == "Memory"
    route = found["HTTPRoute", "sidelight"]["spec"]
    assert route["rules"] == [{"backendRefs": [{"name": "sidelight", "port": 80}]}]
    redirect, = found["HTTPRoute", "sidelight-redirect"]["spec"]["rules"]
    assert "backendRefs" not in redirect
    policy, = (r for (kind, _), r in found.items() if kind == "BackendTrafficPolicy")
    assert policy["spec"] == {
        "targetRefs": [{"group": "gateway.networking.k8s.io", "kind": "HTTPRoute", "name": "sidelight"}],
        "httpUpgrade": [{"type": "sidelight-enrollment-v1"}],
        "timeout": {"http": {"requestTimeout": "0s", "connectionIdleTimeout": "0s"}}}


def options():
    found = render({"replicaCount": 0, "persistence": {"existingClaim": "old"},
                    "api": {"image": {"digest": "sha256:" + "a" * 64},
                            "env": [{"name": "SIDELIGHT_TEAM_ID", "value": "ABCDE12345"}]},
                    "followedSources": {"maxApps": -1, "perApp": {"maxReleases": 5, "maxMB": 0}},
                    "podAnnotations": {"k8s.v1.cni.cncf.io/networks": "tv-lan"}})
    assert found["Deployment", "sidelight"]["spec"]["replicas"] == 0
    assert not any(kind == "PersistentVolumeClaim" for kind, _ in found)
    assert pod(found)["volumes"][0]["persistentVolumeClaim"]["claimName"] == "old"
    api, env = container(found, "api")
    assert api["image"] == "sidelight-server@sha256:" + "a" * 64 == pod(found)["initContainers"][0]["image"]
    assert env["SIDELIGHT_TEAM_ID"] == "ABCDE12345"
    assert env["SIDELIGHT_FOLLOWED_MAX_APPS"] == "-1" and env["SIDELIGHT_FOLLOWED_APP_MAX_MB"] == "0"
    assert "SIDELIGHT_WEB_BIND" in container(found, "web")[1]

    s3 = {"enabled": True, "endpoint": "https://s3.example.com", "region": "r", "bucket": "apps",
          "existingSecret": "s"}
    found = render({"s3": s3, "persistence": {"size": "5Gi"}, "scratch": {"size": "8Gi"}})
    assert found["PersistentVolumeClaim", "sidelight-data"]["spec"]["resources"]["requests"]["storage"] == "5Gi"
    volumes = {v["name"]: v for v in pod(found)["volumes"]}
    assert volumes["scratch"]["emptyDir"] == {"sizeLimit": "8Gi"} and "signing" not in volumes

    found = render({"s3": s3, "scratch": {"storageClassName": "fast", "size": "8Gi"}})
    volume, = (v for v in pod(found)["volumes"] if v["name"] == "scratch")
    assert volume == {"name": "scratch", "ephemeral": {"volumeClaimTemplate": {"spec": {
        "accessModes": ["ReadWriteOnce"], "storageClassName": "fast",
        "resources": {"requests": {"storage": "8Gi"}}}}}}

    found = render({"certificates": [{"name": "1", "existingSecret": "123"}]})
    volume, = (v for v in pod(found)["volumes"] if v["name"] == "certificate-1")
    assert volume["secret"]["secretName"] == "123"

    found = render({"ingress": {"enabled": True, "hosts": ["store.example.com"]},
                    "tailscale": {"ingress": {"enabled": True}}})
    assert found["Ingress", "sidelight"]["spec"]["rules"][0]["host"] == "store.example.com"
    private = found["Ingress", "sidelight-tailscale"]
    assert private["metadata"]["annotations"] == {"tailscale.com/tags": "tag:sidelight-web"}
    assert private["spec"]["tls"] == [{"hosts": ["sidelight"]}]

    parent = [{"name": "gw"}]
    found = render({"gatewayRoutes": {"enabled": True, "items": [
        {"kind": "TCPRoute", "name": "tcp", "parentRefs": parent, "hostnames": ["a.example"], "externalDNS": True},
        {"kind": "UDPRoute", "name": "udp", "parentRefs": parent, "port": 53},
        {"kind": "HTTPRoute", "name": "web", "namespace": "edge", "parentRefs": parent,
         "rules": [{"timeouts": {"request": "0s"}}]}]},
        "backendTrafficPolicy": {"enabled": True, "spec": {
            "httpUpgrade": [{"type": "websocket"}], "timeout": {"tcp": {"connectTimeout": "5s"}}}}})
    tcp = found["TCPRoute", "tcp"]
    assert "hostnames" not in tcp["spec"]
    assert tcp["metadata"]["annotations"] == {"external-dns.alpha.kubernetes.io/hostname": "a.example"}
    assert found["UDPRoute", "udp"]["spec"]["rules"][0]["backendRefs"][0]["port"] == 53
    assert found["HTTPRoute", "web"]["spec"]["rules"] == [
        {"timeouts": {"request": "0s"}, "backendRefs": [{"name": "sidelight", "namespace": "apps", "port": 80}]}]
    policy = found["BackendTrafficPolicy", "web"]
    assert policy["metadata"]["namespace"] == "edge"
    assert [u["type"] for u in policy["spec"]["httpUpgrade"]] == ["websocket", "sidelight-enrollment-v1"]
    assert set(policy["spec"]["timeout"]) == {"http", "tcp"}


def refusals():
    def egress(*devices, **extra):
        return {"tailscale": {"egress": {"enabled": True, "devices": [
            {"name": n, "address": a} for n, a in devices]}}, **extra}

    refuse("replicaCount", {"replicaCount": 2})
    refuse("size", {"scratch": {"size": ""}})
    refuse("maxApps", {"followedSources": {"maxApps": -2}})
    refuse("teamId", {"devices": {"teamId": "ABCDE12345"}})
    refuse("devices", egress())
    refuse("address", egress(("tv", "192.168.1.5")))
    refuse("address", egress(("tv", "100.100.100.100")))
    refuse("listed twice", egress(("tv", "100.90.0.10"), ("phone", "100.90.0.10")))
    refuse("listed twice", egress(("tv", "100.90.0.10"), ("tv", "100.90.0.11")))
    refuse("must start with a letter", egress(("tv", "100.90.0.10"), fullnameOverride="1sidelight"))
    refuse("endpoint", {"s3": {"enabled": True, "region": "r", "bucket": "apps", "existingSecret": "s"}})
    refuse("already set by the chart", {"api": {"env": [{"name": "SIDELIGHT_LISTEN", "value": "x"}]}})
    refuse("listed twice", {"certificates": [{"name": "a", "existingSecret": "s"}] * 2})
    refuse("/certificates/0/name", {"certificates": [{"name": "../a", "existingSecret": "s"}]})
    refuse("existingSecret", {"certificates": [{"name": "a"}]})
    refuse("needs an HTTPRoute", {"backendTrafficPolicy": {"enabled": True}})


for check in (defaults, mock, options, refusals):
    check()
    print("PASS", check.__name__)
