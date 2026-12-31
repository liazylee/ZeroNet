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
3. Each tells the other, through the relay, where it can be reached: "try `203.0.113.2:4000`, or `10.1.0.2:4000`". The next section explains this.
4. Every half second each sends a small **probe** (a ping) to the other's public address, and answers the pings it gets.
5. **2.16 s.** Device b has had five answers in a row. It moves its data to the direct path. Device a follows at 3.16 s. Each side decides for itself, and both accept packets from either path meanwhile, so nothing is lost.
6. The probes continue. They measure the round trip, prove the path is alive, and stop the routers from discarding their notes, which they often do after about 30 silent seconds.

### How do they learn each other's address?

You cannot aim at an address you do not know, and a device behind a router does not even know its own public one. So each device collects its addresses and sends the list to its peers over the relay, which already works.

| Address on the list | Found by | Useful when |
|---|---|---|
| Public, `203.0.113.2:4000` | asking the STUN server | the devices are in different places |
| Local, `10.1.0.2:4000` | asking the operating system which network card leads to the STUN server or relay | both are on the same home or office network |

The local one matters because many routers refuse to send a packet out and straight back in. Two devices in one house could then never meet at their public address.

**When is it sent?** As soon as the list is known or changes, whenever the relay connects, and every 10 seconds in case one got lost. If the peer's list changes, we also repeat ours, because it may have just started and missed it.

**When is the public address forgotten?** We ask the STUN server every 20 seconds, and more often while it does not answer. After a minute without an answer the address leaves the list, and [`meshnet diagnose`](09-status-and-diagnose.md) no longer names it: it may belong to a network that we have left. A direct path in use stays, because the probes prove it.

**Why is a list safe to accept?** It has the same kind of tag as a probe, so only the peer can make it, and only for us. It has a growing number, so an old list is refused. But even a genuine list is only a *suggestion*. We ping the addresses, and the path moves only if one answers. A lie on the list costs a few pings, never your traffic.

A bad peer could still list other people's addresses, to make *us* bother them. Therefore:

- A list holds at most 8 addresses, and only counts if it came over the relay.
- A peer may bring up 16 new addresses at once, and after that one every 5 seconds. The rest wait for a later repetition.
- Addresses that cannot be one device on a network are skipped: port 0, `0.x.x.x`, multicast and broadcast (one packet to many devices), and link-local (`169.254.x.x`, only valid on one cable). So is loopback (`127.x.x.x`, "this same computer"), or a peer could aim us at our own programs. The same rules apply to what we send.
- The program can **exclude** address ranges. It must exclude the VPN's own: if a device tried to reach its peer at a VPN address, the tunnel would run inside itself. The same goes for networks behind a [gateway](07-subnet-gateway.md). Those come and go, so the list can change while running. A path that leads to a newly excluded address moves to the relay at once.

### When does it change its mind?

```text
            5 good probes in a row
 +-------+ ------------------------> +--------+
 | relay |                           | direct |
 +-------+ <------------------------ +--------+
   start    2 seconds without an answer
```

Moving up is slow and moving down is fast, because a wrong "direct" loses data while a needless "relay" only costs some speed. If direct dies soon after we chose it, the next attempt needs 10 good probes, then 20, then 40. Without this, a half-broken path would make us jump back and forth (*flapping*). A direct path that lasts a minute clears the penalty.

All this is for choosing between two ways that work. **While the relay does not work, one answer is enough**, and the penalty does not count: what we send there is lost anyway, so there is nothing to lose by moving. It does not work if we are not connected to it, or if the peer is not. We notice the second by silence: a connected peer sends a probe over the relay every 5 seconds, so after 11 seconds without any, it is not there. (After connecting we wait as long, because nobody could be heard before.)

### Why can't a stranger redirect my traffic?

Anyone can send a UDP packet and lie about where it came from. So a probe only counts if:

| Check | Stops |
|---|---|
| It carries an HMAC-SHA256 tag made with a key only these two devices have | forged or altered probes |
| It names the expected sender | our own probe bounced back at us |
| An answer repeats the random number of a ping we sent to *that* address, less than a second ago, and is counted once | recorded or late answers |
| A ping has a sequence number not seen before | recorded pings |

