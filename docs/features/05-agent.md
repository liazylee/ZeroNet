# 05: The agent, the first program you can run

> **Works in the Linux lab, between simulated routers.** Since the end of 2026 it can also [join a network that an admin runs](10-managed-connections.md), without a config file; that page has what was tried on real devices and the internet. This page is about `run` with a config file. On Windows `run` has **never been tried with a real network card**; `connect` has, and both use the same code for it.

## 1. What problem does this solve?

The earlier features are parts on a workbench: a [tunnel](01-encrypted-tunnel.md) that encrypts, a [path finder](02-finding-a-path.md) that reaches a device behind a router, [access rules](03-addresses-and-access.md), and an [engine](04-engine.md) that joins identity, rules and encryption. None of them can carry a single `ping` for you.

The agent is the program that runs on each device and connects those parts to the real world: a virtual network card on one side, the internet on the other. After you start it, `ping`, a browser or a database client can use the private addresses. They do not know that MeshNet exists.

## 2. How does it work?

```text
   ping, browser, ...                                          the internet
          |                                                         |
          v                                                         v
   virtual card "meshnet0"                                     path finder
          |                                               (direct UDP, or the relay)
     reader task                                                    |
          |                                                         |
          v                                                         v
        queue ------------------>  ONE LOOP  <------------------- queue
                                 owns the engine
                                   ^       ^
                                   |       |
                             the clock   the config file, looked at
                          (4 x a second)      twice a second
```

One loop makes every decision, one after the other. So nothing can change between "is this allowed?" and "encrypt it".

### From start to the first ping

You run the agent on `laptop`. `server` is already running, behind another router.

1. **Read everything first.** The config and the two secret keys are read and checked. A mistake ends the program before it has touched your system.
2. **Open a UDP port**, for the encrypted traffic.
3. **Create the virtual card** and give it the address `10.77.0.2`. The system also learns one new **route**: "packets for `10.77.0.0/24` go into this card", and one more for each network behind a [gateway](07-subnet-gateway.md). Only those. Your other traffic keeps its normal way out.
4. **Look for the server.** The agent connects to the relay, checks that it is [the right one](08-relay-tls.md), and logs in. Both devices tell each other, through it, where they might be reached directly, and start testing those addresses. The log says `relay: connected`.
5. **Shake hands.** Within two seconds, or as soon as there is a path, one side sends the first message of a **handshake**. Both prove who they are and agree on fresh keys: `server: encrypted session ready`.
6. **You type `ping 10.77.0.3`.** The system looks at its routes and puts the packet into the virtual card. There is no cable behind that card. There is our reader task, which puts the packet in the queue.
7. **The loop takes it.** The engine asks: whose address is this, and may we ping them? Yes, so it encrypts the packet for `server`, and the path finder sends it by the best way known at that moment. In the first seconds that is the relay.
8. **On the server** the same happens backwards. Decrypting proves that `laptop` made it. The server checks **its own** rules. Only then does the packet go into the server's virtual card, and the server's system answers it like any ping.
9. **A few seconds later** the tests succeed: `path is direct`. The next packets take the short way. The ping does not notice.

If you ping before step 5 is finished, the packet waits inside the tunnel and leaves when the session is ready.

### Taking access away

A download from `server` is running, allowed by a rule. You open the **server's** config file, delete that rule and save.

1. **Noticed.** Twice a second the agent reads the file and compares. It acts only when two looks in a row see the same new text, because an editor may still be busy writing.
2. **Checked, completely.** A typing mistake? Then nothing changes at all, and the log says what is wrong: `config not used, the old one stays in force: rule 2: no device is named "sever"`.
3. **The rules change in one step.** The old rule goes, together with every conversation that no rule of the new file allows, including your download. A conversation that both files allow does not notice. From this moment the server drops its packets, in both directions.
4. **Then the rest.** Peers that left are forgotten by the path finder, and only then are new ones added. No packet is judged before all of this is done, so at no moment is something allowed that neither the old nor the new file allows.
5. **What you see.** The log says `config reloaded: 1 rule removed`. The download gets no "connection closed". It simply hears nothing any more, and gives up after a while. A ping under another rule continues.

It takes up to about a second. `laptop` was not told, and need not be: **the lock is on the server's door.**

