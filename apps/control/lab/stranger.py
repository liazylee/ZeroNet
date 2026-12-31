"""A device and an admin written from the two contracts only. They share no code with MeshNet.

usage: stranger.py MESHNET_CONTROL FOLDER

Run by `demo.sh stress`, in a namespace of its own. FOLDER must exist and be empty. Needs the
Python package `cryptography`. Ends with status 0 if every check held.
"""

import base64
import collections
import hashlib
import http.client
import ipaddress
import json
import os
import random
import resource
import secrets
import signal
import socket
import sqlite3
import ssl
import struct
import subprocess
import sys
import threading
import time

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

PROGRAM, FOLDER = sys.argv[1:]
broken = []
# Python checks that the server has the key of its certificate. Which one it is, we check.
TLS = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
TLS.check_hostname = False
TLS.verify_mode = ssl.CERT_NONE


def check(holds, what):
    print(f"  {'ok ' if holds else 'NOT'} {what}", flush=True)
    if not holds:
        broken.append(what)


def public_bytes(key):
    return key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)


def ask(server, method, target, authorization, body=None):
    connection = http.client.HTTPSConnection("127.0.0.1", server.port, timeout=40, context=TLS)
    try:
        connection.connect()
        certificate = connection.sock.getpeercert(binary_form=True)
        assert hashlib.sha256(certificate).hexdigest() == server.fingerprint
        connection.request(method, target, body=body, headers={"authorization": authorization})
        answer = connection.getresponse()
        return answer.status, answer.getheader("meshnet-signature"), answer.read()
    finally:
        connection.close()


class Server:
    def __init__(self, name, port, prefix="10.77.0.0/24", lease_minutes=1440):
        self.folder, self.port = f"{FOLDER}/{name}", port
        made = subprocess.run(
            [PROGRAM, "init", self.folder, "home", prefix], capture_output=True, text=True, check=True
        )
        self.token = made.stdout.strip()
        with open(f"{self.folder}/control.toml", "w") as settings:
            settings.write(f'listen = "127.0.0.1:{port}"\nlease_minutes = {lease_minutes}\n')
        self.start()

    def start(self):
        # What a service or a terminal often gets.
        few_files = lambda: resource.setrlimit(resource.RLIMIT_NOFILE, (1024, 1024))
        self.process = subprocess.Popen(
            [PROGRAM, "run", self.folder],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, preexec_fn=few_files,
        )
        for line in self.process.stdout:
            if "#" in line:
                key, fingerprint = line.split("#")[1].strip().split(",")
                self.key, self.fingerprint = bytes.fromhex(key), fingerprint.removeprefix("sha256:")
                return
        raise RuntimeError("the server did not start")

    def kill(self, how=signal.SIGKILL):
        self.process.send_signal(how)
        self.process.wait()

    def admin(self, method, page, body=None):
        body = None if body is None else json.dumps(body)
        status, _, answer = ask(self, method, f"/v1/admin/{page}", f"Bearer {self.token}", body)
        return status, json.loads(answer) if answer else None

    def database(self):
        return sqlite3.connect(f"{self.folder}/control.db", timeout=10)


class Device:
    def __init__(self, server, name):
        self.server, self.name, self.difference = server, name, 0
        self.path_key = Ed25519PrivateKey.generate()
        self.path_id = public_bytes(self.path_key)
        self.tunnel_key = public_bytes(X25519PrivateKey.generate())

    def ask(self, method, target, body=b""):
        for _ in range(3):
            now = int(time.time() * 1000) + self.difference
            nonce = secrets.token_bytes(16)
            message = b"MeshNet device request v1\0" + self.server.key
            message += struct.pack(">Q", now) + nonce + hashlib.sha256(body).digest()
            message += struct.pack(">Q", len(method)) + method.encode() + target.encode()
            signature = base64.b64encode(self.path_key.sign(message)).decode()
            header = f"MeshNet {self.path_id.hex()}.{now}.{nonce.hex()}.{signature}"
            status, signed, answer = ask(self.server, method, target, header, body or None)
            if status != 401 or json.loads(answer)["error"] != "clock":
                break
            self.difference = json.loads(answer)["server_time"] - int(time.time() * 1000)
        return nonce.hex(), status, signed, answer

    def register(self):
        wish = {"name": self.name, "tunnel_key": base64.b64encode(self.tunnel_key).decode()}
        _, status, _, answer = self.ask("POST", "/v1/device/register", json.dumps(wish).encode())
        self.id = json.loads(answer)["device"]
        return status

    def fingerprint(self):
        text = b"MeshNet device fingerprint v1\0" + self.path_id + self.tunnel_key
        digits = hashlib.sha256(text).hexdigest()[:20]
        return "-".join(digits[i : i + 4] for i in range(0, 20, 4))

    def approve(self):
        return self.server.admin("POST", f"devices/{self.id}/approve", {"fingerprint": self.fingerprint()})

    def join(self):
        self.register()
        status, answer = self.approve()
        assert status == 200, answer

    def snapshot(self, held=None):
        after = f"?after={held}" if held else ""
        nonce, status, signature, answer = self.ask("GET", f"/v1/device/snapshot{after}")
        if status != 200:
            return status, None
        # Raises an error if the signature is wrong.
        Ed25519PublicKey.from_public_bytes(self.server.key).verify(
            base64.b64decode(signature), b"MeshNet snapshot v1\0" + answer
        )
        snapshot = json.loads(answer)
        assert snapshot["format"] == 2 and snapshot["request"] == nonce
        assert snapshot["device"]["path_id"] == self.path_id.hex()
        return status, snapshot