And a ping alone never moves the path; only answers to our own pings do. It only gives us an address to try. If nothing more comes from there, neither a ping nor an answer, we drop it after three minutes. Only the one that answered last stays, because without the relay nobody could tell us that address again. A faked sender never answers. Addresses from the config stay, and those on the peer's list stay as long as they are on it. This cannot stop someone who controls a router *between* the devices: they can always drop packets, or pass probes and drop data. They still cannot read the data, which is the [tunnel's](01-encrypted-tunnel.md) job.

### Removing a peer

`remove_peer` stops the probes and forgets which addresses belonged to that peer. Once it returns, nothing from the peer reaches the program, **not even packets that had arrived and were waiting to be read**. Packets we had already handed over for sending may still leave.

### Three kinds of packet, one socket

The router's note belongs to one port. If STUN used a different port from the data, it would describe the wrong note. So STUN, probes and data share a single socket and must be told apart on arrival. The first byte does not help: a STUN answer and a WireGuard handshake both start with `01`. We look at bytes 4 to 7 for STUN's fixed marker (and check that it came from our STUN server); our probes start with `MNP1`.

### The relay

A WebSocket connection inside [TLS](08-relay-tls.md), like any web page, which strict networks tend to let through. TLS keeps others from listening, and proves to the device that this is its own relay. To log in, the relay sends a random number and the device signs it, together with the relay's name, with its **Ed25519** key. The public half of that key *is* the device's identity. After that, a device only says who a packet is *for*; the relay itself writes who it is *from*. It forwards only between pairs on its list. Each device has a queue of 128 packets, and when that is full new ones are thrown away, so one slow device cannot hold up the rest.

The relay may be given by name, and a name may have several addresses. A device tries them all, each a quarter of a second after the one before, or at once if that one fails, and takes the first that answers. So a relay whose IPv6 address leads nowhere is still found at its IPv4 address. If something answers but the login fails, for example because another program listens there, that address is tried only after all others from then on. Finding out the addresses may take 20 seconds, because a system waits 5 for each name server that is gone.

A device has one connection. If it logs in again, for example because it lost its network, the older connection ends at once. The relay takes 1,000 connections at a time and hangs up on the next one, so that it does not wait in vain. For that, **the system's limit of open files must be higher than the limit of connections**. On Linux it is usually 1,024, which is enough. (`ulimit -n` shows it.) With a lower one, newcomers get no answer until others leave.

**The list of pairs** may change while the relay runs. `--allow <path_id>:<path_id>` on the command line names one pair, and that one stays until the relay ends. `--allow-from <file>` names a text file with more of them. The relay allows both. The file has one pair per line, written as for `--allow`. Empty lines and lines that start with `#` do not count, and an empty file means no pairs:

```text
# laptop and server
<path_id>:<path_id>
```

The relay looks at the file once a second. If it has changed, the whole new list counts from then on, and the relay prints how many pairs are in it:

- A pair that was on the list before does not notice. Its connections and its totals go on.
- A new pair works at once, also between devices that are connected already.
- A pair that is gone stops at once. A device that is in no pair any more is disconnected, and cannot log in again.
- **If the file is missing or cannot be read, or if one line in it is not a pair, nothing changes.** The last good list stays, because a typing error must not cut everybody off. The relay prints the reason, once. If that happens at the start, it runs with the pairs from `--allow` alone, until there is a file that it can use.

Whoever changes the file should write the new list to another file in the same folder, and then rename that. Otherwise the relay may read half a list and take it for the whole one.

Every two seconds the relay prints what has changed: how many devices are connected, and a line for each direction in which something was sent. The numbers are totals since the pair came on the list, so the last line about a direction says everything about it:

```text
2 connected, 0 logins refused, 0 frames refused
  7b7932b8 -> 55afa5bb: 158 frames, 1918 bytes, 0 dropped
```

If nothing changed, it prints nothing. If nobody reads, the next report waits, and then covers the whole time.

## What did we choose, and what did we reject?

Our own small STUN client, path logic and relay, instead of a complete ICE library, TURN or iroh. See [decision 0002](../../records/decisions/0002-path-finding-and-relay.md). Choices made while building:

- **Numbers against recordings, taken from the clock.** Each ping has a higher number than the last, so a recorded one is recognised. After a restart the numbers begin at the time of day, which is higher than all before, unless the clock was set back. Then peers took *everything* the device sent for recordings, and that did not end by itself. So each answer now also says which number its sender has reached. An answer to our own random question cannot be a recording. If it says that the peer is far behind what we remember, the peer has restarted, and we count from there. For that, two devices that refuse each other must still talk: a ping that looks recorded is answered too, once a second at most and only to an address we know.
- **HMAC for probes, not encryption.** Simple, with no "never reuse this number" rule to get wrong. The price: someone watching the wire can read the device ids in probes.
- **Path logic without network or clock.** It is given packets and the time, and returns packets to send. Ten minutes of bad network is tested in milliseconds.
- **Addresses go over the relay, not through a server that stores them.** The relay is there anyway, and it cannot change a list without breaking the tag.
- **Finding local addresses by asking for the way to one server.** It needs no extra library. The price: only the network card used for the internet is found.
- **2 seconds before falling back.** Shorter recovers faster but mistakes brief loss for a dead path. We have not measured the alternatives.

## Try it yourself

On Linux with Docker, in the repository folder. The first build takes longer; after that, about 30 seconds.

```sh
tests/network-lab/run.sh connectivity
```

It builds four separate little internets and removes them afterwards. Output from a real run; ids, times and ports will differ a little:

```text
building...
running four situations at once, about 30 seconds...

=== (a) two friendly routers
[  0.13s] a: telling my peer to try 10.1.0.2:4000
[  0.13s] b: telling my peer to try 10.2.0.2:4000
[  0.14s] b: telling my peer to try 198.51.100.2:4000 or 10.2.0.2:4000
[  0.14s] b: STUN says I look like 198.51.100.2:4000
[  0.14s] a: STUN says I look like 203.0.113.2:4000
[  0.14s] a: telling my peer to try 203.0.113.2:4000 or 10.1.0.2:4000
[  0.16s] b: path is relay (starting point), round trip 6.3 ms
[  0.16s] a: path is relay (starting point), round trip 1.0 ms
[  2.16s] b: path is direct 203.0.113.2:4000 (5 direct probes in a row answered), round trip 0.4 ms
[  3.16s] a: path is direct 198.51.100.2:4000 (5 direct probes in a row answered), round trip 1.3 ms
[  8.13s] a: finished on direct 198.51.100.2:4000. received 101 by relay + 298 direct, 0 lost, longest gap 22 ms
[  8.13s] b: finished on direct 203.0.113.2:4000. received 150 by relay + 248 direct, 0 lost, longest gap 22 ms
relay carried:  7b7932b8 -> 55afa5bb: 158 frames, 1918 bytes, 0 dropped
relay carried:  55afa5bb -> 7b7932b8: 109 frames, 1526 bytes, 0 dropped
RESULT: both devices finished on direct, as expected

=== (b) router a is symmetric
[  0.13s] a: telling my peer to try 10.1.0.2:4000
[  0.13s] a: STUN says I look like 203.0.113.2:1282
[  0.13s] a: telling my peer to try 203.0.113.2:1282 or 10.1.0.2:4000
[  0.13s] b: telling my peer to try 10.2.0.2:4000
[  0.14s] b: telling my peer to try 198.51.100.2:4000 or 10.2.0.2:4000
[  0.14s] b: STUN says I look like 198.51.100.2:4000
[  0.16s] a: path is relay (starting point), round trip 0.7 ms
[  0.16s] b: path is relay (starting point), round trip 6.3 ms
[ 12.13s] a: finished on relay. received 599 by relay + 0 direct, 0 lost, longest gap 23 ms
[ 12.13s] b: finished on relay. received 598 by relay + 0 direct, 0 lost, longest gap 24 ms
relay carried:  a448159f -> 99684730: 609 frames, 5772 bytes, 0 dropped
relay carried:  99684730 -> a448159f: 610 frames, 5780 bytes, 0 dropped
RESULT: both devices finished on relay, as expected

=== (c) friendly routers, direct path cut for 8 s
[  0.13s] a: telling my peer to try 10.1.0.2:4000
[  0.14s] a: STUN says I look like 203.0.113.2:4000
[  0.14s] a: telling my peer to try 203.0.113.2:4000 or 10.1.0.2:4000
[  0.14s] b: telling my peer to try 10.2.0.2:4000
[  0.14s] b: STUN says I look like 198.51.100.2:4000
[  0.14s] b: telling my peer to try 198.51.100.2:4000 or 10.2.0.2:4000
[  0.16s] a: path is relay (starting point), round trip 6.2 ms
[  0.16s] b: path is relay (starting point), round trip 0.6 ms
[  2.16s] a: path is direct 198.51.100.2:4000 (5 direct probes in a row answered), round trip 0.6 ms
[  3.17s] b: path is direct 203.0.113.2:4000 (5 direct probes in a row answered), round trip 1.7 ms
[  7.12s] --- the internet starts dropping direct UDP between the routers
[  8.67s] a: path is relay (direct path silent for 2001 ms), round trip 5.2 ms
[  8.68s] b: path is relay (direct path silent for 2001 ms), round trip 1.1 ms
[  8.68s] b: received nothing for 1560 ms
[  8.68s] a: received nothing for 1562 ms
[ 15.14s] --- direct UDP works again
[ 20.19s] a: path is direct 198.51.100.2:4000 (10 direct probes in a row answered), round trip 0.7 ms
[ 20.19s] b: path is direct 203.0.113.2:4000 (10 direct probes in a row answered), round trip 0.9 ms
[ 26.14s] a: finished on direct 198.51.100.2:4000. received 727 by relay + 495 direct, 77 lost, longest gap 1562 ms
[ 26.15s] b: finished on direct 203.0.113.2:4000. received 677 by relay + 545 direct, 77 lost, longest gap 1560 ms
relay carried:  3021b38d -> c10cd417: 695 frames, 7030 bytes, 0 dropped
relay carried:  c10cd417 -> 3021b38d: 745 frames, 7430 bytes, 0 dropped
RESULT: both devices finished on direct, as expected

=== (d) both devices behind the same router
[  0.13s] b: telling my peer to try 10.1.0.3:4000
[  0.14s] b: STUN says I look like 203.0.113.2:4000
[  0.14s] b: telling my peer to try 203.0.113.2:4000 or 10.1.0.3:4000
[  0.14s] a: telling my peer to try 10.1.0.2:4000
[  0.14s] a: STUN says I look like 203.0.113.2:63099
[  0.14s] a: telling my peer to try 203.0.113.2:63099 or 10.1.0.2:4000
[  0.15s] a: path is relay (starting point), round trip 0.8 ms
[  0.66s] b: path is relay (starting point), round trip 3.6 ms
[  2.16s] a: path is direct 10.1.0.3:4000 (5 direct probes in a row answered), round trip 0.4 ms
[  2.16s] b: path is direct 10.1.0.2:4000 (5 direct probes in a row answered), round trip 0.4 ms
[  8.13s] b: finished on direct 10.1.0.2:4000. received 100 by relay + 299 direct, 0 lost, longest gap 23 ms
[  8.14s] a: finished on direct 10.1.0.3:4000. received 101 by relay + 298 direct, 0 lost, longest gap 23 ms
relay carried:  41211bb4 -> 6f984a35: 108 frames, 1518 bytes, 0 dropped
relay carried:  6f984a35 -> 41211bb4: 108 frames, 1434 bytes, 2 dropped
RESULT: both devices finished on direct, as expected
```

