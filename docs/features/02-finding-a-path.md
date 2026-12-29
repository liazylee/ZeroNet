# 02: Finding a path between two devices

**Status:** works in the lab. **Code:** `crates/connectivity`, `apps/relay`

## What problem does this solve?

Your laptop at home and your PC at the office both have internet, yet neither can simply send a packet to the other. The reason is **NAT**.

There are not enough internet addresses for every device, so a home has one *public* address, held by the router. Devices behind it get *private* addresses such as `10.1.0.2`, which mean nothing outside. When your laptop sends a packet out, the router replaces the private address with its own, and writes a note: "outside port 4000 belongs to the laptop; it is talking to server X". Replies from X match the note and are let in. A packet that matches no note is dropped, because the router has no idea who it is for.

So a device behind a router can **start** a conversation but cannot be **called**. With two such devices, each waits for the other to call first.

There are two ways out, and we use both:

- **Hole punching.** Both devices send to each other's public address at about the same time. Each outgoing packet makes its own router write a note about the other side. The first packet may be dropped, but the next one matches a note and gets in. No router settings change.
- **A relay.** Both devices call a public server, and it passes packets between them. This nearly always works, but it takes a detour and costs someone bandwidth.

## How does it work?

```text
                     public server
                +---------------------+
                |  STUN       relay   |
                +---^-----------^-----+
   "what address    |           |    always-on
    do you see?"    |           |    connection (TCP)
             +------+--+     +--+------+
 device a ---| router a|=====|router b |--- device b
 10.1.0.2    +---------+  ^  +---------+    10.2.0.2
            203.0.113.2   |  198.51.100.2
                          direct path (UDP), once punched
```

A walk through one real run, situation (a) in the demo below:

1. **0.14 s.** Device a asks the STUN server "what address do you see?" The answer is `203.0.113.2:4000`: the router's address, not a's own. Now a knows where the outside world can aim. Device b does the same.
2. **0.16 s.** Both are logged in to the relay. Data flows at once, so nobody waits for hole punching.
3. They swap addresses. In the demo this goes through a shared folder, **a stand-in for our future control server**.
4. Every half second each sends a small **probe** (a ping) to the other's public address, and answers the pings it gets.
5. **2.35 s.** Device b has had five answers in a row. It moves its data to the direct path. Device a follows at 3.35 s. Each side decides for itself, and both accept packets from either path meanwhile, so nothing is lost.
6. The probes continue. They measure the round trip, prove the path is alive, and stop the routers from discarding their notes, which they often do after about 30 silent seconds.

### When does it change its mind?

```text
            5 good probes in a row
 +-------+ ------------------------> +--------+
 | relay |                           | direct |
 +-------+ <------------------------ +--------+
   start    2 seconds without an answer
```

Moving up is slow and moving down is fast, because a wrong "direct" loses data while a needless "relay" only costs some speed. If direct dies soon after we chose it, the next attempt needs 10 good probes, then 20, then 40. Without this, a half-broken path would make us jump back and forth (*flapping*). A direct path that lasts a minute clears the penalty.

### Why can't a stranger redirect my traffic?

Anyone can send a UDP packet and lie about where it came from. So a probe only counts if:

| Check | Stops |
|---|---|
| It carries an HMAC-SHA256 tag made with a key only these two devices have | forged or altered probes |
| It names the expected sender | our own probe bounced back at us |
| An answer repeats the random number of a ping we sent to *that* address, less than a second ago, and is counted once | recorded or late answers |
| A ping has a sequence number not seen before | recorded pings |

