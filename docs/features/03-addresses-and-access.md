# 03: Addresses, route conflicts and access rules

> **This is decision logic only.** The code answers "may this packet pass?" and "do these networks clash?". The [engine](04-engine.md) asks the first question for every packet, and the [agent](05-agent.md) runs that engine. The agent also asks the second one every few seconds: for networks behind a [gateway](07-subnet-gateway.md), and for [the virtual network itself](09-status-and-diagnose.md#two-networks-with-the-same-addresses).

## First, what does `192.168.10.0/24` mean?

Every machine on a network has an **IP address**, four numbers from 0 to 255, such as `192.168.10.50`. Neighbouring machines share the beginning of the address, like houses in one street.

`/24` says how much is shared. An address is 32 bits, 8 per number, and `/24` fixes the first 24 bits: the first three numbers. So `192.168.10.0/24` is **the whole street**, `192.168.10.0` to `192.168.10.255`. A bigger number after the slash means a smaller block:

| Written | Covers | Addresses |
|---|---|---|
| `10.10.0.0/16` | `10.10.0.0` to `10.10.255.255` | 65,536 |
| `192.168.10.0/24` | `192.168.10.0` to `192.168.10.255` | 256 |
| `192.168.10.128/25` | `192.168.10.128` to `192.168.10.255` | 128 |
| `192.168.10.50/32` | just `192.168.10.50` | 1 |
| `0.0.0.0/0` | everything, the "default route" | all |

Such a block is called a **prefix**. Two prefixes are equal, nested, or separate. They never overlap halfway.

An address finds the machine. A **port** finds the program on it: 443 is usually a secure web server, 22 is remote login.

## 1. What problem does this solve?

Say a laptop must reach one machine at a factory. Three things can go wrong:

- **Two devices get the same address.** Packets reach the wrong one. So each device gets its own *virtual* address, from a block used only inside MeshNet.
- **Two networks use the same block.** Millions of home routers use `192.168.1.0/24`. If the factory does too, the laptop cannot tell the factory's `192.168.1.50` from a printer at home. This has to be noticed *before* the route is switched on.
- **Being connected becomes being allowed.** A path to the factory should not open every machine in it. Nothing is allowed until a rule says so.

## 2. How does it work?

```
 B  laptop, 10.10.0.3 ─┐
    may use E, port 443 │  encrypted      A  gateway          E  factory machine
                        ├──────────────►  10.10.0.2     ───►  192.168.10.50
 C  laptop, 10.10.0.4 ─┘  tunnel          192.168.10.10       no MeshNet installed
    no permission                         "may this pass?"
```

**Before any traffic**, B asks for an address and gets `10.10.0.3`. Asking again returns the same one. A offers its LAN `192.168.10.0/24`, and we compare that with every block already in use. Finding A's own LAN there is fine: it is how A reaches E.

**B opens a web page on E.** The packet comes out of the tunnel at A:

1. The tunnel's cryptography proves that B sent it. We never take the packet's word for this.
2. Is the source address the one B owns? If not, someone is pretending. Deny.
3. Does a rule let **B** reach **192.168.10.50 behind A** with **TCP on port 443**? Rule 1 does. Allow.
4. Remember this conversation (a **flow**): who, where, which ports.

**E answers.** No rule lets E talk to B, and none is needed: the answer is an exact mirror of a remembered flow. A flow is forgotten after a period of silence.

One packet is never an answer, even if it is such a mirror: the one that opens a TCP connection (it carries the mark SYN, without ACK). It always needs a rule. Otherwise E could keep the flow alive with empty answers, and days later connect to whatever program on B uses that port by then.

**The rule is revoked.** Flows that depended on it close at once, even in the middle of a download. If another rule also permits a flow, it continues under that one.

### When do two blocks conflict?

| Situation | Result |
|---|---|
| Gateways A and D both publish `192.168.10.0/24` | Conflict: which one gets the packet? |
| B's Wi-Fi is also `192.168.10.0/24` | Conflict, for B only. Others are unaffected |
| The virtual pool lies inside a physical network | Conflict: virtual addresses would hide real machines |
| A publishes a `/24`, D publishes a `/25` inside it | Conflict. Normal routing silently prefers the smaller block, so D would take over half of A's traffic |
| A publishes the LAN it is plugged into | Fine. More than that LAN is refused |

There is no "ignore" button. Someone must change a network.

## 3. What did we choose, and what did we reject?

The comparison is in [decision 0003](../../records/decisions/0003-addresses-and-policy.md). In short: the small `ipnet` library for prefix arithmetic, ordinary Rust collections for the rest, and a plain scan through the sender's rules rather than a clever index.

Choices made while building:

- **Only "allow" rules.** With "deny" rules too, order matters, and a wrong order is a security hole.
- **Rules name devices, not addresses.** If B leaves and a new device gets `10.10.0.3`, B's access does not come along.
- **Released addresses rest.** Other machines may still believe `10.10.0.3` is B. The caller says until when. Never-used addresses are handed out first.
- **Impossible rules cannot be written.** Ping has no ports, so the type for ping has nowhere to put one. `ping/443` fails when it is read, not when it is used.
- **No route broader than `/8`.** Refusing only `0.0.0.0/0` is not enough: publishing `0.0.0.0/1` and `128.0.0.0/1` captures the whole internet too.
- **One call takes away everything that goes at the same time.** Each such call looks at every open flow, and no packet is decided meanwhile.
- **When unsure, deny.** A large packet can be split into fragments, and only the first carries the ports. A rule about port 443 cannot judge the others, so they are refused.

## 4. Try it yourself

You need Rust. Run these from the repository root.

### The factory story

```sh
cargo run -q -p meshnet-policy --example site_access
```

```text
1. Every device gets a virtual address
   A = device 1 = 10.10.0.2
   B = device 2 = 10.10.0.3
   C = device 3 = 10.10.0.4

2. Gateway A asks to publish its LAN, 192.168.10.0/24
   OK  192.168.10.0/24 (published by device 1 in network 1)

3. Who may talk to E (192.168.10.50)? Packets as gateway A sees them:
   -- no rules yet
   TCP 10.10.0.3:50000 -> 192.168.10.50:443       DENY   no rule lets the sender reach this address
   -- rule 1 added: B may use tcp/443 on E
   TCP 10.10.0.3:50000 -> 192.168.10.50:443       ALLOW  rule 1
   TCP 192.168.10.50:443 -> 10.10.0.3:50000       ALLOW  reply to a flow opened under rule 1
   -- B tries another port, then another machine
   TCP 10.10.0.3:50001 -> 192.168.10.50:22        DENY   a rule covers this address, but not this protocol or port
   TCP 10.10.0.3:50002 -> 192.168.10.51:443       DENY   no rule lets the sender reach this address
   -- C tries, then C pretends to be B
   TCP 10.10.0.4:50000 -> 192.168.10.50:443       DENY   no rule lets the sender reach this address
   TCP 10.10.0.3:50000 -> 192.168.10.50:443       DENY   sender owns 10.10.0.4, not 10.10.0.3, and this answers no open flow
   -- E tries to start a conversation with B
   TCP 192.168.10.50:40000 -> 10.10.0.3:22        DENY   sender owns 10.10.0.2, not 192.168.10.50, and this answers no open flow
   -- rule 1 revoked: the open conversation stops too
   TCP 192.168.10.50:443 -> 10.10.0.3:50000       DENY   sender owns 10.10.0.2, not 192.168.10.50, and this answers no open flow
   TCP 10.10.0.3:50000 -> 192.168.10.50:443       DENY   no rule lets the sender reach this address

4. Address conflicts
   Gateway D publishes the same LAN
   CONFLICT  192.168.10.0/24 same block as 192.168.10.0/24 (local network of device 1): the device could not tell the remote LAN from its own
   CONFLICT  192.168.10.0/24 same block as 192.168.10.0/24 (published by device 1 in network 1): two routes would compete for the same addresses
   Gateway D publishes half of it
   CONFLICT  192.168.10.128/25 lies inside 192.168.10.0/24 (local network of device 1): the device could not tell the remote LAN from its own
   CONFLICT  192.168.10.128/25 lies inside 192.168.10.0/24 (published by device 1 in network 1): two routes would compete for the same addresses
   B joins a cafe Wi-Fi
   CONFLICT  192.168.10.0/24 same block as 192.168.10.0/24 (published by device 1 in network 1): the device could not tell the remote LAN from its own
   Publishing 0.0.0.0/0
   REFUSED  0.0.0.0/0 is broader than /8, the largest private network
   Publishing 0.0.0.0/1
   REFUSED  0.0.0.0/1 is broader than /8, the largest private network
   Publishing 192.168.10.7/24
   REFUSED  192.168.10.7/24 is an address inside a block, did you mean 192.168.10.0/24?
```

Look at the two lines where C sends a packet. In the second, C copied B's address, so the packet is identical to the one B was allowed to send. Only the tunnel's proof of identity gives C away.

### The tests

```sh
cargo test -p meshnet-ipam -p meshnet-policy
```

On Linux or Windows, it should report 34 passed tests: 8 + 7 for `ipam`, 13 + 6 for `policy`.

### Is it fast enough?

```sh
cargo run -q --release -p meshnet-policy --example timing
```

```text
300 peers, each with a rule for every other peer

rules in total: 89700, per source: 299
read packet headers                   12.7 ns   (slowest run 55.8)
allow, last rule in the list         973.6 ns   (slowest run 2205.1)
allow a reply (no scan)              101.0 ns   (slowest run 195.0)
deny, whole list scanned             512.5 ns   (slowest run 952.5)
revoke one rule, 49999 flows open     16.85 ms
conflict check, 300 routes          6814.1 ns   (slowest run 10972.6)
```

Your numbers will differ. These are from Windows 11 on an Intel i9-12900KS while other builds were running, and Windows runs varied by about a factor of two. The same program in the Linux lab, on the same computer, took 268 ns for the slowest "allow" and 1.7 µs for the conflict check.

What it means: a full 1 Gbit/s connection carries about 89,000 large packets per second, one every 11 µs (11,000 ns). Across all our runs, the worst typical decision, with 299 rules to scan, took 0.2 to 1.1 µs. **For a few hundred peers a plain scan is fast enough.** Revoking a rule with 50,000 open flows took 10 to 45 ms, and no packet can be decided during that pause. A new config costs one such pause, however much it changes: with 299 peers and as many rules replaced, 19 ms on Linux. It used to be one pause for each rule, 1.6 seconds in all.

## 5. What works, what doesn't, what is unproven

**Works**, tested on Windows and Linux:

| Claim | How it was tested |
|---|---|
| No address is given out twice or before its rest ends | 200,000 random requests and releases against a simple model |
| Small pools are right: `/30` and `/31` hold one device, `/32` is refused | Filled each one completely |
| All five conflict cases, and order never matters | One test per case, then every pair of blocks among 32 addresses |
| Default deny, exact replies, expiry, revocation | One test each, then 100,000 random steps against a simple model |
| Only a rule lets a TCP connection be opened | Every combination of the eight TCP flags, and in the random steps |
| Reading a packet never crashes | 2 million random or damaged packets, and one captured from a real `ping` |

**Does not work yet:**

- **This part does not enforce anything itself.** The [engine](04-engine.md) does: it calls it for every packet, in both directions, with the proven identity of the sender. The agent looks for conflicts every few seconds. A network behind a [gateway](07-subnet-gateway.md) then gives way to a real one here. About the virtual network itself it only [warns](09-status-and-diagnose.md).
- **This part saves nothing itself.** The [control server](06-control-server.md) keeps addresses, resting periods and rules in its database, and rebuilds the pool from there. Open flows are forgotten when a program restarts.
- **IPv4 only.** Of the protocols, only TCP, UDP and ping can be allowed.
- **Network error messages are refused**, including "your packet is too big". Some connections could stall until that is handled.
- **E cannot start a conversation with B.** It has no identity of its own to put in a rule.
- **With UDP, an answer and a new question look the same.** Whoever was asked can keep the flow open by sending at least once in each period, and so reach whatever program uses that port of the asker later. Nothing else is open to it: not another port, and not another machine.
- **Closed TCP connections are not noticed.** Their flow stays until it times out.
- **No limit per device.** One permitted device could fill the flow table and block new flows for everyone.
- **An approved route is not checked here.** For this part, a rule can name any block behind a gateway. The [config](04-engine.md#3-the-config-file) allows only blocks that this gateway publishes. Whether it may publish them, nobody decides yet. The [control server](06-control-server.md) shall do that one day, but does not know such blocks so far.
- **Rules have no end date.** They last until revoked.

**Unproven:** behaviour under real traffic or many threads, and speed beyond 300 peers. A conflict is only found if we are told about the network. The agent reads the computer's networks from its routing table.

## 6. Where is the code?

In reading order:

1. [`site_access.rs`](../../crates/policy/examples/site_access.rs): the story above, using everything.
2. [`conflict.rs`](../../crates/ipam/src/conflict.rs): `clash` is the whole table from section 2 in one `match`.
3. [`pool.rs`](../../crates/ipam/src/pool.rs): handing out addresses.
4. [`rule.rs`](../../crates/policy/src/rule.rs): what a rule can say, and how the types rule out nonsense.
5. [`firewall.rs`](../../crates/policy/src/firewall.rs): start at `check`, then `permits`.
6. [`packet.rs`](../../crates/policy/src/packet.rs): finding addresses and ports in raw bytes.

## 7. Words to know

| Word | Meaning |
|---|---|
| **Prefix**, subnet | A block of neighbouring addresses, such as `192.168.10.0/24` |
| **LAN** | The local network in one building |
| **Virtual address** | An address that exists only inside MeshNet |
| **Pool** | The block that virtual addresses come from |
| **Gateway** | A MeshNet device that passes traffic on to machines without MeshNet |
| **Route** | "To reach this block, send it that way" |
| **Publish** | A gateway offering its LAN to other members. It gives a path, not permission |
| **Port** | A number that picks a program on a machine |
| **TCP, UDP** | The two common ways to carry data. TCP checks that it arrived, UDP does not |
| **Flow** | One conversation: both addresses, both ports, one protocol |
| **Fragment** | A piece of a packet that was too large to send whole |
| **Default deny** | Everything is forbidden unless a rule allows it |