Two limits. What already arrived cannot be taken back. And changing the device's own address, keys or `[connection]` needs a restart; the log says so.

### When the path breaks

If direct UDP stops, the path finder notices after two seconds and uses the relay. Programs see a short pause. The TCP connection survives, because the virtual addresses at both ends never changed.

If the relay is gone too, the agent keeps trying. When a path returns, it tells the engine, which then starts a handshake if there is no session, instead of waiting up to a minute for its routine check.

### When another program changes the card

The system sends packets for `10.77.0.0/24` into our card only as long as two things are there: our address on the card, and the route. Another program can take either away, for example a network manager that "cleans up", or somebody who types `ip address flush`. Then these packets go where all others go: out to your router, **unencrypted**. Nothing fails loudly, so you would not notice.

So every five seconds the agent looks, puts back what is missing, and says so: `another program had deleted the route. It is back`. If the card has another address of the virtual network in place of ours, that one goes: programs would send from it, and the engine refuses every sender but ours. To be sure, the agent removes every address of the virtual network that the system lists before ours, even one that no program would send from. One that is listed after ours stays. If all that is not possible, for example because somebody has switched the card off, the log says why, and warns that packets may leave unencrypted. When the card is on again, everything goes on.

This is a repair, not a wall. **About five seconds of such packets can leave your computer unencrypted**, and more while the card is off. On a [gateway](07-subnet-gateway.md) it can be longer by the time that the program `nft` needs, because the same look checks the kernel's rules. That is a small part of a second normally; with an `nft` that we made take three seconds, we measured 6.8. The programs that sent them usually get no answer, since nobody out there has these addresses.

If that is too much for you, there is a wall that needs no firewall, one line for your own virtual network:

```sh
sudo ip route add unreachable 10.77.0.0/24 metric 4278198272
```

Of two routes for the same addresses, the system takes the one with the lower number. That is the agent's, as long as it is there. When it is gone, this one says "no route to host" instead of letting the packets out. We tried it in the lab. It lasts until the computer restarts, and the agent leaves it alone.

### When something cannot keep up

Waiting would let one slow peer hold up all others. So every queue has a fixed size, and when it is full, packets are thrown away and **counted**. That is what every router does; TCP notices and slows down.

## 3. What did we choose, and what did we reject?

One loop that owns the engine, and the tun-rs library for the card: compared in [decision 0005](../../records/decisions/0005-agent-structure.md). Choices made while building:

- **Look at the file instead of asking the system to report changes.** Those reports differ per system, and many editors replace the file instead of changing it. Reading one small file twice a second costs nothing.
- **Reading the card is a task of its own.** On Windows, interrupting a read halfway can lose a packet, and a loop that listens to five things at once interrupts constantly.
- **The card hides behind two functions**, "receive" and "send". Tests put a fake card there, so the real loop is tested without administrator rights.
- **The card is also the lock.** The system gives a card to one program at a time and takes it back when that program ends, however it ends. An agent keeps it until everything it changed is put back. If the last one is not finished yet, the next one waits for it, at most five seconds.
- **Closing the terminal is a request to stop**, like Ctrl-C, so that it can clean up. An agent started with `nohup` goes on.
- **A thread of its own writes the log.** After Ctrl-S in the terminal, or if the program at the other end of a pipe has stopped, writing waits. When the loop wrote its lines itself, that stopped all traffic, and even the request to stop was not heard. Now up to 1000 lines wait for the reader. Further ones are dropped, and the log says how many are missing. At the end the agent waits for its last lines, but at most a second.
- **When everything is put back, the program ends.** It does not wait for a name server that may never answer.
- **Few log lines.** Path changes, reloads and counters. Never single packets, since anyone who sends us rubbish could then fill the disk. Counters are printed only when packets were dropped, and less and less often if that goes on. Lines about the relay are [limited too](08-relay-tls.md#3-what-did-we-choose-and-what-did-we-reject).
- **On Windows, `wintun.dll` is loaded only from the program's own folder.** A DLL runs with all our rights. Searching for it could find somebody else's.

### A trap we fell into

In our tests two agents sometimes had a path but no session, for up to a minute. The tunnel library remembers only its last two handshake attempts, and forgets one for each attempt that arrives. Each agent happened to start **two** at the same moment: one as routine, one because a path had just been found. The four messages crossed, both sides forgot everything, and each refused the other's answer. The engine now waits at least a second between two attempts, whatever the cause.

## 4. Try it yourself

### The demo

On Linux with Docker, in the repository folder. After the first build it takes about half a minute.

```sh
tests/network-lab/run.sh agent
```

It builds five small internets side by side, each with two home routers, and removes them afterwards. `laptop` and `server` are behind different routers; `guest` is directly on the internet. Every device is a separate process with its own card. The programs that use the network are the ordinary `ping` and a small Python file copier.

Real output:

```text
=== Relay, direct, a greedy guest, and taking access away
--- 1. Direct UDP is blocked, so everything goes over the relay
PATTERN: 0x4d4553484e45542d5345435245542121
PING 10.77.0.3 (10.77.0.3) 56(84) bytes of data.
64 bytes from 10.77.0.3: icmp_seq=1 ttl=64 time=1.29 ms
64 bytes from 10.77.0.3: icmp_seq=2 ttl=64 time=3.30 ms
64 bytes from 10.77.0.3: icmp_seq=3 ttl=64 time=1.20 ms

--- 10.77.0.3 ping statistics ---
3 packets transmitted, 3 received, 0% packet loss, time 599ms
rtt min/avg/max/mdev = 1.198/1.929/3.297/0.967 ms
3000000 bytes downloaded and intact. The relay counted 3309480 more bytes.
--- 2. Direct UDP works again; the same download
3000000 bytes downloaded and intact. The relay counted 1073 more bytes,
a counter between the two routers counted 3419608 bytes of direct UDP.
--- 3. The guest gave itself permission. The server did not
guest, ping (allowed):        2 packets transmitted, 2 received, 0% packet loss, time 300ms
guest, tcp/8000 (not allowed): TimeoutError: timed out
server says: [   10.03s] out: 2450 passed, 0 refused by the rules; in: 1243 passed, 2 refused by the rules; dropped: 2 IPv6, not supported
--- 4. Access is taken away in the middle of a download
[ 16.23s] the rule for tcp/8001 is deleted from the config of the server only
[ 16.98s] server says: config reloaded: 1 rule removed
the download had 507904 bytes before the edit, 655360 just after it, 655360 2.5 s later
ping, all the while: 30 packets transmitted, 30 received, 0% packet loss, time 5809ms
--- 5. Could anyone on the way read it?
captured in the middle of the internet: 18683 packets, 16446552 bytes
'MESHNET-SECRET!!' found there: 0 times. On the server's virtual card: 389536 times.
--- 6. Everybody is asked to stop
  laptop total: out: 2710 passed, 0 refused by the rules; in: 5483 passed, 0 refused by the rules; dropped: 3 IPv6, not supported
  server total: out: 5485 passed, 41 refused by the rules; in: 2712 passed, 2 refused by the rules; dropped: 3 IPv6, not supported
  guest total: out: 4 passed, 0 refused by the rules; in: 2 passed, 0 refused by the rules; dropped: 3 IPv6, not supported
The whole log of the laptop:
[    0.00s] ready: laptop is 10.77.0.2 in 10.77.0.0/24, peers: 1, rules: 3; card meshnet0, udp 0.0.0.0:41000
[    0.26s] relay: connected
[    0.50s] server: encrypted session ready
[    0.75s] server: path is relay (starting point), round trip 0.9 ms
[    8.77s] server: path is direct 198.51.100.2:41000 (5 direct probes in a row answered), round trip 0.4 ms
[   19.84s] total out: 2710 passed, 0 refused by the rules; in: 5483 passed, 0 refused by the rules; dropped: 3 IPv6, not supported
[   19.84s] stopped, card meshnet0 removed
RESULT: PASS

=== Direct path cut for 8 seconds during a download
[  6.12s] one download of 40 MB starts on the direct path, at 2 MB per second
[  9.12s] direct UDP is cut
[ 17.18s] direct UDP works again
[ 26.16s] the same TCP connection finished in 19.99 s
all 40000000 bytes intact; longest pause: 1.62 s
the relay carried 28812400 bytes meanwhile
  laptop total: out: 16047 passed, 0 refused by the rules; in: 34046 passed, 0 refused by the rules; dropped: 3 IPv6, not supported
  server total: out: 34086 passed, 0 refused by the rules; in: 16047 passed, 0 refused by the rules; dropped: 3 IPv6, not supported
What the laptop said about the path:
[    0.76s] server: path is relay (starting point), round trip 0.6 ms
[    3.75s] server: path is direct 198.51.100.2:41000 (5 direct probes in a row answered), round trip 0.4 ms
[   10.77s] server: path is relay (direct path silent for 2000 ms), round trip 0.7 ms
[   22.27s] server: path is direct 198.51.100.2:41000 (10 direct probes in a row answered), round trip 0.3 ms
RESULT: PASS

=== 5% packet loss during a download
all 20000000 bytes intact after 6.59 s; longest pause: 0.28 s
the internet dropped 1329 of 26518 packets: 5.0%
  laptop total: out: 9289 passed, 0 refused by the rules; in: 16295 passed, 0 refused by the rules; dropped: 2 IPv6, not supported
  server total: out: 17178 passed, 0 refused by the rules; in: 8844 passed, 0 refused by the rules; dropped: 2 IPv6, not supported
RESULT: PASS
```

Two situations were added later. This output is from Ubuntu 24.04 with kernel 7.0, without the totals:

```text
=== Another program changes the virtual card
--- ip address flush dev meshnet0
[    5.00s] 10.77.0.0/24: another program had changed the address of the card meshnet0. It is 10.77.0.2 again
ping: 3 packets transmitted, 3 received, 0% packet loss, time 408ms
--- ip address add 10.77.0.99/24 dev meshnet0
    ip address del 10.77.0.2/24 dev meshnet0
[   10.00s] 10.77.0.0/24: another program had changed the address of the card meshnet0. It is 10.77.0.2 again
ping: 3 packets transmitted, 3 received, 0% packet loss, time 414ms
--- ip route del 10.77.0.0/24 dev meshnet0
[   15.00s] 10.77.0.0/24: another program had deleted the route. It is back
ping: 3 packets transmitted, 3 received, 0% packet loss, time 412ms
--- ip link set meshnet0 down
[   20.00s] 10.77.0.0/24: cannot add the route: Network is down (os error 100). As long as this lasts, packets for other devices may leave this computer UNENCRYPTED
[   30.01s] 10.77.0.0/24: the way into the card is open again
ping: 3 packets transmitted, 3 received, 0% packet loss, time 401ms
until the agent looked again, 3 pings for the server went to the router, unencrypted; afterwards 0
RESULT: PASS

=== Nobody reads the log, and no name server answers
--- 1. Nobody reads the log of the laptop, as after Ctrl-S in its terminal
ping: 10 packets transmitted, 10 received, 0% packet loss, time 1806ms
asked to stop, it was gone within 1030 ms
--- 2. The relay has a name, and the only name server does not answer
asked to stop, it was gone within 0 ms
RESULT: PASS
```

What to look for:

- **1 and 2: who carried it?** We do not take our own log's word. The relay counts what it passes on, and a counter in the middle of the pretend internet counts direct UDP. First the relay carried the file, then almost nothing. It is a little more than 3,000,000 bytes because every packet gets an envelope.
- **3: the greedy guest.** Guest's config says it may use TCP on the server. Its own agent agreed ("0 refused", in the totals) and sent the packets. The *server* refused them.
- **4: revoking.** The 41 packets that the server refused to send are the server's system trying again and again to continue the stopped download.
- **5: the secret.** A recognisable text was in the pings and the files. The capture in the middle contains all traffic, by relay and direct, and the text is not in it. On the virtual card, before encryption, it is there hundreds of thousands of times, so the search does work.
- **The cut.** The pause is two seconds at most until the path changes, plus the time until TCP tries again. TCP waits longer after each failure. In eleven runs we saw 1.6 to 3.4 seconds.
- **The changed card.** The demo sends one ping at once after each change. Three of the four got out unencrypted, counted at the first router the laptop's packets come to. The one from the wrong address `10.77.0.99` did go into the card, where the engine refused it.
- **"IPv6, not supported"** is normal: Linux tries IPv6 on every new card, unasked.

Two more situations take longer, so they are separate:

```sh
tests/network-lab/run.sh agent outage
tests/network-lab/run.sh agent speed
```

**`outage`** stops everything, relay included, for two minutes. In two runs the first ping was answered 1.8 to 6.4 seconds after the internet came back, both with programs trying all the while and with nobody trying. In the second run a download that had been under way also finished intact, after a pause of 122 seconds. In the first, our copier had been told to give up after 120.

**`speed`** measures a release build with `iperf3`, 5 seconds each way. From seven runs:

| Path | Median | Lowest and highest |
|---|---|---|
| relay | 1.0 Gbit/s | 0.3 to 1.5 |
| relay, without [TLS](08-relay-tls.md) | 1.4 Gbit/s | 0.5 to 1.8 |
| direct | 840 Mbit/s | 660 to 920 |

These are **lab numbers, not a promise**: one fast computer (Intel i9-12900KS), busy with other work too, where the "internet" is memory. On a real network the relay is a detour and shares its own connection. That direct is *slower* here surprised us. We have not measured why. Our guess: direct UDP costs one system call per packet, while the TCP connection to the relay can carry many packets in one.

One longer run, 260 seconds at full speed on the direct path, moved 27 GB at about 900 Mbit/s. Session keys are replaced about every two minutes, and the speed did not dip when that happened.

### The tests

On Linux or Windows:

```sh
cargo test -p meshnet-agent
```

Expect 35 passes on Linux. On Windows it is 36: two are about things that only Windows lacks, `wintun.dll` and the ability to be a gateway, and one is about routes that only Linux has.

## 5. Two machines by hand

**Untested outside the lab.** Read "What is not safe" below first. You need two Linux machines, `laptop` and `server`, and a third with a public address for the relay. Do not use any of this for something that matters.

**1. On each device**, build the program and make its keys:

```bash
cargo build --release -p meshnet-agent -p meshnet-relay
./target/release/meshnet-agent keygen ~/meshnet
```

This writes `tunnel.key` and `path.key`, readable only by you, and prints the public halves:

```text
tunnel_key = "iznKITA7SXtPt+/JsfqD8udZ57z7OtYRE4x0yL/3VQM="
path_id = "3315bb82710aeeb7c7a0161416070f3ab751446baf802716f5df5610a6940d9d"
```

**2. On the relay machine**, with its own address on the network card in place of `203.0.113.1`, and the two `path_id`s:

```bash
./target/release/meshnet-relay --tls ~/meshnet-relay --listen 0.0.0.0:8080 --stun 203.0.113.1:3478 --name my-relay --allow LAPTOP_PATH_ID:SERVER_PATH_ID
```

The first time, this makes a certificate in `~/meshnet-relay`. It then prints the line that every device needs:

```text
relay "my-relay" on tcp 0.0.0.0:8080 with TLS, STUN on udp 203.0.113.1:3478
the line for every device's config, below [connection]:
relay = { address = "PUBLIC-ADDRESS-OF-THIS-COMPUTER:8080", name = "my-relay", tls = ["sha256:fd441a2b168ebf806d8bafb8a41048f9d1ac4fc68fce9dd17117efbd0c1081c8"] }
```

Its firewall must let in TCP 8080 and UDP 3478.

**3. On `laptop`**, write `~/meshnet/agent.toml`. Every field is explained in [the engine's page](04-engine.md#3-the-config-file). Paste the two lines that **server** printed under `[[peers]]`, and the line that the **relay** printed under `[connection]`, with the relay's address.

```toml
[device]
name = "laptop"
id = 1
address = "10.77.0.2"
network = "10.77.0.0/24"
tunnel_key_file = "tunnel.key"
path_key_file = "path.key"

[connection]
listen = "0.0.0.0:41000"
stun_server = "203.0.113.1:3478"
relay = { address = "203.0.113.1:8080", name = "my-relay", tls = ["sha256:..."] }

[[peers]]
name = "server"
id = 2
address = "10.77.0.3"
tunnel_key = "..."
path_id = "..."

[[rules]]
source = "laptop"
destination = "server"
service = "ping"
```

On `server` it is the mirror image: `[device]` describes server (`id = 2`, `10.77.0.3`), and `[[peers]]` describes laptop with laptop's two lines. **The rules are the same on both.** Do not use `10.77.0.1`: it is reserved. If a network of yours already uses `10.77.0.0/24`, choose another. Both `check` and the running agent [warn you](09-status-and-diagnose.md#two-networks-with-the-same-addresses).

**4. Check, then run**, on both:

```bash
./target/release/meshnet-agent check ~/meshnet/agent.toml
sudo ./target/release/meshnet-agent run ~/meshnet/agent.toml
```

`check` changes nothing and names the entry that is wrong. `run` needs root, because it creates a network card. Then `ping 10.77.0.3` on the laptop. Stop with Ctrl-C.

If something does not work, open a second terminal and ask. `meshnet diagnose` says [what is wrong and what to do](09-status-and-diagnose.md):

```bash
cargo build --release -p meshnet-cli
./target/release/meshnet diagnose
```

The agent's log says the same in fewer words:

| If you see | Then |
|---|---|
| `relay: still not connected` | The rest of the line says why. [All reasons](08-relay-tls.md#by-hand) |
| `relay: connected`, but no `path is` line | The other agent is not running, or a key or `path_id` was copied wrongly |
| `path is`, but no answer to ping | A missing rule: look at "refused by the rules" on both sides. Or the server's own firewall |
| `cannot create the virtual card` | Not root, or another agent is running |
| `another program had changed the address`, or `had deleted the route`, again and again | Another program manages the card `meshnet0`. Tell it to leave this one alone |
| `packets for other devices may leave this computer UNENCRYPTED` | The line says why. `Network is down`: switch the card on, with `sudo ip link set meshnet0 up` |
| `lines are missing here: nobody was reading` | The terminal was stopped with Ctrl-S, or the program that reads the log was. The traffic went on |

### Windows

`keygen` and `check` work. `run` is **untested** with a real card. [`connect`](10-managed-connections.md) creates the same card and has worked. `run` needs an administrator terminal too, and `wintun.dll` from [wintun.net](https://www.wintun.net) in the same folder as `meshnet-agent.exe`. Without the DLL it stops with a clear message, which is the only part of `run` we tried there. The Windows firewall probably drops pings that come in through the new card.

## 6. What works, what doesn't, what is unproven

**Works:**

| Claim | How it was tested |
|---|---|
| Ordinary programs work over relay and direct, between two NATs | Linux lab, three processes, independent counters |
| Outside, no readable data | Linux lab, search in a full capture |
| The receiver refuses what a permissive sender lets out | Linux lab, and in memory on both systems |
| Editing the file takes access away mid-download and leaves the rest alone | Linux lab, and in memory on both systems |
| A broken or half-written file changes nothing | In memory with a real file, both systems |
| One TCP connection survives a cut of the direct path, 5% loss, and a two-minute outage | Linux lab, checksum compared |
| A full queue drops and counts; the loop goes on | In memory, both systems |
| Stopping removes the card; a card that disappears ends the program with a reason | In memory on both systems; real card in the Linux lab |
| The address or the route of the card is taken away, or the card is switched off and on: it works again, and the log says so | Linux lab, packets counted at the router; decisions also in memory, in random order |
| Nobody reads the log: traffic and stopping work all the same. No name server answers: it still stops at once | Linux lab |
| A closed terminal stops it cleanly, but not if it was started with `nohup`; a hurried restart waits for the last one | Linux lab, in the [gateway's demo](07-subnet-gateway.md#the-demo) |

**What is not safe:**

- **Not everything is hidden.** The relay connection is protected by [TLS](08-relay-tls.md), but whoever is on the way sees that you use the relay, when and how much. Attempts to connect directly show the device's id.
- **Packets can leave unencrypted for about five seconds** if another program takes the address or the route of the card away, and for as long as the card is switched off. [More above](#when-another-program-changes-the-card), also how to prevent it. `meshnet diagnose` does not show it; only the log does.
- **Whoever can edit the config decides everything.** Protect the file like a key.
- **Secret keys lie unencrypted on disk.** On Linux only your own user can read them, and `check` and `run` warn if others can. On **Windows they get whatever permissions the folder has**; the program neither sets nor checks them.
- **The agent runs as root the whole time**, although it needs that only to create the card.
- **A neighbour in your local network can lie about a virtual address.** It writes `10.77.0.2` on a packet as the sender and sends it straight to your computer, past the tunnel, so the engine never sees it. We tried: a program on the computer believed it. The answer goes into the tunnel, to the real `10.77.0.2`, so the neighbour cannot have a conversation this way. But one packet can be enough for a program that trusts addresses. Linux drops such packets if its strict check is on: `rp_filter` must be 1 for the card and for `all`. Ubuntu's default is 2, which is not strict. A [gateway](07-subnet-gateway.md) drops them by itself, because it needs the program `nft` anyway. We did not want to demand that from every device.
- **Nobody else has reviewed this.** It is a learning project.

**Does not work yet:**

- **`run` is not a system service.** It does not start with the computer. You start it in a terminal. The new installers are only for [`connect`](10-managed-connections.md).
- **Nothing distributes config files.** To take access away you edit the file on the device being visited, or use `connect` instead.
- **IPv4 only, no names**: you type `10.77.0.3`, not `server`.
- **"path is relay" in the log does not prove that the peer is still there.** The relay path is not declared dead when only the peer disappears. [`meshnet peers`](09-status-and-diagnose.md#is-the-other-side-still-there) shows when each peer last answered.
- **After an outage, the relay may take up to about 25 seconds to be tried again.** The pause between attempts grows to 10 to 20 seconds, plus 5 for an attempt that gets no answer.
- **Packets the system drops before we see them are not counted**, for example when its own UDP buffer is full.
- **One agent per computer**, because the card's name is fixed.

**Unproven:** `run` on Windows and macOS, where only `connect` has used a real card; `run` across real routers and the real internet; more than three devices; running for longer than about four minutes; sleep and wake; changing from one Wi-Fi to another.

## 7. Where is the code?

In reading order:

1. [`agent.rs`](../../apps/agent/src/agent.rs): **the heart.** Read `run`, then `outgoing`, `incoming`, `look_at_paths` and `reload`.
2. [`card.rs`](../../apps/agent/src/card.rs): the virtual card, the only part that differs per system.
3. [`config_file.rs`](../../apps/agent/src/config_file.rs): noticing an edit.
4. [`main.rs`](../../apps/agent/src/main.rs): the commands, and the order in which things are created.
5. [`lans.rs`](../../apps/agent/src/lans.rs) and [`local_networks.rs`](../../apps/agent/src/local_networks.rs): networks behind [gateways](07-subnet-gateway.md), and those this computer is in.
6. [`status.rs`](../../apps/agent/src/status.rs) and [`clashes.rs`](../../apps/agent/src/clashes.rs): what the agent [says about itself](09-status-and-diagnose.md), and networks with our addresses.
7. [`keygen.rs`](../../apps/agent/src/keygen.rs) and [`report.rs`](../../apps/agent/src/report.rs): key files, and counters in words.
8. [`tests/agent.rs`](../../apps/agent/tests/agent.rs): whole agents with fake cards.
9. [`lines.rs`](../../crates/telemetry/src/lines.rs): the log that waits for nobody.
10. [`lab/demo.sh`](../../apps/agent/lab/demo.sh): the demo.

## 8. Words to know

| Word | Meaning |
|---|---|
| **Agent** | The program that runs on every device |
| **Virtual card, TUN** | A network card without hardware. What the system sends into it, a program receives |
| **Route** | The system's note "packets for these addresses go that way" |
| **Default route** | The note for everything without a note of its own. We never touch it |
| **Session** | Two devices have proved who they are and share fresh keys |
| **Handshake** | The messages that create a session |
| **Path** | The way packets take at the moment: direct, or through the relay |
| **Peer** | Another device in the virtual network |
| **NAT** | A home router hiding many devices behind one public address |
| **Loop** | A piece of program that waits for the next event, handles it, and waits again |
| **Queue** | A waiting line of fixed length between two parts |
| **Reload** | Using a changed config without a restart |
| **Capture** | A recording of all packets that pass one point |
| **DLL, driver** | On Windows, a file with code that another program loads; and the code that makes the system see a card |
| **System service** | A program the system starts by itself and keeps running |