What to look for:

- **(a)** The "longest gap" is about 20 ms, the normal spacing of the test packets. Moving from relay to direct lost nothing.
- **(b)** Router a now picks a new random outside port for *every destination* (a **symmetric** NAT). The port STUN reported is only valid for talking to the STUN server, so b aims at the wrong port, and router b does not recognise the port that a's probes really come from. No hole, so they stay on the relay.
- **(c)** After the cut, data stops for about 1.5 seconds. That is the 2-second limit, minus the time since the last good probe. Coming back takes about 5 seconds, for the 10 good probes, and loses nothing.
- **(d)** Both devices share one public address, and this router does not send packets back in. They meet at the local addresses `10.1.0.2` and `10.1.0.3`. Here the programs were told to listen on "any address" (`0.0.0.0`) and found their local one themselves.
- **"dropped" by the relay** is normal in the first moments: one device was logged in slightly before the other, so its first messages had nobody to go to.

The tests, on Linux or Windows:

```sh
cargo test -p meshnet-connectivity -p meshnet-relay
```

Expect 87 passes on Linux: 23 for formats, signatures and the real socket, 33 for path logic, 15 for the relay and the whole thing together, 16 for its [TLS](08-relay-tls.md) and its program. Seven of them are only for Linux, so 80 are left on Windows. One of those is known to fail there: `it_serves_everybody_while_nobody_reads_its_output`.

### Two traps we fell into

**A server with two network cards.** At first device b never got a STUN answer, though the relay worked. The server has two network cards. Listening on "any address", it received b's question on one address and answered from the *other*. Router b saw a packet from a stranger and dropped it. TCP, which the relay uses, always answers from the right address; UDP does not. The STUN server must listen on one specific address.

