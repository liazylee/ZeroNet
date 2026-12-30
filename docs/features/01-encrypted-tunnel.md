# 1. The encrypted tunnel

**Status:** the library is built and tested on Windows and Linux. The demo here joins it to a network card on Linux; the program that does so properly is the [agent](05-agent.md).

## What problem does this solve?

Your laptop is in a café and your server is at home. You want them to act as if one private cable joined them, but the only path is the internet, where every machine along the way can read, change, copy or fake what passes.

A tunnel makes that private cable out of the public path. Each computer gets an extra, virtual network card with a private address such as `10.77.0.1`. Whatever a program sends to that card is locked in an encrypted envelope, carried over the internet, and unlocked by the other computer. The programs notice nothing: `ping`, a browser or a database client works unmodified.

It has to guarantee four things:

| Someone on the path tries to... | The tunnel |
|---|---|
| read a packet | encrypts it |
| change a packet | detects it and drops it |
| record a packet and send it again later | recognises the repeat and drops it |
| pretend to be your server | fails, because they lack its private key |

## How does it work?

```text
   Computer A                                                   Computer B
   ping 10.77.0.2                                               kernel answers the ping
      |                                                                  ^
      v                                                                  |
   virtual card (TUN)                                       virtual card (TUN)
      | plain packet                                                     | plain packet
      v                                                                  |
   Tunnel::send  -- which peer owns 10.77.0.2?       is A allowed --  Tunnel::receive
      |             lock with B's session key        to use this         ^
      v                                              address?            |
   UDP socket ============ encrypted bytes, public internet ======= UDP socket
```

**The library is only the two `Tunnel` boxes.** It takes bytes and returns bytes, and never opens a socket or a network card. So the same code will work when the bytes travel through a relay (feature 2), and tests need no network at all.

### One real ping, step by step

This is what the demo below recorded on the wire. The lengths are bytes inside each UDP packet:

```text
A > B  length 148    1. "Hello, it's A"
B > A  length 92     2. "Hello A, it's B"
A > B  length 32     3. "Confirmed" (an empty message)
A > B  length 116    4. the ping
B > A  length 116    5. the answer
```

1. `ping` writes an 84-byte packet to `10.77.0.2`. The operating system puts it on A's virtual card and our program hands it to `Tunnel::send`. The tunnel looks up **who owns `10.77.0.2`** and finds B. There are no shared keys with B yet, so it keeps the packet and returns a *handshake* message instead. That message is made with B's public key, so only B can read who is calling.
2. B unlocks it, sees A's public key, and checks that A is on its list. It answers with a message that only the real B could make. Both sides can now compute the same fresh *session keys*. The keys themselves are never sent.
3. A confirms, then releases the waiting ping.
4. The ping is 84 bytes; 32 are added (16 of header, 16 of seal), making 116. B checks the seal, checks that the message number has not been used before, and unlocks it.
5. Before delivering, B asks one more question: **does A own the address this packet claims to come from?** Encryption proves *who* sent a packet, not that its contents are honest. Without this check, any member of the network could pose as any other. boringtun leaves this check to its user, so it is ours.

Later pings skip steps 1 to 3. In the recording below the first ping took about 5 ms and the next two under 0.5 ms.

### Three details that shape the code

- **Peers are known by key, never by internet address.** A laptop that moves from café to train changes address but not key. A handshake names its sender by key; later messages carry a number we gave that peer.
- **Nothing happens without a clock.** If the hello is lost, someone must send it again. The library starts no threads, so the program must call `Tunnel::tick` about every 250 ms. Retries, key changes and keepalives all come out of it.
- **The virtual card's packets must be smaller than usual.** Locking adds 32 bytes and the outer UDP/IP headers another 28. The demo card allows 1280 bytes, which becomes 1340 on the outside and fits an ordinary 1500-byte link with room to spare.

## What did we choose, and what did we reject?

