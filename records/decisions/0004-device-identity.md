# 0004: One device, two keys

**Status:** accepted, 2026-12-29. **Feature:** `crates/engine`

## Question
A device has a tunnel key (X25519, for WireGuard) and a path key (Ed25519, its `PeerId` on the relay). Access rules use a `DeviceId`. How do we know these all mean the same device? And where does the secret that protects path probes come from?

## Compared

| Option | For | Against |
|---|---|---|
| Convert one key into the other | One ID | Both roles leak and must be replaced together |
| One seed makes both keys | One backup | Both public keys still need distributing |
| **Two keys, listed together in the config** | Each can be replaced alone; simple | Whoever writes the config is trusted completely |
| Two keys, one signs the other | No need to trust the messenger | Adds little while a trusted file lists both |

| Probe secret from | Who knows it | Problem |
|---|---|---|
| **Both tunnel keys (Diffie-Hellman + HKDF)** | Only the two devices | A stolen tunnel key also exposes old probes |
| Control server | The server too | It could forge probes and steer paths |
| The WireGuard session | Only the two devices | Does not exist before the first handshake |

## Decision
Two independent keys, bound by one peer record: device id, tunnel key, path key, virtual IP. Each field must be unique. The probe secret is derived from the tunnel keys and mixes in all four public keys, so a wrong pairing fails instead of half-working.

**Only the tunnel key decides who someone is for access rules.** The path key is just a postal address.

## Revisit if
We build the control server and do not want to trust it fully. Then the path key should sign the tunnel key, similar to Tailscale's Tailnet Lock.
