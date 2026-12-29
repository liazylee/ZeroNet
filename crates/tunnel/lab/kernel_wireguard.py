"""Configures a Linux kernel WireGuard card, which normally needs the `wg` program.

kernel_wireguard.py CARD OWN_KEY_FILE LISTEN_PORT PEER_PUBLIC_KEY PEER_TUNNEL_IP
"""

import base64, socket, struct, sys

card, key_file, port, peer_key, peer_ip = sys.argv[1:]


def attribute(kind, data):
    """Netlink's building block: length, kind, data, padding to 4 bytes."""
    return struct.pack("=HH", 4 + len(data), kind) + data + b"\0" * (-len(data) % 4)


def request(netlink, family, command, version, data):
    """Sends one request and returns the first answer, after the headers."""
    REQUEST_AND_ACK = 1 | 4
    body = struct.pack("=BBH", command, version, 0) + data
    netlink.send(struct.pack("=IHHII", 16 + len(body), family, REQUEST_AND_ACK, 1, 0) + body)
    answer = netlink.recv(65536)
    if struct.unpack_from("=H", answer, 4)[0] == 2:  # an error report; 0 means success
        error = -struct.unpack_from("=i", answer, 16)[0]
        if error:
            raise OSError(error, "the kernel refused")
    return answer[20:]


NESTED = 0x8000
netlink = socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, 16)  # 16: generic netlink
# Ask which number the "wireguard" family has on this system.
answer = request(netlink, 16, 3, 1, attribute(2, b"wireguard\0"))
while struct.unpack_from("=H", answer, 2)[0] != 1:
    answer = answer[(struct.unpack_from("=H", answer)[0] + 3) & ~3:]
family = struct.unpack_from("=H", answer, 4)[0]
netlink.recv(65536)  # the acknowledgement

# Numbers from include/uapi/linux/wireguard.h
allowed_ip = (attribute(1, struct.pack("=H", socket.AF_INET))
              + attribute(2, socket.inet_aton(peer_ip)) + attribute(3, b"\x20"))
peer = (attribute(1, base64.b64decode(peer_key))
        + attribute(9 | NESTED, attribute(0 | NESTED, allowed_ip)))
request(netlink, family, 1, 1,
        attribute(2, card.encode() + b"\0")
        + attribute(3, base64.b64decode(open(key_file).read()))
        + attribute(6, struct.pack("=H", int(port)))
        + attribute(8 | NESTED, attribute(0 | NESTED, peer)))
