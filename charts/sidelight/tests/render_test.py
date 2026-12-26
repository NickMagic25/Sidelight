#!/usr/bin/env python3
"""Render the chart offline. Needs Helm and PyYAML."""

import json
from pathlib import Path
import subprocess
import tempfile

import yaml

CHART = Path(__file__).resolve().parents[1]
MOCK = CHART / "examples/gateway-s3.values.yaml"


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
    assert not any(k.startswith(("SIDELIGHT_S3", "SIDELIGHT_TAILSCALE", "SIDELIGHT_TEAM", "SIDELIGHT_OIDC", "SIDELIGHT_PUBLIC")) for k in env)
    assert not {"SIDELIGHT_NETWORK", "SIDELIGHT_STORAGE", "SIDELIGHT_TOKEN_FILE", "SIDELIGHT_STAGING_DIR"} & set(env)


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
    for name in ("s3", "auth"):
        secret = volumes[name]["secret"]
        assert secret["defaultMode"] == 0o440 and ("ExternalSecret", secret["secretName"]) in found
        for item in secret["items"]:
            assert f"{mounts[name]}/{item['path']}" in env.values()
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


def sign_in():
    base = {"enabled": True, "issuer": "https://id.example.com/application/o/sidelight/", "clientId": "sidelight",
            "publicUrl": "https://store.example.com/"}
    api, env = container(render({"auth": {"oidc": base}}), "api")
    assert env["SIDELIGHT_OIDC_ISSUER"] == base["issuer"]  # the slash is part of the name
    assert env["SIDELIGHT_PUBLIC_URL"] == "https://store.example.com"
    assert env["SIDELIGHT_OIDC_ADMIN_GROUPS"] == "admin" and env["SIDELIGHT_OIDC_USER_GROUPS"] == "user"
    assert env["SIDELIGHT_OIDC_SESSION_HOURS"] == "12" and env["SIDELIGHT_OIDC_GROUPS_CLAIM"] == "groups"
    assert not {"SIDELIGHT_OIDC_SCOPES", "SIDELIGHT_OIDC_CLIENT_SECRET_FILE", "SIDELIGHT_OIDC_CA_FILE"} & set(env)
    assert not any(m["name"].startswith("oidc") for m in api["volumeMounts"])

    found = render({"auth": {"oidc": {**base, "existingSecret": "client", "clientSecretKey": "s", "ca": {"existingSecret": "ca"},
                                      "adminGroups": ["ops", "Store Admins"], "scopes": ["openid", "groups"]}}})
    api, env = container(found, "api")
    assert env["SIDELIGHT_OIDC_ADMIN_GROUPS"] == "ops,Store Admins" and env["SIDELIGHT_OIDC_SCOPES"] == "openid groups"
    mounts = {m["name"]: m for m in api["volumeMounts"]}
    volumes = {v["name"]: v for v in pod(found)["volumes"]}
    for name, secret, key, var in (("oidc", "client", "s", "CLIENT_SECRET"), ("oidc-ca", "ca", "ca.crt", "CA")):
        assert mounts[name]["readOnly"] and volumes[name]["secret"]["secretName"] == secret
        item, = volumes[name]["secret"]["items"]
        assert item["key"] == key and env[f"SIDELIGHT_OIDC_{var}_FILE"] == f"{mounts[name]['mountPath']}/{item['path']}"
        assert "subPath" not in mounts[name]
    web, env = container(found, "web")
    assert not any("OIDC" in k for k in env) and [m["name"] for m in web["volumeMounts"]] == ["web-tmp"]

    for field, bad in (("issuer", ""), ("issuer", "http://id.example.com"), ("clientId", ""), ("publicUrl", ""),
                       ("publicUrl", "http://store.example.com"), ("publicUrl", "http://localhost.example.com"),
                       ("publicUrl", "https://store.example.com/app"), ("adminGroups", []), ("adminGroups", ["a,b"]),
                       ("userGroups", []), ("sessionHours", 0), ("sessionHours", 169)):
        refuse(field, {"auth": {"oidc": {**base, field: bad}}})
    refuse("already set by the chart", {"auth": {"oidc": base},
                                        "api": {"env": [{"name": "SIDELIGHT_OIDC_ISSUER", "value": "x"}]}})


