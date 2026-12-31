#!/usr/bin/env python3
"""Local MeshNet administration. Run beside meshnet-control with Python 3.10+.

MESHNET_CONTROL selects the executable for init. MESHNET_ADMIN_ADDRESS selects
a local IP and port (default 127.0.0.1:8070). Keep the server folder private.
Without --network, everything is about the first network.
"""

import argparse
import http.client
import ipaddress
import itertools
import json
import os
from pathlib import Path
import re
import socket
import ssl
import stat
import subprocess
import sys


def init(folder, network, prefix):
    folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    path = folder / "admin.token"
    # Reserve the file before creating a network. Never overwrite another token.
    fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
    try:
        with os.fdopen(fd, "wb") as target:
            if os.name == "posix":
                os.fchmod(fd, 0o600)
            control = os.environ.get("MESHNET_CONTROL", "meshnet-control")
            # The control server writes just the token to stdout.
            subprocess.run([control, "init", folder, network, prefix],
                           stdout=target, check=True)
            os.fsync(target.fileno())
    except (subprocess.CalledProcessError, OSError):
        if path.stat().st_size == 0:
            path.unlink()
        raise
    print(f"Admin token saved in {path}. Keep it private.")


def local_address():
    address = os.environ.get("MESHNET_ADMIN_ADDRESS", "127.0.0.1:8070")
    host, _, port = address.rpartition(":")
    if host.startswith("[") and host.endswith("]"):
        host = host[1:-1]
    ip = ipaddress.ip_address(host)
    if ip.is_unspecified or ip.is_multicast or not 1 <= int(port) <= 65535:
        raise ValueError("use a local IP and port in MESHNET_ADMIN_ADDRESS")
    if not ip.is_loopback:
        # Only accept a specific address assigned to this computer.
        family = socket.AF_INET if ip.version == 4 else socket.AF_INET6
        with socket.socket(family) as check:
            check.bind((str(ip), 0))
    return str(ip), int(port)


class Admin:
    def __init__(self, folder, network=None):
        self.address = local_address()
        if network is not None and not re.fullmatch("[a-z0-9-]{1,63}", network):
            raise ValueError("a network's name has lowercase letters, digits and hyphens")
        self.pages = "/v1/admin/" + (f"networks/{network}/" if network else "")
        path = folder / "admin.token"
        mode = path.lstat().st_mode
        if not stat.S_ISREG(mode) or (os.name == "posix" and mode & 0o077):
            raise ValueError("admin.token must be a private regular file (chmod 600)")
        self.token = path.read_bytes().strip()
        if not re.fullmatch(rb"meshnet-admin-[0-9a-f]{64}", self.token):
            raise ValueError("invalid admin.token")
        # A chain in tls.crt starts with the server's own certificate.
        certificate = folder / "tls.crt"
        if os.name == "posix" and certificate.stat().st_mode & 0o022:
            raise ValueError("tls.crt is writable by other users")
        pem = certificate.read_text(encoding="ascii")
        leaf, end, _ = pem.partition("-----END CERTIFICATE-----")
        self.certificate = ssl.PEM_cert_to_DER_cert(leaf + end)
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        self.tls.minimum_version = ssl.TLSVersion.TLSv1_3
        self.tls.check_hostname = False
        # The exact local certificate is the sole trust anchor, checked below.
        self.tls.verify_mode = ssl.CERT_NONE

    def request(self, method, page, data=None):
        # http.client follows no redirects. Pin every connection before sending
        # even the request headers, and disallow an implicit second connection.
        conn = http.client.HTTPSConnection(*self.address, timeout=10, context=self.tls)
        try:
            conn.connect()
            conn.auto_open = False
            if conn.sock.getpeercert(binary_form=True) != self.certificate:
                raise ValueError("server certificate differs from tls.crt")
            headers = {"Authorization": b"Bearer " + self.token}
            body = None
            if data is not None:
                headers["Content-Type"] = "application/json"
                body = json.dumps(data).encode()
            conn.request(method, self.pages + page, body, headers)
            reply = conn.getresponse()
            if 300 <= reply.status < 400:
                raise ValueError("control server redirect refused")
            if method == "DELETE" and reply.status == 204:
                return None
            body = reply.read(4 * 1024 * 1024 + 1)
            if len(body) > 4 * 1024 * 1024:
                raise ValueError("admin response exceeds 4 MiB")
            doc = json.loads(body)
            if reply.status not in (200, 201):
                code = doc.get("error", "")
                if not re.fullmatch("[a-z_]+", code):
                    code = "unexpected_error"
                raise ValueError(f"{page} returned HTTP {reply.status} ({code})")
            return doc
        finally:
            conn.close()


