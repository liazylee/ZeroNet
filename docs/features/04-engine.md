# 04: The engine, where identity, rules and tunnel meet

> **This is a library, not a program.** It decides about packets, and was tested with several pretend devices inside one process. It has no virtual network card and no connection to a network. The program that adds those is the [agent](05-agent.md).

## 1. What problem does this solve?

The earlier features each know one thing:

- The [tunnel](01-encrypted-tunnel.md) knows **who** sent a packet, but not what they may do.
- The [access rules](03-addresses-and-access.md) know **what is allowed**, but believe whatever they are told about who is asking.
- The [path finder](02-finding-a-path.md) knows **how to reach** a device, but not what it carries.

Security depends on how they are joined. If the rules are told a wrong name, or one packet slips past them, the best encryption does not help. The engine is that joint: one component that every packet must pass, going out and coming in.

## 2. How does it work?

```text
            going out                                coming in

   virtual card (plain packet)               path finder (encrypted bytes)
              |                                         |
     which device has                          decrypt: which key
     this address?                             made this?
              |                                         |
     may WE use this service                   is the packet for us?
     on THEM?                                           |
              |                                may THEY use this service
     encrypt for that device                   on US?     <-- the check that matters
              |                                         |
   path finder (encrypted bytes)             virtual card (plain packet)
```

### One packet's journey out

You are on `laptop` and open a web page on `server`. The engine gets a packet: from `10.77.0.2`, to `10.77.0.3`, TCP port 443.

1. **Can we read it?** IPv6 and damaged packets are dropped and counted.
2. **Whose address is `10.77.0.3`?** The config says `server`. An address nobody has ends the journey here. An address behind a [gateway](07-subnet-gateway.md) belongs to that gateway.
3. **May `laptop` use TCP port 443 on `server`?** Rule 1 says yes. The engine also remembers this conversation, so that the answer can get back in.
4. **Encrypt it** with a key that only `server` shares, and say where to send it: to `server`'s *path id*.

### The same packet's journey in

`server` receives bytes. It knows nothing about them yet.

1. **Decrypt.** This works only if the bytes were made with `laptop`'s tunnel key. That is the proof of who sent them, and the only proof the engine accepts.
2. **Is the inside honest?** The packet must come from `laptop`'s own address, or from a network that `laptop` is the gateway to. And it must be meant for *us*, or for a network that *we* publish. Otherwise `laptop` could pretend to be someone else, or use us to reach another machine.
3. **May `laptop` use TCP port 443 on us?** `server` looks in **its own** copy of the rules.
4. **Deliver** to the virtual card, where the web server is waiting.