And a ping alone never moves the path; only answers to our own pings do. This cannot stop someone who controls a router *between* the devices: they can always drop packets, or pass probes and drop data. They still cannot read the data, which is the [tunnel's](01-encrypted-tunnel.md) job.

### Three kinds of packet, one socket

The router's note belongs to one port. If STUN used a different port from the data, it would describe the wrong note. So STUN, probes and data share a single socket and must be told apart on arrival. The first byte does not help: a STUN answer and a WireGuard handshake both start with `01`. We look at bytes 4 to 7 for STUN's fixed marker (and check that it came from our STUN server); our probes start with `MNP1`.

### The relay

A WebSocket connection: ordinary web traffic, which strict networks tend to let through. To log in, the relay sends a random number and the device signs it, together with the relay's name, with its **Ed25519** key. The public half of that key *is* the device's identity. After that, a device only says who a packet is *for*; the relay itself writes who it is *from*. It forwards only between pairs on its list. Each device has a queue of 128 packets, and when that is full new ones are thrown away, so one slow device cannot hold up the rest.

## What did we choose, and what did we reject?

Our own small STUN client, path logic and relay, instead of a complete ICE library, TURN or iroh. See [decision 0002](../../records/decisions/0002-path-finding-and-relay.md). Choices made while building:

- **HMAC for probes, not encryption.** Simple, with no "never reuse this number" rule to get wrong. The price: someone watching the wire can read the device ids in probes.
- **Path logic without network or clock.** It is given packets and the time, and returns packets to send. Ten minutes of bad network is tested in milliseconds.
- **2 seconds before falling back.** Shorter recovers faster but mistakes brief loss for a dead path. We have not measured the alternatives.

## Try it yourself

From PowerShell, in the repository folder. The first build takes longer; after that, about 30 seconds.

```powershell
wsl -d MeshNetLab -u root -- bash crates/connectivity/lab/demo.sh
```

It builds three separate little internets and removes them afterwards. Output from a real run; ids, times and ports will differ a little:

```text
building...
running three situations at once, about 30 seconds...

=== (a) two friendly routers
[  0.14s] b: STUN says my address 10.2.0.2:4000 looks like 198.51.100.2:4000
[  0.14s] a: STUN says my address 10.1.0.2:4000 looks like 203.0.113.2:4000
[  0.16s] b: path is relay (starting point), round trip 5.4 ms
[  0.16s] a: path is relay (starting point), round trip 0.6 ms
[  2.35s] b: path is direct 203.0.113.2:4000 (5 direct probes in a row answered), round trip 0.9 ms
[  3.35s] a: path is direct 198.51.100.2:4000 (5 direct probes in a row answered), round trip 1.1 ms
[  8.14s] a: finished on direct 198.51.100.2:4000. received 110 by relay + 289 direct, 0 lost, longest gap 23 ms
[  8.14s] b: finished on direct 203.0.113.2:4000. received 160 by relay + 239 direct, 0 lost, longest gap 24 ms
relay carried:  a5ab881e -> 4d7a154d: 166 frames, 1814 bytes, 0 dropped
relay carried:  4d7a154d -> a5ab881e: 116 frames, 1414 bytes, 0 dropped
RESULT: both devices finished on direct, as expected

=== (b) router a is symmetric
[  0.14s] a: STUN says my address 10.1.0.2:4000 looks like 203.0.113.2:10204
[  0.14s] b: STUN says my address 10.2.0.2:4000 looks like 198.51.100.2:4000
[  0.16s] a: path is relay (starting point), round trip 5.5 ms
[  0.16s] b: path is relay (starting point), round trip 0.6 ms
[ 12.14s] a: finished on relay. received 599 by relay + 0 direct, 0 lost, longest gap 23 ms
[ 12.14s] b: finished on relay. received 599 by relay + 0 direct, 0 lost, longest gap 23 ms
relay carried:  432ad71e -> dda8723f: 607 frames, 5504 bytes, 0 dropped
relay carried:  dda8723f -> 432ad71e: 607 frames, 5504 bytes, 0 dropped
RESULT: both devices finished on relay, as expected

=== (c) friendly routers, direct path cut for 8 s
[  0.15s] a: STUN says my address 10.1.0.2:4000 looks like 203.0.113.2:4000
[  0.15s] b: STUN says my address 10.2.0.2:4000 looks like 198.51.100.2:4000
[  0.16s] a: path is relay (starting point), round trip 5.5 ms
[  0.16s] b: path is relay (starting point), round trip 0.7 ms
[  2.35s] a: path is direct 198.51.100.2:4000 (5 direct probes in a row answered), round trip 0.6 ms
[  3.35s] b: path is direct 203.0.113.2:4000 (5 direct probes in a row answered), round trip 0.8 ms
[  7.12s] --- the internet starts dropping direct UDP between the routers
[  8.86s] b: path is relay (direct path silent for 2001 ms), round trip 0.9 ms
[  8.86s] a: received nothing for 1741 ms
[  8.87s] a: path is relay (direct path silent for 2001 ms), round trip 4.6 ms
[  8.87s] b: received nothing for 1760 ms
[ 15.13s] --- direct UDP works again
[ 20.38s] b: path is direct 203.0.113.2:4000 (10 direct probes in a row answered), round trip 0.8 ms
[ 20.39s] a: path is direct 198.51.100.2:4000 (10 direct probes in a row answered), round trip 0.8 ms
[ 26.15s] b: finished on direct 203.0.113.2:4000. received 687 by relay + 525 direct, 87 lost, longest gap 1760 ms
[ 26.15s] a: finished on direct 198.51.100.2:4000. received 737 by relay + 476 direct, 86 lost, longest gap 1741 ms
relay carried:  ecebfa93 -> d0459193: 701 frames, 6742 bytes, 0 dropped
relay carried:  d0459193 -> ecebfa93: 751 frames, 7142 bytes, 0 dropped
RESULT: both devices finished on direct, as expected
```

What to look for:

- **(a)** The "longest gap" is about 20 ms, the normal spacing of the test packets. Moving from relay to direct lost nothing.
- **(b)** Router a now picks a new random outside port for *every destination* (a **symmetric** NAT). The port STUN reported is only valid for talking to the STUN server, so b aims at the wrong port, and router b does not recognise the port that a's probes really come from. No hole, so they stay on the relay.
- **(c)** After the cut, data stops for about 1.8 seconds. That is the 2-second limit, minus the time since the last good probe. Coming back takes about 5 seconds, for the 10 good probes, and loses nothing.

The tests, on Windows and then in the lab:

```powershell
cargo test -p meshnet-connectivity -p meshnet-relay
wsl -d MeshNetLab -u root -- env CARGO_TARGET_DIR=/root/target-connectivity /root/.cargo/bin/cargo test -p meshnet-connectivity -p meshnet-relay
```

Expect 30 passes on each: 10 for formats and signatures, 11 for path logic, 9 for the relay and the whole thing together.

### A trap we fell into

At first device b never got a STUN answer, though the relay worked. The server has two network cards. Listening on "any address", it received b's question on one address and answered from the *other*. Router b saw a packet from a stranger and dropped it. TCP, which the relay uses, always answers from the right address; UDP does not. The STUN server must listen on one specific address.

## What works, what doesn't, what is unproven

| Claim | How we know |
|---|---|
| Direct path between two port-preserving NATs; relay with one symmetric NAT | Linux lab, simulated routers |
| Falls back when direct dies: 1.5 to 1.8 s of silence, 76 to 87 of the 50-per-second packets lost | Linux lab, three complete runs |
| Forged, altered, replayed, late and misdirected probes never move the path | Tests, Windows and Linux |
| No flapping: a path going 4 s up, 4 s down for 10 minutes caused 2 switches; 5% random loss for 10 minutes caused none after the first | Simulated network and clock, Windows and Linux |
| STUN reads the official samples (RFC 5769) and survives damaged input | Tests, Windows and Linux |
| Relay refuses unknown devices, false identities, forbidden pairs and oversized frames; a stalled device does not delay others | Tests over local connections, Windows and Linux |
| STUN, probes and data share one socket on Windows too | Test within one PC, no router in between |

**Not proven:**

- **Real routers and the real internet.** Real NATs vary more than our two simulated kinds. We cannot say how often direct will work.
- **Windows Firewall.** Never tested between two PCs.
- **Many devices, heavy traffic, long runs.** Never measured. The longest real run was 26 seconds, so keeping a router's note alive past its 30-second limit is designed for but not demonstrated.

**Known limits:**

- **The relay has no TLS.** Data is protected by the tunnel, but an observer sees which devices talk, and someone in the middle could take over a connection after login. Do not put it on the internet like this.
- **Where does the probe key come from?** Still open. The caller must supply one secret per pair. Likely answers: derive it from both devices' tunnel keys, or have the control server hand it out (which would then know it).
- Strangers can use up the relay's 1,024 connection slots for up to 5 seconds at a time, because a slot is taken before login. A public relay also needs a limit per address.
- The relay limits connections and frame size, but not bandwidth. Its list of pairs is fixed at start.
- If the relay connection dies silently, we may need up to 30 seconds to notice.
- Probing costs each side roughly 470 bytes per second per direct peer, about 40 MB a day. Too much for phones or large networks.
- Only the address you bind to and the STUN address are found. Other network cards are not searched, a peer cannot be removed yet, and IPv6 paths are untested.
- If a device restarts with its clock set back, peers ignore its pings as "recorded" until the clock catches up. It then stays on the relay.

## Where is the code?

In reading order:

1. `crates/connectivity/src/stun.rs`: "what is my public address?"
2. `crates/connectivity/src/probe.rs`: is it really my peer answering?
3. `crates/connectivity/src/path.rs`: which way should packets go? **The heart of it.** Then `tests/path.rs`, which plays out the bad cases.
4. `crates/connectivity/src/endpoint.rs`: the real socket, tying it together.
5. `crates/connectivity/src/relay_protocol.rs` and `apps/relay/src/lib.rs`: the two halves of the relay.
6. `crates/connectivity/lab/demo.sh`: how to fake an internet.

## Words to know

- **NAT**: a router replacing private addresses with its public one, and remembering who asked.
- **Symmetric NAT**: one that uses a different outside port per destination. Hole punching usually fails.
- **STUN**: a small protocol for asking "what address do you see me as?"
- **Hole punching**: both sides send first, so both routers expect the other.
- **Candidate**: an address that might work and is worth probing.
- **Relay**: a public server that passes packets along.
- **UDP / TCP**: UDP sends single packets with no promises; TCP is a reliable, ordered stream.
- **HMAC**: a short tag that only someone with the shared key can make or check.
- **Replay**: recording a genuine packet and sending it again later.
- **Round trip**: the time for a packet to get there and its answer to come back.