def show(device):
    print(device["id"], device["name"], device["state"],
          device["fingerprint"], device["address"] or "-")


def allow(admin, source, destination, service):
    rule = admin.request("POST", "rules", {
        "source": source, "destination": destination, "service": service,
    })
    print(f"rule {rule['id']} allows {service} from {source} to {destination}")


def allow_ping(admin, ids):
    if len(ids) < 2 or len(set(ids)) != len(ids):
        raise ValueError("supply at least two distinct device IDs")
    devices = admin.request("GET", "devices?state=approved")["devices"]
    missing = set(ids) - {device["id"] for device in devices}
    if missing:
        raise ValueError(f"unapproved or unknown devices {sorted(missing)}")
    # POST returns the existing rule on a retry. Each direction is independent.
    for source, destination in itertools.permutations(ids, 2):
        allow(admin, source, destination, "ping")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--network", help="one of those that `networks` lists")
    commands = parser.add_subparsers(dest="command", required=True)
    create = commands.add_parser("init")
    create.add_argument("network")
    create.add_argument("prefix")
    commands.add_parser("networks", help="all networks, and their join lines")
    another = commands.add_parser("add-network", help="one more on the same server")
    another.add_argument("network_name")
    another.add_argument("prefix")
    commands.add_parser("list")
    approve = commands.add_parser("approve")
    approve.add_argument("id", type=int)
    approve.add_argument("fingerprint", help="compare with the device's own screen")
    commands.add_parser("remove").add_argument("id", type=int)
    commands.add_parser("allow-ping").add_argument("ids", type=int, nargs="+")
    grant = commands.add_parser("allow")
    grant.add_argument("source", type=int)
    grant.add_argument("destination", type=int)
    grant.add_argument("service", help="one service, for example tcp/39862")
    commands.add_parser("remove-rule").add_argument("id", type=int)
    commands.add_parser("rules")
    args = parser.parse_args()
    if os.name == "posix" and args.folder.exists() and args.folder.stat().st_mode & 0o022:
        raise ValueError("the control folder is writable by other users")
    if args.command == "init":
        init(args.folder, args.network, args.prefix)
        return
    if args.command in ("networks", "add-network"):
        args.network = None
    admin = Admin(args.folder, args.network)
    if args.command == "networks":
        for network in admin.request("GET", "networks")["networks"]:
            print(network["network"], network["prefix"], network["join"])
    elif args.command == "add-network":
        network = admin.request("POST", "networks", {
            "name": args.network_name, "prefix": args.prefix,
        })
        print(network["network"], network["prefix"], network["join"])
    elif args.command == "list":
        print("ID NAME STATE FINGERPRINT ADDRESS")
        for device in admin.request("GET", "devices")["devices"]:
            show(device)
    elif args.command == "approve":
        show(admin.request("POST", f"devices/{args.id}/approve",
                           {"fingerprint": args.fingerprint}))
    elif args.command == "remove":
        show(admin.request("DELETE", f"devices/{args.id}"))
    elif args.command == "allow-ping":
        allow_ping(admin, args.ids)
    elif args.command == "allow":
        allow(admin, args.source, args.destination, args.service)
    elif args.command == "remove-rule":
        admin.request("DELETE", f"rules/{args.id}")
        print(f"removed rule {args.id}")
    elif args.command == "rules":
        for rule in admin.request("GET", "rules")["rules"]:
            print(f"rule {rule['id']} allows {rule['service']} from {rule['source']}"
                  f" to {rule['destination']}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, http.client.HTTPException, subprocess.CalledProcessError) as err:
        sys.exit(f"error: {err}")
