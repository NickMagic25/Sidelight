"""Run python3 tools/test-tv-discovery.py with the local server and Rust build images.

The synthetic Bonjour responder shares the Linux API network namespace.
The advertised TCP peer sits on a separate internal bridge address and
closes TCP without pairing. This does not check multicast across networks.
No published ports, host mounts, image pulls, or real device discovery.
"""
import inspect
import secrets
import subprocess
import time
from contextlib import ExitStack
from pathlib import Path


def refuse():
    import socket

    with socket.create_server(("", 51555)) as listener:
        client, address = listener.accept()
        client.close()
        print(address[0])


def peer(api, target, token):
    """Respond on the API's isolated interface and advertise the TCP peer."""
    import http.client
    import json
    import socket
    import struct
    import threading

    def post(path, expected=200, **body):
        conn = http.client.HTTPConnection(api, 8080, timeout=50)
        try:
            conn.request("POST", "/api/v1/" + path, json.dumps(body),
                         {"Authorization": "Bearer " + token, "Content-Type": "application/json"})
            response = conn.getresponse()
            assert response.status == expected, f"{path} returned HTTP {response.status}"
            return json.load(response)
        finally:
            conn.close()

    slot = post("devices", 201, name="Test slot", platform="tvos")["id"]
    path = f"devices/{slot}/tv-setup"
    initial = post("setup", action="status", deviceId=slot)
    assert initial["enabled"] and not initial["enrolled"]

    # DNS-SD response: one PTR answer plus SRV, TXT and A records.
    def label(value):
        return bytes([len(value)]) + value

    def record(name, kind, data):
        return name + struct.pack("!HHIH", kind, 1, 20, len(data)) + data

    service = label(b"_remotepairing-manual-pairing") + label(b"_tcp") + label(b"local") + b"\0"
    instance = label(b"test-instance") + service
    host = label(b"test-peer") + label(b"local") + b"\0"
    address = socket.inet_aton(api)
    reply = (struct.pack("!6H", 0, 0x8400, 0, 1, 0, 3)
             + record(service, 12, instance)
             + record(instance, 33, struct.pack("!3H", 0, 0, 51555) + host)
             + record(instance, 16, label(b"model=AppleTV14,1") + label(b"name=Studio TV"))
             + record(host, 1, socket.inet_aton(target)))

    group = ("224.0.0.251", 5353)
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
    sock.bind(("", group[1]))
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, socket.inet_aton(group[0]) + address)
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, address)
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 255)
    answered = threading.Event()

    def advertise():
        while True:
            packet, sender = sock.recvfrom(8192)
            if sender[0] == api and service in packet[12:] and not (packet[2] & 0x80):
                sock.sendto(reply, group)
                answered.set()

    threading.Thread(target=advertise, daemon=True).start()
    for action in ("cancel", "select"):
        answered.clear()
        found = post(path, action="discover")
        assert answered.is_set(), f"No Bonjour query from the Linux helper ({found.get('code')})"
        ticket = found.get("setupId")
        choices = [{"id": "0", "name": "Studio TV"}]
        expected = {"status": "choose", "setupId": ticket, "devices": choices}
        assert ticket and found == expected, f"Unexpected discovery result ({found.get('code')})"
        if action == "cancel":
            assert post(path, action="cancel", setupId=ticket) == {"status": "ok"}
            stale = post(path, action="select", setupId=ticket, id="0")
            assert stale == {"status": "error", "code": "expired"}
        else:
            result = post(path, action="select", setupId=ticket, id="0")
            assert result == {"status": "error", "code": "pairing_failed"}
        assert post("setup", action="status", deviceId=slot) == initial
    print(slot)


def docker(*args, stdin=None, timeout=30):
    return subprocess.run(["docker", *args], input=stdin, text=True, check=True,
                          timeout=timeout, stdout=subprocess.PIPE).stdout.strip()


def main():
    dockerfile = Path(__file__).resolve().parents[1] / "apps/sidelight-server/Dockerfile"
    builder = next(word for word in dockerfile.read_text().split()
                   if word.startswith("rust:") and "@sha256:" in word)
    with ExitStack() as cleanup:
        network = docker("network", "create", "--internal", "--driver", "bridge",
                         "sidelight-tv-" + secrets.token_hex(6))
        cleanup.callback(docker, "network", "rm", network)
        if docker("network", "inspect", "-f", "{{.Internal}}", network) != "true":
            raise RuntimeError("Expected an isolated Docker network")

        def create(*args, net=network):
            container = docker("create", "--pull=never", "--network", net, "--read-only",
                               "--cap-drop=ALL", "--security-opt=no-new-privileges", *args)
            cleanup.callback(docker, "rm", "--force", "--volumes", container)
            return container

        def address(container):
            route = "{{range .NetworkSettings.Networks}}{{.NetworkID}} {{.IPAddress}} {{end}}"
            attached, ip = docker("inspect", "-f", route, container).split()
            if attached != network:
                raise RuntimeError("Unexpected network")
            return ip

        private = "size=32m,uid=65532,gid=65532,mode=0700"
        server = create("--tmpfs", "/state:" + private, "--tmpfs", "/data:" + private,
                        "-e", "SIDELIGHT_ALLOW_WEB_SETUP=1", "ghcr.io/second-light/sidelight-server:latest")
        docker("start", server)
        for attempt in range(20):
            try:
                docker("exec", server, "sidelight-server", "healthcheck")
                break
            except subprocess.CalledProcessError:
                if attempt == 19:
                    raise
                time.sleep(0.25)
        api = address(server)
        token = docker("exec", server, "sidelight-server", "token")
        python = ["--user=65532:65532", builder, "python3", "-I", "-c"]
        inert = create(*python, inspect.getsource(refuse) + "\nrefuse()")
        docker("start", inert)
        # Internal bridges can filter inter-container multicast. Keep the
        # DNS-SD responder in the isolated API namespace, never the host.
        script = inspect.getsource(peer) + "\nimport sys\npeer(*sys.argv[1:], sys.stdin.read())"
        client = create("-i", *python, script, api, address(inert), net="container:" + server)
        slot = docker("start", "-ai", client, stdin=token, timeout=90)
        if docker("wait", inert, timeout=5) != "0" or docker("logs", inert) != api:
            raise RuntimeError("The helper did not connect to the selected peer")
        docker("exec", server, "test", "!", "-e", f"/state/devices/{slot}/ipad.plist")
    print("PASS  Linux Bonjour discovery, TV choice, cancellation and refused pairing with no saved record")


if __name__ == "__main__":
    main()
