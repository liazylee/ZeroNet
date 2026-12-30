# 0005: The agent, the first real program

**Status:** accepted, 2026-12-29. **Feature:** `crates/engine`, `apps/agent`

## Question
How do the virtual card, access rules, tunnel and path finder become one program without leaving a way around the rules?

## Compared

| Structure | For | Against |
|---|---|---|
| **One task owns tunnel and rules** | Nothing can slip between "is it allowed?" and "encrypt it"; no locks | Uses one CPU core |
| Locks around shared state | Parallel | Gaps between check and use; lock ordering |
| One task per peer | Scales | They share the rules and flows anyway |

| Virtual card library | For | Against |
|---|---|---|
| **tun-rs 2.8** (Apache-2.0) | Linux and Windows; loads `wintun.dll` from an exact path | Not yet run by us on Windows |
| tun 0.8 (WTFPL) | Used in our first demo | On Windows it searches several folders for the DLL, and one setting installs a default route |
| wintun-bindings (MIT) | Direct | Windows only |

## Decision
A socket-free `Engine` owns the tunnel and firewall. It takes bytes and returns bytes, so every security rule can be tested in memory. `apps/agent` adds the virtual card (tun-rs), the path finder and a loop.

```text
out: virtual card -> which device? -> allowed? -> encrypt -> best path
in:  best path -> decrypt, proves who sent it -> allowed? -> virtual card
```

- The **receiver's** check is the real protection. The sender's only saves traffic and lets replies in.
- When a queue is full, drop and count. Never wait for one slow peer.
- A changed config is checked completely first. If it is invalid, the old one stays.

Peers behind routers must also learn each other's addresses at run time. They will send them over the relay, authenticated like probes, as Tailscale does.

## Left for later
IPv6 inside the network, and "packet too big" messages (we use a card size of 1280 everywhere). Devices whose clock went backwards were on this list too; since 2026-12-30 their peers [call them back](../../docs/features/04-engine.md#a-clock-that-was-set-back).

## Revisit if
A measurement shows encryption filling one core below the speed we need, or tun-rs fails its first Windows test.