**A switch that asks the firewall.** In (d), nothing got through between two devices on the *same* network. Linux can be set to pass even switched traffic through its router firewall, and in our lab it was, so our simulated router blocked its own neighbours. The demo turns that off for its simulated router.

## What works, what doesn't, what is unproven

| Claim | How we know |
|---|---|
| Direct path between two port-preserving NATs; relay with one symmetric NAT; direct between two devices on one local network | Linux lab, simulated routers |
| Falls back when direct dies: 1.5 to 1.8 s of silence, 75 to 87 of the 50-per-second packets lost | Linux lab, six complete runs |
| Forged, altered, replayed, late and misdirected probes never move the path | Tests, Windows and Linux |
| Forged, replayed, oversized, malformed and misdirected address lists change nothing; a genuine list alone never moves the path | Tests, Windows and Linux |
| A lost list is made good by the next one; a changed address reaches the peer and the path follows | Simulated network and clock, Windows and Linux |
| A device that restarts with an earlier clock finds its path again, directly and by way of the relay | Same; before the repair this failed. In the Linux lab, whose clock jumps by itself: 10 of 771 test runs failed before, none of 771 after |
| Wrong clocks on both sides, moves, packet loss and an attacker who plays everything he recorded: the direct path is back within 23 s after the trouble ends, and never led to a wrong address | 1,600 random runs with a simulated network and clock |
| A peer listing 960 different addresses in 10 minutes made us probe 135 of them, 1,350 small packets in all | Same |
| Without the relay, on one side or on both, a direct path that works again is used within a second after a short interruption, and within 5.5 s after a long one, when we probe less often. Before, it was left unused for up to 20 s | Simulated network and clock, Linux |
| One ping from a faked address makes us send 54 packets there, the last after 175 s; before, they never ended. Such pings do not push out an address from the config, nor the one that answered last | Same |
| Two devices that have both moved and have no relay find each other within 11 s after a break of an hour | Same |
| A removed peer is neither heard nor probed, including packets already waiting | Test over local connections, Windows and Linux |
| No flapping: a path going 4 s up, 4 s down for 10 minutes caused 2 switches; 5% random loss for 10 minutes caused none after the first | Simulated network and clock, Windows and Linux |
| A public address that the STUN server no longer confirms is forgotten after 60 to 90 seconds, and comes back with the next answer | Real sockets and a simulated clock, Linux |
| A STUN server or a device that listens on `[::]` serves IPv4 too and calls those addresses by their plain names | Real sockets and a simulated clock, Linux |
| Full packets pass a link of 1,300 bytes, also when a firewall drops the message "packet too big" | Linux lab, IPv4; before, all of them were lost there while small ones arrived |
| STUN reads the official samples (RFC 5769) and survives damaged input | Tests, Windows and Linux |
| Relay refuses unknown devices, false identities, forbidden pairs and oversized frames; a stalled device does not delay others | Tests over local connections, Windows and Linux |
| A changed list of pairs counts for connections that are open: a new pair works, one that is gone stops, one that stays keeps its connections and its totals, and a device without a pair is disconnected, also if it logs in at that very moment | Tests over local connections, and one without a network for that moment, Windows and Linux |
| A missing file with pairs, or one with a wrong line, changes nothing, and the relay says so once | Test that starts the program, Windows and Linux |
| A device that sends and never reads costs the relay little memory (125 MB of pings, less than 40 MB), and holds one connection, not several | Tests over local connections, Linux; before the repair it cost as much memory as it sent |
| A relay whose first address leads nowhere is reached in 0.3 s, and one whose name comes from the second name server in 5 s; before, never. If another program answers at the first address, the relay is reached with the next attempt. A program that waits for a name server can still end at once | Linux lab; the first also by tests, Linux |
| A full relay hangs up on newcomers at once, with Linux's usual limit of open files | Test that starts the program, Linux |
| STUN, probes and data share one socket on Windows too | Test within one PC, no router in between |

**Not proven:**

- **Real routers.** Real NATs vary more than our two simulated kinds. We cannot say how often direct will work. The [three devices](10-managed-connections.md) that found direct paths were in one home network.
- **Windows Firewall.** Never tested between two PCs.
- **Finding the local address on Windows.** The code is the same, but only the Linux lab has used it between two devices.
- **Many devices and long runs.** The [agent](05-agent.md) has moved heavy traffic between two devices for about four minutes in the lab, and nothing longer or larger was tried. No run left a path without data for long, so keeping a router's note alive past its 30-second limit is designed for but not demonstrated.

