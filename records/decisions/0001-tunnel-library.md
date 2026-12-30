# 0001: Encrypted tunnel library

**Status:** accepted, 2026-12-29. **Feature:** `crates/tunnel`

## Question
How do two peers prove their identity and exchange private IP packets, when the same encrypted bytes must travel over direct UDP or through a relay?

## Compared

| Option | For | Against |
|---|---|---|
| **boringtun 0.7.1** (BSD-3) | WireGuard; bytes in, bytes out; needs no socket or TUN | Slow upkeep; macOS and Windows ARM64 not listed as supported |
| gotatun-noise 0.1.0 (MPL-2.0) | Protocol-only; its parent project tests ARM64 | First released three weeks ago |
| defguard_boringtun 0.7.3 (BSD-3) | Current dependencies | Small user base |
| NepTUN (BSD-3) | Used by Nord | Not on crates.io |
| snow 0.10.3 (Apache/MIT) | Teaches the most | We would write replay protection, rekeying and DoS defence ourselves |
| quinn 0.11.12 (MIT/Apache) | QUIC with TLS identity | Has its own path logic; awkward to relay |

## Decision
Use **boringtun 0.7.1**, hidden behind our own small API so it can be replaced. It is transport-agnostic, and the PRD forbids inventing cryptography. In research it built on Windows and passed a handshake and one packet in memory.

Measured 2026-12-30: it replaces session keys without losing a packet (430 seconds of real time, six patterns of traffic), and works with the WireGuard in Linux 5.15 and 7.0.

## Revisit if
ARM64 becomes a near-term target, or we hit a boringtun bug nobody fixes. gotatun-noise is next; it also speaks WireGuard.