def rule(source, destination, service, machines=None):
    """With `machines`, about these behind `destination`, and not about `destination` itself."""
    to = {"gateway": destination.id, "prefix": machines} if machines else destination.id
    return {"source": source.id, "destination": to, "service": service}


def receiver(rule):
    """The device that gets the packets of a rule."""
    destination = rule["destination"]
    return destination["gateway"] if isinstance(destination, dict) else destination


def position(snapshot):
    return f"{snapshot['generation']}.{snapshot['version']}"


def the_contract():
    print("--- Does a device that knows only the contract get along with the server?")
    server = Server("contract", 8071)
    laptop, desk, guest = devices = [Device(server, name) for name in ("laptop", "desk", "guest")]
    check(laptop.snapshot()[0] == 403, "a stranger gets no snapshot")
    for device in devices:
        device.join()
    check(server.admin("POST", "rules", rule(laptop, desk, "tcp/443"))[0] == 201, "a rule is added")
    peers = [len(device.snapshot()[1]["peers"]) for device in devices]
    check(peers == [1, 1, 0], f"laptop and desk know each other, the guest nobody: {peers}")

    camera = rule(guest, desk, "tcp/443", "192.168.10.50/32")
    check(server.admin("POST", "rules", camera)[0] == 409, "no rule about a network that nobody published")
    status, lan = server.admin("POST", "published", {"gateway": desk.id, "prefix": "192.168.10.0/24"})
    check(status == 201, "the desk becomes a gateway")
    status, answer = server.admin("POST", "rules", camera)
    check(status == 201 and {**camera, "id": answer["id"]} == answer, "a rule for one camera there; the answer has the form of the request")
    check(server.admin("POST", "rules", camera) == (200, answer), "asked again, it is the same rule")
    seen = {device.name: device.snapshot()[1] for device in devices}
    check(seen["desk"]["device"]["publishes"] == ["192.168.10.0/24"], "the desk knows what it leads to")
    check([rule["destination"] for rule in seen["guest"]["rules"]] == [camera["destination"]], "the guest knows the camera")
    hidden = "192.168.10.0" not in json.dumps(seen["guest"]) and "192.168" not in json.dumps(seen["laptop"])
    check(hidden, "but not the size of the network, and the laptop nothing of it")
    status, gone = server.admin("DELETE", f"published/{lan['id']}")
    check(status == 200 and gone["rules"] == [answer], "withdrawn, with the rule about it")
    check(guest.snapshot()[1]["peers"] == [] and desk.snapshot()[1]["device"]["publishes"] == [], "and both have heard")
    server.kill()