def private_ca():
    def oidc(on=True, **ca):
        return {"auth": {"oidc": {"enabled": on, "issuer": "https://id.example.com", "clientId": "sidelight",
                                  "publicUrl": "https://store.example.com", "ca": ca}}}

    def source(found):
        api, env = container(found, "api")
        mount, = (m for m in api["volumeMounts"] if m["name"] == "oidc-ca")
        volume, = (v for v in pod(found)["volumes"] if v["name"] == "oidc-ca")
        assert mount["readOnly"] and "subPath" not in mount  # a subPath would never see a new CA
        kind, = set(volume) - {"name"}
        item, = volume[kind]["items"]
        assert env["SIDELIGHT_OIDC_CA_FILE"] == f"{mount['mountPath']}/{item['path']}"
        return kind, volume[kind], item["key"]

    sources = [{"configMap": {"name": "home-ca", "key": "root.pem"}}, {"inLine": "PEM"}]
    manager = {"enabled": True, "sources": sources}
    for values in (oidc(), oidc(on=False, trustManager=manager), oidc(on=False, existingConfigMap="ca")):
        found = render(values)
        assert not any(kind == "Bundle" for kind, _ in found)
        assert not any(v["name"] == "oidc-ca" for v in pod(found)["volumes"])
        assert "SIDELIGHT_OIDC_CA_FILE" not in container(found, "api")[1]

    kind, volume, key = source(render(oidc(existingConfigMap="home", key="root.pem")))
    assert (kind, volume["name"], key) == ("configMap", "home", "root.pem")
    kind, volume, key = source(render(oidc(existingSecret="home")))
    assert (kind, volume["secretName"], key) == ("secret", "home", "ca.crt")

    def bundle(values, **where):
        found = render(values, **where)
        (name, r), = ((name, r) for (kind, name), r in found.items() if kind == "Bundle")
        kind, volume, key = source(found)
        target = r["spec"]["target"]
        assert (kind, volume["name"]) == ("configMap", name) and target["configMap"] == {"key": key}
        assert target["namespaceSelector"] == {"matchLabels": {"kubernetes.io/metadata.name": where.get("namespace", "apps")}}
        assert r["apiVersion"] == "trust.cert-manager.io/v1alpha1" and "namespace" not in r["metadata"]
        assert r["spec"]["sources"] == sources
        return name

    names = {bundle(oidc(trustManager=manager), release=release, namespace=namespace)
             for release, namespace in (("sidelight", "apps"), ("sidelight", "b"), ("two", "apps"),
                                        ("b-sidelight", "a"), ("sidelight", "a-b"))}
    assert len(names) == 5, names
    assert bundle(oidc(trustManager={**manager, "name": "home-ca"}, key="root.pem")) == "home-ca"

    for clash in ({"existingConfigMap": "a", "existingSecret": "b"}, {"existingConfigMap": "a", "trustManager": manager},
                  {"existingSecret": "b", "trustManager": manager}, {"existingConfigMap": "a", "existingSecret": "a"}):
        refuse("choose only one", oidc(**clash))
    refuse("name at least one source", oidc(trustManager={"enabled": True}))


def refusals():
    def egress(*devices, **extra):
        return {"tailscale": {"egress": {"enabled": True, "devices": [
            {"name": n, "address": a} for n, a in devices]}}, **extra}

    refuse("replicaCount", {"replicaCount": 2})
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
    refuse("needs an HTTPRoute", {"backendTrafficPolicy": {"enabled": True}})


for check in (defaults, mock, options, sign_in, private_ca, refusals):
    check()
    print("PASS", check.__name__)
