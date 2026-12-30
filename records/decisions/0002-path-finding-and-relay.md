# 0002: Finding a path, and the relay

**Status:** accepted, 2026-12-29. **Feature:** `crates/connectivity`, `apps/relay`

## Question
How do two devices behind routers reach each other, and what happens when they cannot?

## What others do
Tailscale and iroh start on a relay and upgrade to direct. NetBird tries its relay and ICE in parallel. EasyTier has its own hole-punching code.

## Compared

| Discovery | For | Against |
|---|---|---|
| **Own small STUN + path state machine** | It is the thing we want to learn; shares the tunnel's socket | We own the parser and edge cases |
| `is` 0.12.1 | Standalone ICE without I/O | Hides the lesson |
| webrtc-ice | Full ICE | Line being superseded |

| Relay | For | Against |
|---|---|---|
| **WebSocket (TLS in production)** | Passes most proxies; framing included | TCP: one lost packet delays those behind it |
| UDP | Best latency | Useless where UDP is blocked |
| TURN | Standard | Permissions are per IP, not per device |
| iroh-relay | Complete | Tied to iroh identities |

## Decision
Own STUN Binding subset, own path state machine (no I/O, injected clock), own relay on `tokio-tungstenite`. Start on the relay, probe direct at the same time, switch after several good probes.

On Linux, the UDP socket lets routers split packets, as WireGuard in the kernel does: otherwise a firewall that drops "packet too big" makes full packets vanish on a path that small probes prove. The standard library cannot set that option and `unsafe` is denied, so `crates/connectivity` uses `rustix`, on Linux only.

## Revisit if
Several network cards or IPv6 make candidates messy (use `is`), or relay latency is unacceptable (add QUIC datagrams).