def a_full_disk():
    print("--- The disk is full")
    disk = f"{FOLDER}/disk"
    os.mkdir(disk)
    subprocess.run(["mount", "-t", "tmpfs", "-o", "size=700k", "none", disk], check=True)
    try:
        server = Server("disk/net", 8072)
        laptop, desk = Device(server, "laptop"), Device(server, "desk")
        laptop.join(), desk.join()
        confirmed, refused = set(), 0
        for port in range(1, 65536):
            status, _ = server.admin("POST", "rules", rule(laptop, desk, f"udp/{port}"))
            if status == 201:
                confirmed.add(port)
            else:
                refused += 1
                if refused == 5:
                    break
        check(refused == 5, f"after {len(confirmed)} rules the server says that it cannot save more")
        check(laptop.snapshot()[0] == 200, "devices still get their snapshot")
        subprocess.run(["mount", "-o", "remount,size=5m", disk], check=True)
        status, _ = server.admin("POST", "rules", rule(laptop, desk, "tcp/1"))
        check(status == 201, "with space again it goes on, without a restart")
        server.kill()
        database = server.database()
        stored = {int(service[4:]) for service, in database.execute("SELECT service FROM rule WHERE service LIKE 'udp/%'")}
        check(confirmed == stored, f"{len(confirmed - stored)} confirmed rules lost, {len(stored - confirmed)} too many")
        check(database.execute("PRAGMA integrity_check").fetchone() == ("ok",), "the file is sound")
        database.close()
    finally:
        subprocess.run(["umount", "-l", disk])


def silent_strangers():
    print("--- A thousand strangers connect and say nothing")
    server = Server("silent", 8074)
    laptop, desk = Device(server, "laptop"), Device(server, "desk")
    laptop.join(), desk.join()
    began = time.monotonic()
    strangers = [socket.create_connection(("127.0.0.1", 8074), timeout=20) for _ in range(1000)]
    time.sleep(0.5)
    refused = 0
    while True:
        try:
            status, _ = laptop.snapshot()
            break
        except (OSError, http.client.HTTPException):
            refused += 1
            time.sleep(0.05)
    waited = time.monotonic() - began
    check(refused > 0, "with all places taken, a member is sent away")
    check(status == 200 and waited < 8, f"after {waited:.1f} s the strangers are gone, and it gets in")
    check(server.admin("POST", "rules", rule(laptop, desk, "tcp/443"))[0] == 201, "the server can still write to its database")
    for stranger in strangers:
        stranger.close()
    server.kill()


# Room for every address that is given back in this time. In a smaller network a fast computer
# soon has none left, and then nobody is a member any more.
CROWD = "10.77.0.0/19"