**Known limits:**

- **Probes carry the sender's id in readable form.** [TLS](08-relay-tls.md) hides who talks to whom on the way to the relay. The probes on the direct path do not.
- **The probe key must be supplied by the caller**, one secret per pair. [Decision 0004](../../records/decisions/0004-device-identity.md) says how: derive it from both devices' tunnel keys.
- **The relay can read address lists**, though not change them. Whoever runs it learns your local addresses as well as your public one.
- **Only one local address is found**, that of the network card leading to the STUN server or relay. A second card, or a card used only for the local network, is missed. With another VPN active, the answer may be that VPN's address.
- **A local address may belong to someone else.** `192.168.1.5` in your peer's home may be a printer in yours. It gets a few pings it does not understand.
- **The first address to prove itself wins.** If both the public and the local one work, we do not prefer the shorter way.
- **The limit on new addresses covers lists, not pings.** A bad peer that can fake its sending address can make us send up to 55 small packets to that address, over three minutes, for one packet of its own. We keep at most 16 such addresses, so it cannot have many at the same time.
- After a device restarts, someone in the middle can replay an old genuine list to it, until the next real one arrives. That costs a few pings.
- Strangers can use up the relay's 1,000 connection slots for up to 5 seconds at a time, because a slot is taken before login. A public relay also needs a limit per address.
- **The relay's log grows with every pair that is connected**, even when nobody uses the network, because the probes count as well: about 100 MB a day for 40 such pairs. Pairs that are not connected cost next to nothing. If you keep the log, let something such as `logrotate` limit it.
- The relay limits connections and frame size, but not bandwidth.
- If the relay connection dies silently, we may need up to 30 seconds to notice.
- Probing costs each side roughly 470 bytes per second per direct peer, about 40 MB a day. Too much for phones or large networks.
- **An IPv6 path with a link smaller than 1,360 bytes loses every full packet if a firewall drops the message "packet too big".** The small probes still get through, so the path counts as good. IPv6 routers never split a packet. For IPv4 we let them do that.
- IPv6 paths are otherwise untested. A device that listens on `[::]` can be reached by IPv4 on Linux, but it does not offer its IPv4 addresses to its peers, nor try those on their lists. Use `0.0.0.0` for IPv4.
- After a device restarted with its clock set back, someone who recorded its earlier pings can play them once more. That can push the path back to the relay for some seconds, not move it anywhere else. If the clocks of *both* devices were set back, the [tunnel](04-engine.md#a-clock-that-was-set-back) has a harder time.

## Where is the code?

In reading order:

1. `crates/connectivity/src/stun.rs`: "what is my public address?"
2. `crates/connectivity/src/probe.rs`: is it really my peer answering?
3. `crates/connectivity/src/addresses.rs`: where can my peer try me, and which addresses do we refuse?
4. `crates/connectivity/src/path.rs`: which way should packets go? **The heart of it.** Then `tests/path.rs`, which plays out the bad cases.
5. `crates/connectivity/src/endpoint.rs`: the real socket, tying it together.
6. `crates/connectivity/src/relay_protocol.rs` and `apps/relay/src/lib.rs`: the two halves of the relay.
7. `crates/connectivity/lab/demo.sh`: how to fake an internet.

## Words to know

- **NAT**: a router replacing private addresses with its public one, and remembering who asked.
- **Symmetric NAT**: one that uses a different outside port per destination. Hole punching usually fails.
- **STUN**: a small protocol for asking "what address do you see me as?"
- **Hole punching**: both sides send first, so both routers expect the other.
- **Candidate**: an address that might work and is worth probing.
- **Local (private) address**: one that only means something inside one home or office network.
- **Address list**: the message in which a device tells its peer where to try it.
- **Loopback**: `127.0.0.1`, an address by which a computer talks to itself.
- **Multicast / broadcast**: one packet meant for a group of devices, or for all of them.
- **Relay**: a public server that passes packets along.
- **UDP / TCP**: UDP sends single packets with no promises; TCP is a reliable, ordered stream.
- **HMAC**: a short tag that only someone with the shared key can make or check.
- **Replay**: recording a genuine packet and sending it again later.
- **Round trip**: the time for a packet to get there and its answer to come back.