The answer needs no rule of its own: it mirrors a conversation that both sides remember. But `server` cannot use that to start something new: a packet that opens a TCP connection never counts as an answer. UDP has no such mark, so there [a small gap remains](03-addresses-and-access.md#5-what-works-what-doesnt-what-is-unproven).

### Why the receiver's check is the one that matters

Both sides ask "is this allowed?". It looks like the same check twice. It is not.

The sender's check runs on the sender's computer. If that computer is stolen, infected, or its owner simply edits the file, the check says whatever they want. **A lock helps only if it is on your own door.** `server` therefore assumes that nobody else checked anything.

Then why check when sending at all? It gives you a clear "no" at once, saves traffic, and remembers the conversation so that the answer is let in.

In the example below, `guest` gives itself permission. Its own engine agrees, and the packet travels. `server` throws it away.

### The name on the envelope is not the sender

Each device has two keys ([decision 0004](../../records/decisions/0004-device-identity.md)). The **tunnel key** proves who you are. The **path key** is only a postal address, used by the relay. So each datagram arrives with an address on the outside and a proof on the inside. What if they disagree?

We believe the inside:

- The packet is judged by the rights of the device whose **key** made it.
- Answers go to **that** device's own address, not to where the bytes came from. Nobody can divert a conversation by resending someone's bytes.
- It is counted, as it may be worth a look.

Dropping such a packet would add no safety, because the proof is already complete. It could lose good traffic when a router hands one device's old port to another. The outside address is used in just one case: during a flood of connection attempts, the tunnel answers "prove that you can receive mail there" before it knows who is asking.

### Changing the rules while running

A new config is read and checked **completely** first. One mistake, and the old config stays, untouched. If it is good, it replaces the old one in a single step, and no packet is decided in between.

A conversation goes on if **both** configs allow it, and otherwise stops at once, even mid-download. So you can change `tcp/443` to `tcp/443-444` and nobody notices. To get this right, new rules are added *before* old ones are removed.

There is one exception. A device that joins, or whose key or address changed, gets its rules *after* everything old is gone. It is treated as if the old one left and a new one came, and must not find the old one's conversations still open. A network that moves to another [gateway](07-subnet-gateway.md) starts anew too, as the same rule now means another device.

Changing *this* device's own id, address, keys or connection settings is refused: that needs a restart.

### Not giving up

The tunnel library stops calling a silent device after 90 seconds. A laptop that slept for an hour would stay unreachable until someone sent it a packet. So every 30 to 60 seconds the engine looks at each device without a working session and calls it again. The random part keeps a whole network from calling at the same moment. When the path finder reports that a path is back, the agent can call `path_restored` and skip the wait. Two attempts are always at least a second apart, because attempts that cross on the way can cancel each other out.

### A clock that was set back

Each handshake carries the time, and a device refuses one that is older than the last: it could be a recording. But a computer whose clock was corrected backwards, and which then restarts, sends honest handshakes that look just like that. It would be refused until its clock has caught up, which can be hours.

We cannot tell the two apart by looking. So we **call back**: the engine starts a handshake of its own with that device. If the device is really there, it answers, and the session exists. A recording cannot answer. There is at most one such call in five seconds, so playing us a recording again and again achieves next to nothing.

One case is left. If the clocks of **both** devices were set back, for example after a power cut at a place where no computer has a clock with a battery, and somebody plays each of them a handshake recorded earlier, then both refuse each other's calls. They stay apart until one of them restarts with the right clock, or has caught up. Without such an attacker, two wrong clocks do no harm.

### The secret for path probes

The path finder's test messages need a secret shared by two devices. Both can compute it from their own private tunnel key and the other's public one (Diffie-Hellman), so it is never sent. All four public keys are mixed in. If one side has a wrong key for the other, the secrets differ and nothing is accepted, instead of half working.

## 3. The config file

One file per device. This is [`laptop.toml`](../../crates/engine/examples/laptop.toml), which a test reads:

```toml
# The configuration of one device, "laptop". The keys are examples: do not use them.

[device]                              # this computer
name = "laptop"                       # rules below use this name
id = 1                                # stays the same when name, keys or address change
address = "10.77.0.2"                 # its address inside the virtual network
network = "10.77.0.0/24"              # the whole virtual network
tunnel_key_file = "tunnel.key"        # secret: proves who we are. Only the file's name goes here
path_key_file = "path.key"            # secret: our postal address on the relay
# publishes = ["192.168.20.0/24"]     # only on a gateway: the network beside it that others may reach

[connection]                          # for the agent program; the engine ignores it
listen = "0.0.0.0:41000"              # local UDP port
stun_server = "203.0.113.1:3478"      # tells us what our public address is
# The relay itself prints this line when it starts. "tls" is how we recognise it.
relay = { address = "203.0.113.1:8080", name = "relay.example", tls = ["sha256:80fdbee8fdaafb5ed877aeb72720910ce411e50d63af59e355f82a2b07492b20"] }

[[peers]]                             # one block for each other device
name = "server"
id = 2
tunnel_key = "3p7bfXt9wbTTW2HC7OQ1Nz+DQ8hbeGdNrfx+FG+IK08="    # public half
path_id = "8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394"
address = "10.77.0.3"
static_addresses = ["198.51.100.7:41000"]    # optional: where it can be reached directly

[[peers]]
name = "factory"
id = 3
tunnel_key = "ig3jfp4YI55lmQcOaaV+gBW2BPP2QrD4JHTlO5wD4Bk="
path_id = "a8737430719bda5093126e25ca1b58ad3a1b975eeb3fed76c776ca45c8231963"
address = "10.77.0.4"
publishes = ["192.168.10.0/24"]       # it is the gateway to these machines. This alone permits nothing

[[rules]]                             # anything not listed is forbidden
source = "laptop"
destination = "server"
service = "tcp/443"                   # also: "tcp/8000-8100", "udp/53", "tcp", "ping"

[[rules]]
source = "laptop"
destination = "server"
service = "ping"

[[rules]]
source = "laptop"
destination = "192.168.10.50"         # one machine behind the gateway, or a block: "192.168.10.0/28"
service = "tcp/443"
```

Rules name devices, not addresses. The exception is a machine behind a [gateway](07-subnet-gateway.md): it is no device, so a rule names its address, which must lie in exactly one published network. The same list of rules can be used on every device; rules between two others are ignored. Something misspelled is an error, not a surprise later:

```text
rule 2: no device is named "sever"
rule 3: 192.168.11.50/32 is neither a device nor inside a network that a device publishes
peer "server": 10.78.0.3 is outside the network 10.77.0.0/24
peer "backup": the tunnel key is already used by peer "server"
```

`tls` must be there. The [relay's page](08-relay-tls.md#three-things-a-config-can-say) explains its values.

`network` must be a block that computers can use for a network. `127.0.0.0/8`, for example, always means the computer itself, so it is refused.

Private keys are never in this file, only the names of files that hold them. If somebody pastes one into the wrong field, the config is refused, and the message does not repeat it. Only `tunnel_key` and `path_id` cannot tell: there a private key looks like the public one that belongs there.

## 4. What did we choose, and what did we reject?

One owner for tunnel and rules, without network code, as compared in [decision 0005](../../records/decisions/0005-agent-structure.md). Without that, a gap could open between "is it allowed?" and "encrypt it". It also lets every attack be tried in memory, in about a second.

Choices made while building:

- **A session with every device, not only the ones in use.** The first packet does not have to wait, and we know who is reachable. The price is a few small messages per device every few minutes.
- **No keepalive messages in the tunnel.** The path finder already keeps routers awake.
- **Waiting packets are thrown away when a rule is revoked.** They were allowed under the old rules and could otherwise leave later.
- **A silent conversation is forgotten after 10 minutes.** Shorter cuts off quiet programs; longer fills the memory of a busy server.

## 5. Try it yourself

Run these from the repository root.

```sh
cargo run -q -p meshnet-engine --example decisions
```

Real output:

```text
Rule everywhere:       laptop may use tcp/443 on server
Rule only on guest:    guest may use tcp on server (it wrote that itself)

1. laptop opens a web page on server
   laptop out  ALLOW
   server in   ALLOW
2. server answers
   server out  ALLOW
   laptop in   ALLOW
3. laptop tries remote login instead
   laptop out  DENY   a rule covers this address, but not this protocol or port
4. server tries to start a conversation with laptop
   server out  DENY   no rule lets the sender reach this address
5. guest opens the same web page; its own rules say yes
   guest  out  ALLOW
   server in   DENY   no rule lets the sender reach this address
6. server's config is replaced by one without the rule; laptop is not told
   laptop out  ALLOW
   server in   DENY   no rule lets the sender reach this address

server counted, for packets coming in: Direction {
    passed: 1,
    ipv6: 0,
    unparseable: 0,
    wrong_destination: 0,
    denied: Denied {
        not_a_member: 0,
        wrong_source_address: 0,
        no_rule_for_destination: 2,
        service_not_allowed: 0,
        ports_unknown: 0,
        flow_table_full: 0,
    },
}
```

Look at step 5: the same packet is allowed out and denied in. In step 6 only `server` got the new config, and that was enough.

**The tests**, on Linux or Windows:

```sh
cargo test -p meshnet-engine
```

Expect 47 passes: 1 for the probe secret, 10 for the config, 21 for the engine, 15 for networks behind a gateway. One more is skipped because it waits for the real 90 seconds. To run it, which takes about two and a half minutes, and rarely four:

```sh
cargo test -p meshnet-engine --test engine -- --ignored
```

## 6. What works, what doesn't, what is unproven

**Works**, tested in memory on Windows and Linux:

| Claim | How it was tested |
|---|---|
| Ping and TCP-like packets pass when allowed, with replies; new connections in the other direction do not | Two engines |
| The receiver refuses what a permissive sender lets out | Sender with its own, wider rules |
| A modified device cannot use another's address, or use us as a router | A device without any checks of its own |
| The path id never changes a decision | Datagrams delivered under another device's id, and a stranger's |
| Revoking a rule, removing a device or replacing its key works at once; other conversations continue | A packet already on its way when the change happens |
| A conversation survives exactly those changes that allow it, with the same devices | 600 random configs in a row, with new keys, swapped addresses and moving networks, against a simple model |
| Who only answers can never open a TCP connection back | A sender without any checks, after keeping the conversation alive for a week |
| A private key in the wrong field is not repeated | Both kinds of key in every line of a config |
| A change of session keys loses no packet | [Measured once](01-encrypted-tunnel.md#what-works-what-doesnt-what-is-unproven), 430 seconds of real time |
| A refused config changes nothing | Seven different refusals, with traffic after each |
| Random and damaged input never crashes it or gets past the rules | 20,000 rounds |
| A device given up on is found again | Real clock, the slow test above |
| A device that restarts with an earlier clock gets a session again; a recording causes at most one call in five seconds, and never to where it came from | Two versions of one device, the later one with the earlier time |
| The probe secret is computed correctly | Compared with a [Python calculation](../../crates/engine/tests/probe_key_vector.py) that shares no code with ours |

**Does not work yet:**

- **IPv4 only.**
- **With UDP, who was asked can come back later** on the same two ports, if it keeps the conversation alive. [More about that](03-addresses-and-access.md#5-what-works-what-doesnt-what-is-unproven).
- **Network error messages are dropped**, including "your packet is too big".
- **A few drops are not counted.** The tunnel library keeps at most 256 packets per device while waiting for a handshake, and silently discards the rest.
- **Replaced keys must be replaced everywhere.** Config files are copied by hand. With a [control server](10-managed-connections.md), a device with new keys joins as a new device.
- **The engine does not check key files for safe permissions.** The [agent](05-agent.md) warns about them on Linux, not on Windows.

**Unproven:** real programs, real networks, speed, and more than three devices.

## 7. Where is the code?

In reading order:

1. [`decisions.rs`](../../crates/engine/examples/decisions.rs): the example above, using everything.
2. [`engine.rs`](../../crates/engine/src/engine.rs): **the heart.** Read `from_tun`, then `from_network`, then `apply`.
3. [`tests/engine.rs`](../../crates/engine/tests/engine.rs): every attack in the table, tried.
4. [`config.rs`](../../crates/engine/src/config.rs) and [`publish.rs`](../../crates/engine/src/publish.rs): what can be wrong in a config.
5. [`keys.rs`](../../crates/engine/src/keys.rs): the probe secret.

## 8. Words to know

| Word | Meaning |
|---|---|
| **Engine** | The part that decides about every packet. It never touches the network itself |
| **Agent** | The [program](05-agent.md) around it, with a virtual card and sockets |
| **Tunnel key** | Proves who a device is. The only thing access rules trust |
| **Path key, path id** | A device's postal address on the relay |
| **Datagram** | One encrypted message on the outside. A *packet* is what is inside |
| **Session** | Two devices have proved themselves and share fresh keys |
| **Handshake** | The messages that create a session |
| **Diffie-Hellman** | Two people each combine their own secret with the other's public key, and get the same result |
| **Authenticated** | Proved with a key, not merely claimed |