def everybody_at_once():
    print("--- Four admins, twelve devices, and kill -9 now and then, for half a minute")
    server = Server("crowd", 8073, prefix=CROWD, lease_minutes=5)
    lans = ["192.168.0.0/24", "192.168.1.0/24", "192.168.0.128/25", "192.168.0.0/23"]
    machines = ["192.168.0.7/32", "192.168.0.200/32", "192.168.1.0/28", "192.168.0.128/25"]
    devices = [Device(server, f"d{number}") for number in range(12)]
    for device in devices:
        device.register()
    stop, answers, complaints = threading.Event(), collections.Counter(), []
    seen = collections.Counter()

    def admin(seed):
        chance = random.Random(seed)

        def do(method, page, body=None):
            try:
                status, answer = server.admin(method, page, body)
                answers[status] += 1
                return answer
            except (OSError, http.client.HTTPException):
                answers["no answer"] += 1  # killed at this moment

        while not stop.is_set():
            one, other = chance.sample(devices, 2)
            what = chance.random()
            if what < 0.30:
                do("POST", f"devices/{one.id}/approve", {"fingerprint": one.fingerprint()})
            elif what < 0.31:
                do("DELETE", f"devices/{one.id}")
            elif what < 0.36:
                do("POST", "published", {"gateway": one.id, "prefix": chance.choice(lans)})
            elif what < 0.38:
                published = (do("GET", "published") or {}).get("published")
                if published:
                    do("DELETE", f"published/{chance.choice(published)['id']}")
            elif what < 0.60:
                published = (do("GET", "published") or {}).get("published")
                if published:
                    number = chance.choice(published)["gateway"]
                    gateway = next(device for device in devices if device.id == number)
                    do("POST", "rules", rule(one, gateway, chance.choice(["tcp", "ping"]), chance.choice(machines)))
            elif what < 0.80:
                do("POST", "rules", rule(one, other, chance.choice(["tcp/80", "tcp", "ping", "udp/53"])))
            elif what < 0.90:
                rules = (do("GET", "rules") or {}).get("rules")
                if rules:
                    do("DELETE", f"rules/{chance.choice(rules)['id']}")
            else:
                name = chance.choice(["same", one.name, f"x{one.name}"])
                do("PATCH", f"devices/{one.id}", {"name": name})

    def follow(device):
        held, last = None, 0
        while not stop.is_set():
            try:
                status, snapshot = device.snapshot(held)
            except (OSError, http.client.HTTPException):
                held = None
                time.sleep(0.05)
                continue
            except Exception as error:
                complaints.append(f"not according to the contract: {error!r}")
                return
            if status != 200:
                if status == 429:
                    complaints.append("a device was told that it asks too often")
                held = None
                time.sleep(0.3)
                continue
            own, peers, rules = snapshot["device"], snapshot["peers"], snapshot["rules"]
            if snapshot["version"] < last:
                complaints.append("the version went back")
            if any(own["id"] not in (rule["source"], receiver(rule)) for rule in rules):
                complaints.append("a rule about others")
            others = {rule["source"] + receiver(rule) - own["id"] for rule in rules}
            if others != {peer["id"] for peer in peers}:
                complaints.append("peers and rules do not fit together")
            publishes = [ipaddress.ip_network(prefix) for prefix in own["publishes"]]
            for to in [rule["destination"] for rule in rules if receiver(rule) == own["id"]]:
                if isinstance(to, dict):
                    seen["machines"] += 1
                    if not any(ipaddress.ip_network(to["prefix"]).subnet_of(network) for network in publishes):
                        complaints.append("a gateway got a rule about machines that it does not lead to")
            addresses = [own["address"]] + [peer["address"] for peer in peers]
            if len(set(addresses)) != len(addresses):
                complaints.append("one address twice")
            last, held = snapshot["version"], position(snapshot)

    threads = [threading.Thread(target=admin, args=(seed,)) for seed in range(4)]
    threads += [threading.Thread(target=follow, args=(device,)) for device in devices]
    for thread in threads:
        thread.start()
    for _ in range(6):
        time.sleep(4)
        server.kill()
        server.start()
    time.sleep(2)
    stop.set()
    for thread in threads:
        thread.join()
    server.kill()
    print(f"  the admins got: {dict(answers)}")
    check(answers[500] == 0, "the server never failed")
    check(not complaints, f"complaints of the devices: {complaints[:3]}")

    database = server.database()
    rows = lambda sql: database.execute(sql).fetchall()
    members = [address for address, in rows("SELECT address FROM device WHERE state = 'approved'")]
    resting = {address for address, in rows("SELECT address FROM resting_address")}
    network = ipaddress.ip_network(CROWD)
    check(members and all(ipaddress.ip_address(address) in network for address in members), f"{len(members)} members, all inside the network")
    check(not resting & set(members), f"none of the {len(resting)} resting addresses is in use")
    published = [(gateway, ipaddress.ip_network(prefix)) for gateway, prefix in rows("SELECT gateway, prefix FROM published")]
    apart = not any(a.overlaps(b) for number, (_, a) in enumerate(published) for _, b in published[:number])
    about = [(gateway, ipaddress.ip_network(prefix)) for gateway, prefix in rows("SELECT destination, prefix FROM rule WHERE prefix IS NOT NULL")]
    inside = all(any(gateway == g and prefix.subnet_of(network) for g, network in published) for gateway, prefix in about)
    check(apart and inside, f"{len(published)} published networks, none overlaps another, and {len(about)} rules about machines in them")
    check(seen["machines"] > 100, f"gateways were given such rules {seen['machines']} times, always with their network")
    versions = [version for version, in rows("SELECT version FROM audit ORDER BY id")]
    steps = all(after - before in (0, 1) for before, after in zip(versions, versions[1:]))
    check(steps and versions[-1:] == [rows("SELECT version FROM network")[0][0]], f"{len(versions)} log entries, no version missing")
    # Read the log again from the beginning. When did each address go, and when did it come back?
    left, early = {}, 0
    for at, action, detail in rows("SELECT at, action, detail FROM audit ORDER BY id"):
        address = detail.split("address ")[-1].split(",")[0]
        if action == "device removed":
            left[address] = at
        elif action == "device approved" and at - left.get(address, 0) <= 300:
            early += 1
    check(left and early == 0, f"of {len(left)} addresses given back, {early} were given out again before the lease ended")
    check(rows("PRAGMA integrity_check") == [("ok",)] and not rows("PRAGMA foreign_key_check"), "the file is sound")


the_contract()
a_full_disk()
silent_strangers()
everybody_at_once()
sys.exit(1 if broken else 0)
