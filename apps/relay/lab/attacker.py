"""Somebody who controls the network between a device and the relay.

    attacker.py search CAPTURE ID...            which of these device ids are in it?
    attacker.py intercept PORT HOST:PORT CERT KEY REPORT
        plays the relay for everybody who connects to PORT, passes everything on to the
        real relay at HOST:PORT, and writes what it could read to REPORT
    attacker.py heard REPORT ID...              a summary of such a report

Shares no code with MeshNet: it is here to check on it.
"""

import socket
import ssl
import struct
import sys
import threading


def without_mask(data):
    """Each byte XORed with the one four places further on.

    Browsers and other WebSocket clients XOR what they send with four random bytes that
    are sent along. That is not encryption, but would hide an id from a plain search.
    Here the four bytes cancel out, wherever a message begins.
    """
    length = max(len(data) - 4, 0)
    first, second = int.from_bytes(data[:length], "big"), int.from_bytes(data[4:], "big")
    return (first ^ second).to_bytes(length, "big")


def conversations(capture):
    """The bytes in each direction of each connection of a pcap file (Ethernet, IPv4)."""
    data = open(capture, "rb").read()
    assert data[:4] == b"\xd4\xc3\xb2\xa1", "not the kind of capture that tcpdump writes here"
    found, packets, at = {}, 0, 24
    while at < len(data):
        (length,) = struct.unpack_from("<I", data, at + 8)
        frame = data[at + 16 : at + 16 + length]
        at += 16 + length
        packets += 1
        if frame[12:14] != b"\x08\x00":  # not IPv4, for example a question about an address
            continue
        packet = frame[14:]
        ip_header, protocol = (packet[0] & 15) * 4, packet[9]
        total = struct.unpack_from(">H", packet, 2)[0]
        body = packet[ip_header:total]
        if protocol == 6:
            name, content = "tcp", body[(body[12] >> 4) * 4 :]
        elif protocol == 17:
            name, content = "udp", body[8:]
        else:
            continue
        key = (name, packet[12:20], body[:4])
        found[key] = found.get(key, b"") + content
    return packets, found


def search(capture, ids):
    packets, found = conversations(capture)
    for protocol in ("tcp", "udp"):
        # The empty bytes between two conversations cannot complete an id by chance.
        data = bytes(64).join(text for key, text in found.items() if key[0] == protocol)
        hidden = without_mask(data)
        counts = [hidden.count(without_mask(bytes.fromhex(id))) for id in ids]
        print(f"{protocol}_bytes={len(data)}", *(f"{protocol}_id{n}={c}" for n, c in enumerate(counts, 1)))
    print(f"packets={packets}")


def heard(report, ids):
    lines = [line.split() for line in open(report)]
    print(*(f"{word}={sum(line[0] == word for line in lines)}" for word in ("accepted", "refused")))
    for who in ("device", "relay"):
        texts = [bytes.fromhex(line[2]) for line in lines if line[:2] == ["read", who]]
        data = without_mask(b"".join(texts))
        counts = [data.count(without_mask(bytes.fromhex(id))) for id in ids]
        print(f"{who}_bytes={sum(map(len, texts))}", *(f"{who}_id{n}={c}" for n, c in enumerate(counts, 1)))


def intercept(port, relay, certificate, key, report):
    ours = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ours.load_cert_chain(certificate, key)
    careless = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    careless.check_hostname = False
    careless.verify_mode = ssl.CERT_NONE
    host, relay_port = relay.split(":")

    def note(text):
        with open(report, "a") as file:
            file.write(text + "\n")

    def copy(source, target, who):
        try:
            while data := source.recv(65536):
                note(f"read {who} {data.hex()}")
                target.sendall(data)
        except OSError:
            pass

    def handle(victim):
        encrypted = victim.recv(1, socket.MSG_PEEK) == b"\x16"
        real = socket.create_connection((host, int(relay_port)))
        try:
            if encrypted:
                victim = ours.wrap_socket(victim, server_side=True)
                real = careless.wrap_socket(real)
        except (OSError, ssl.SSLError) as error:
            note(f"refused {error}")
            return
        note("accepted")
        threading.Thread(target=copy, args=(real, victim, "relay"), daemon=True).start()
        copy(victim, real, "device")

    listener = socket.create_server(("0.0.0.0", int(port)))
    note("listening")
    while True:
        victim, _ = listener.accept()
        threading.Thread(target=handle, args=(victim,), daemon=True).start()


match sys.argv[1:]:
    case ["search", capture, *ids]:
        search(capture, ids)
    case ["heard", report, *ids]:
        heard(report, ids)
    case ["intercept", port, relay, certificate, key, report]:
        intercept(port, relay, certificate, key, report)
    case _:
        sys.exit(__doc__)
