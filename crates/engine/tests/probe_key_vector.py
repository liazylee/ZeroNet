"""Computes the expected value in src/keys.rs without using any of our code.

Needs Python's `cryptography`:  python3 crates/engine/tests/probe_key_vector.py
"""

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
from cryptography.hazmat.primitives.kdf.hkdf import HKDF
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat


def public(key):
    return key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)


# RFC 7748, section 6.1: two private keys and the shared secret they must give.
alice = X25519PrivateKey.from_private_bytes(bytes.fromhex(
    "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a"))
bob = X25519PrivateKey.from_private_bytes(bytes.fromhex(
    "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb"))
shared = alice.exchange(bob.public_key())
assert shared.hex() == "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"

path_ids = [public(Ed25519PrivateKey.from_private_bytes(bytes([n] * 32))) for n in (1, 2)]
devices = sorted(zip([public(alice), public(bob)], path_ids))
info = b"MeshNet probe key v1" + b"".join(tunnel + path for tunnel, path in devices)
print(HKDF(hashes.SHA256(), 32, None, info).derive(shared).hex())