The cryptography is [WireGuard](https://www.wireguard.com/), provided by Cloudflare's **boringtun** library. We rejected assembling our own from a lower-level toolkit (we would have to write replay protection and key rotation ourselves) and QUIC (it wants to manage network paths, which is our job). The full comparison is in [decision 0001](../../records/decisions/0001-tunnel-library.md).

What we added around boringtun:

| boringtun | This crate |
|---|---|
| handles one peer | handles many: picks the peer by destination going out, and by key or number coming in |
| does not check addresses inside the tunnel | rejects a source address its sender does not own |
| panics if given too small a buffer | always uses a buffer big enough for any IP packet |
| releases waiting packets only when asked | releases them as soon as a session works, whichever side started it |
| reports errors in its own terms | returns typed errors and counts every drop by reason |

For the demo's virtual card we used the `tun` crate over `tun-rs`, which pulled in a route manager we do not need. The library itself does not depend on either.

## Try it yourself

Run these from the repository root. The demos need Linux with Docker; the lab is described in the [docs README](../README.md#the-test-lab).

**The demo.** It builds two pretend computers inside Linux, joins them with a pretend cable, and starts one end of a tunnel in each. It then pings through the tunnel with a known text inside each ping, while `tcpdump` (a tool that records network traffic) listens both on the cable and inside the tunnel. It takes a few seconds once compiled and removes everything it created.

```sh
tests/network-lab/run.sh tunnel
```

Real output, shortened where marked `...`. Your keys and times will differ:

```text
== 1. Two computers joined by one cable
== 2. Each makes a key pair and starts its end of the tunnel
A is EJOyEmbSO8DORrBhPl28ZgtBwZs6BZvsobuoiaMQpXw=
B is uwjhqqf6UIjP7+tEjGOt5tGbW4um+hWTRgq+3uH8FGo=
== 3. Start listening, then ping B through the tunnel
PATTERN: 0x4d4553484e45542d5345435245542121
PING 10.77.0.2 (10.77.0.2) 56(84) bytes of data.
64 bytes from 10.77.0.2: icmp_seq=1 ttl=64 time=4.98 ms
64 bytes from 10.77.0.2: icmp_seq=2 ttl=64 time=0.256 ms
64 bytes from 10.77.0.2: icmp_seq=3 ttl=64 time=0.448 ms
...
-- the largest packet the tunnel card accepts (1280 bytes), fragmentation forbidden
1260 bytes from 10.77.0.2: icmp_seq=1 ttl=64 time=0.429 ms
== 4. What each listener saw
-- on the wire (the first 12 messages):
23:11:14.212469 IP 192.0.2.1.51820 > 192.0.2.2.51820: UDP, length 148
23:11:14.214892 IP 192.0.2.2.51820 > 192.0.2.1.51820: UDP, length 92
23:11:14.216202 IP 192.0.2.1.51820 > 192.0.2.2.51820: UDP, length 32
23:11:14.216228 IP 192.0.2.1.51820 > 192.0.2.2.51820: UDP, length 116
23:11:14.216336 IP 192.0.2.2.51820 > 192.0.2.1.51820: UDP, length 116
...
-- inside the tunnel:
23:11:14.216271 IP 10.77.0.1 > 10.77.0.2: ICMP echo request, id 1176, seq 1, length 64
23:11:14.216284 IP 10.77.0.2 > 10.77.0.1: ICMP echo reply, id 1176, seq 1, length 64
...
times 'MESHNET-SECRET!!' is readable on the wire:       0
times 'MESHNET-SECRET!!' is readable inside the tunnel: 12
PASS
```

Notice what the wire still reveals: which two addresses are talking, when, and how much. A tunnel hides contents, not the fact that you are communicating.

**The same demo against someone else's WireGuard.** Linux has its own WireGuard built in, written by other people. With `kernel`, computer B uses that instead of our code. It also copies a 5 MB file over TCP:

```sh
tests/network-lab/run.sh tunnel kernel
```

The part that differs, from a real run. It also passes with the WireGuard in Linux 7.0:

```text
B uses the WireGuard in Linux 5.15.167.4-microsoft-standard-WSL2
...
-- 5 MB over TCP, from the kernel side to ours
arrived intact
...
PASS
```

**The tests.** On Linux or Windows. A run takes about 6 seconds once compiled, because one test waits for a real 5-second retry:

```sh
cargo test -p meshnet-tunnel
```

It should end with `test result: ok. 18 passed; 0 failed; 1 ignored` (followed by an empty documentation test section). The ignored test waits 95 real seconds for the tunnel to give up; add `-- --ignored` to run it.

## What works, what doesn't, what is unproven

**Works.** "Tests" means the in-memory tests, passing on Windows 11 and on Ubuntu 24.04. "Demo" means Linux only.

| Claim | Shown by |
|---|---|
| Handshake, then IPv4 and IPv6 packets both ways | tests; demo (IPv4 only) |
| Real programs work over a virtual card and real UDP | demo |
| Contents are unreadable on the wire | demo, tests |
| Unknown or wrong keys cannot connect | tests |
| Repeated messages are dropped, even after 2,000 newer ones | tests |
| Changing any one byte of a message gets it dropped | tests, trying every byte |
| A peer using an address it does not own is dropped | tests |
| 20% loss and scrambled order do no harm to the rest | tests |
| 20,000 random or damaged inputs cause no crash | tests |
| A lost handshake is retried, even while a flood of fake ones arrives | tests |
| `Tunnel::connect` reaches a peer that was given up on | the slow test |
| Works with the WireGuard built into Linux: we start, then ping and TCP | demo with `kernel`, on Linux 5.15 and 7.0 |
| Session keys are replaced about every two minutes, and no packet is lost by it | measured once, see below |
| Private keys do not show up in debug output or parse errors | tests |

**How the change of keys was measured.** Two [engines](04-engine.md) in memory talked for 430 seconds of real time, long enough for three changes, in six ways at once: both sides sending, one side sending with either side having called first, one packet every 47 seconds, silence, and both sides sending while 10% of all datagrams were thrown away. Every packet arrived, except for about 10% in the last case. The longest pause while both were sending was 0.07 seconds. In the silent pair the session ran out after three minutes, and the engine had a new one about 10 seconds later. That program is not part of the tests, because it takes seven minutes.

**Doesn't work yet.** The limit of 256 packets comes from reading boringtun's source, not from a test.

- This library is not a program; the [agent](05-agent.md) is. The demo here handles one peer at a fixed address, and its key file is protected only by the script's settings.
- After 90 seconds without an answer, boringtun gives up on a peer (`PeerStats::gave_up`), and a keepalive does not wake it. It tries again only when there is a packet to send or the program calls `Tunnel::connect`, which the [engine](04-engine.md) does regularly.
- While waiting for a handshake, at most 256 packets per peer are kept. Beyond that boringtun drops them silently, so our counters miss them.
- If a computer restarts with its clock set back, peers that remember it reject its handshakes as repeats. This library reports that (`OldHandshake`) and can call the computer back; the [engine](04-engine.md#a-clock-that-was-set-back) does so.

**Unproven.**

- **Virtual cards on Windows and macOS.** Nothing here has touched one. On Windows only the library was tested; on macOS nothing was run, not even a build.
- **Speed.** Not measured. Each packet is copied into new memory, and one lock covers the whole tunnel in the demo.
- **Real networks.** The demo's cable is virtual and perfect.
- **Working with other WireGuard programs.** Only the one in Linux was tried, only with us starting the connection. The official apps for Windows, macOS and phones were not.

## Where is the code?

In reading order:

1. [`crates/tunnel/src/lib.rs`](../../crates/tunnel/src/lib.rs): the whole public interface on one page.
2. [`crates/tunnel/src/tunnel.rs`](../../crates/tunnel/src/tunnel.rs): the heart. Read `encrypt`, then `decrypt`, whose four steps are numbered.
3. [`crates/tunnel/examples/tunnel_demo.rs`](../../crates/tunnel/examples/tunnel_demo.rs): what a program must do around the library, in three loops.
4. [`crates/tunnel/tests/tunnel.rs`](../../crates/tunnel/tests/tunnel.rs): every attack in the first table, tried.
5. [`crates/tunnel/lab/demo.sh`](../../crates/tunnel/lab/demo.sh): how to build two computers and a cable from nothing. [`kernel_wireguard.py`](../../crates/tunnel/lab/kernel_wireguard.py) sets up the WireGuard inside Linux.

## Words to know

- **Packet:** a small block of data with a from-address and a to-address. All internet traffic is made of them.
- **UDP:** the simplest way to send a packet between programs. It may be lost or arrive out of order, and nobody tells you.
- **TUN device:** a virtual network card. Instead of a cable, a program is on the other end, reading and writing packets.
- **Peer:** another computer in our private network.
- **Public and private key:** a matched pair. The private key stays secret and proves who you are; the public key is shared and lets others check that proof.
- **Handshake:** the first messages, in which two peers prove who they are and agree on session keys.
- **Session key:** a temporary key for the actual traffic. Stealing a private key later does not unlock recordings of old sessions.
- **Replay:** sending a recorded genuine message again, hoping it takes effect twice.
- **Prefix:** a block of addresses. `10.77.0.0/24` means all 256 that start with `10.77.0`. If several match, the longest (most specific) wins.
- **MTU:** the largest packet a network card accepts.
- **Keepalive:** an empty message sent so that routers in between do not forget the connection.
- **Network namespace:** a Linux feature that gives a program its own separate set of network cards, so one machine can act as several.
