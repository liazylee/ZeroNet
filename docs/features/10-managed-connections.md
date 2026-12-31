# 10: Joining a network that an admin runs

> **Works between three real devices**: Windows, macOS and Linux joined one network through a public domain on 2026-12-31, each installed as a service and with a real network card, and reached each other in all six directions. All were in one home network. That they connect again after a restart of the computer has **not been tried yet**.

## 1. What problem does this solve?

The [agent](05-agent.md) reads a config file. For three devices that means three files, and each contains the keys of the other two. Whoever wants to take a right away must edit the file on the device that is being visited.

The [control server](06-control-server.md) knows all of this in one place, but so far only an example program asked it. Now the agent does. You give somebody **one line** and they run **one command**. You compare a short code and approve. From then on the device follows what you decide, within seconds, and nobody edits a file on it.

**The normal way is now a [service](13-service-and-commands.md)** that is told what to do with `meshnet join <key>` or in the app. This page explains what happens between the device and the server, which is the same for both, and shows it with `connect`, which does it in a terminal without a service.

## 2. How does it work?

```text
                    admin:  approve   allow   remove
                                    |
                                    v
                      +--------------------------+
                      |      control server      |   knows who may do what,
                      +--------------------------+   carries no traffic
                        ^ "anything new?"      ^
                        | every 5 seconds      |
                        v signed snapshot      v
   ping  -> card -> [ laptop's agent ]    [ desk's agent ] -> card -> the system answers
                      own rules: may I?     own rules: may it?
                             |                     ^
                             +---- encrypted ------+
                               direct, or by relay
```

### From one line to a ping

A laptop is new. Its owner wants to `ping` the desk.

1. **The line.** The admin sends `https://mesh.example.org:443#<server key>,public-ca`. It says where the server is, which key signs its answers, and how to recognise its certificate. It is no password: whoever has it can only *ask* to join.
2. **The keys.** `meshnet-agent connect` makes two secret keys in a folder, if there are none. They never leave the laptop.
3. **The question.** The laptop sends its public keys and the name it would like, signed. The server puts it on a waiting list. The laptop prints a **fingerprint**, such as `8128-c9aa-e0c9-08d7-f006`, and asks again every five seconds.
4. **The approval.** The admin sees the same request in a list, and compares its fingerprint with the one on the laptop's screen. The laptop calculates it from its own keys. So if somebody else asked under the name `laptop`, or something on the way swapped the keys, the two codes differ.
5. **The rule.** The laptop is a member now, and still may do nothing. The admin allows `ping` from the laptop to the desk.
6. **The snapshot.** The next answer contains the laptop's address `10.77.0.2`, the desk's keys, the rule, and where the relay is. The laptop accepts it only if the server signed exactly these bytes, for this device, in answer to this question, and if it is not older than the last one. Then it goes through the same checks as a config file.
7. **The ping.** The agent creates the virtual card. The system sends the ping for `10.77.0.3` into it. The [engine](04-engine.md) finds the rule and encrypts the packet for the desk. It starts out over the relay. If both sides find [a direct path](02-finding-a-path.md), the next ones take that.
8. **The other side.** The desk decrypts it and looks into **its own** snapshot: may the laptop ping me? Yes, so the packet goes to the system, which answers. The answer needs no rule of its own.

### When the admin changes something

At the next question the server answers with a higher version. Every change in the network raises it, so the agent first compares: does this snapshot say anything new **for me**? If only strangers joined, it renews the lease and nothing is interrupted.

If a rule or a peer is new, the change goes **into the running engine**. Conversations that both versions allow go on, and what was taken away stops with the next packet ([how it stays strict](13-service-and-commands.md#a-new-member-interrupts-nobody)). If the engine cannot take the change, such as another relay or another address, the agent **throws it away and builds a new one**. Then every session starts anew, and packets can be lost for a few seconds. In no case does an old right survive.

A removed device is told so and stops. (The service stays, and asks again each minute.) That is a courtesy. The lock is on the other doors: they get a snapshot without it, and refuse its packets. If the admin approves it again, it comes back with the same keys, a new address and none of its old rules.

### When the server does not answer

This is the part we got wrong first ([decision 0012](../../records/decisions/0012-managed-connections.md)). A device must not lose its network because the server restarts, and it must not keep its rights for ever either.

| What the agent gets | What it does |
|---|---|
| No connection, a timeout, an error such as 502, an answer that is not valid, a 403 from a proxy | Goes on with what it has, says so once, and asks again every five seconds |
| Still nothing when the **lease** ends. The admin sets its length, 24 hours if you do not change it | Stops the engine. Nothing passes. **The card stays**, or programs would send packets for the virtual network out unencrypted. It goes on when the server answers |
| A valid answer that this device cannot use, such as a relay without TLS | Stops the engine, since the old rights are no longer current. The card stays. It says why once, and asks again every five seconds |
| A refusal: HTTP 403 with the server's own word `not_registered`, `pending`, `rejected` or `removed`, or 409 with `other_tunnel_key` | `connect` ends with exit code 1, and the card disappears. The service keeps the card, passes nothing, and asks again each minute |

The lease is counted from *before* the question was sent, with a clock that nobody can set and that goes on while the computer sleeps. The agent looks at it before every packet.

### One server on the internet

The files in [`deploy/single-vps`](../../deploy/single-vps/) put everything on one computer that may already have websites:

```text
 device --- https, port 443 ---> [ proxy such as Cloudflare ] --> nginx --> control server
    |                                                          two pages    127.0.0.1:8070
    |
    +------ TCP 28080, TLS ----------------------------------------> relay
    +------ UDP 23478 ---------------------------------------------> STUN
```

- **nginx passes on two pages only**, those that devices need. The admin's pages can be reached from the server itself, and nowhere else.
- **The relay and STUN are reached at the server's own IP address.** They do not speak HTTP, so a proxy for websites does not carry them. Everybody in the network therefore knows this address. Devices recognise the relay by its [fingerprint](08-relay-tls.md), which the snapshot contains.
- **The relay has a list of pairs** that may use it. The control server writes it into a file after each change, and the relay [follows it](02-finding-a-path.md) without a restart.
- **The admin has a [web page](11-admin-page.md)**, which can be reached through an SSH tunnel only.

## 3. What did we choose, and what did we reject?

| Question | Chosen | Rejected |
|---|---|---|
| The server cannot be reached | Go on until the lease ends | Stop at once: every restart of the server would have stopped every device |
| The lease has ended | Keep the card, pass nothing | Remove the card: packets would leave by the ordinary way, unencrypted |
| Hearing of changes | A new question every five seconds | A question that stays open until there is news. It is faster, but does not renew the lease, so it needs a second timer |
| A new version | Change the engine in place. If it cannot take the change, build a new one | Always build it anew, as at first: each new rule interrupted both devices. Keep the old one after a mistake, as with a config file: that would keep old rights |
| Networks behind [gateways](07-subnet-gateway.md) | Leave them out for now | Accept them from the server alone, which could then open somebody's home |

[Decision 0012](../../records/decisions/0012-managed-connections.md) has the reasons. The messages are described in the [contract](../../contracts/device-sync/README.md).

## 4. Try it yourself

### The test

```sh
cargo test -p meshnet-agent --test join
```

```text
test neither_plain_http_nor_the_wrong_certificate_can_register_a_device ... ok
test rejection_and_a_different_tunnel_key_are_reported ... ok
test an_answer_that_took_longer_than_its_lease_is_worth_nothing ... ok
test the_same_keys_go_from_waiting_to_a_verified_preview_to_removal ... ok
test an_outage_is_survived_and_a_removal_is_not ... ok
test a_space_key_works_wherever_a_join_line_does ... ok
test an_answer_that_cannot_be_used_stops_the_traffic_and_not_the_agent ... ok
test a_new_key_of_a_peer_counts_and_an_older_version_does_not ... ok
test after_the_lease_it_waits_and_goes_on_with_a_new_one ... ok

test result: ok. 9 passed; 0 failed
```

It takes about 20 seconds, because it waits for real leases and real five-second questions. It starts the actual agent against the actual server, takes rules away, cuts the line and removes the device. Only the test of the lease has a stand-in for the server, because the real one gives no lease under five minutes.

### Two devices on one computer

This changes no setting of your system and writes only into `/tmp`: with `--probe` the agent has no network card, and sends and answers pings by itself. They still go through the rules, the encryption and the relay. You need Python 3.10 and `bash`. All commands start in the repository.

**Terminal 1, the server:**

```sh
cargo build -p meshnet-agent -p meshnet-control -p meshnet-relay
export MESHNET_CONTROL=./target/debug/meshnet-control
python3 ops/mesh_admin.py /tmp/mn-control init home 10.77.0.0/24
tls=$(./target/debug/meshnet-relay new-certificate /tmp/mn-relay)
cat >> /tmp/mn-control/control.toml <<EOF
relay_pairs = "pairs"
stun_server = "127.0.0.1:23478"
relay = { address = "127.0.0.1:28080", name = "meshnet-relay", $tls }
EOF
./target/debug/meshnet-control run /tmp/mn-control
```

It prints `devices join with https://127.0.0.1:8070#...`. Put that line in place of `JOIN`, with the quotes.

**Terminals 2 and 3, the devices:**

```sh
./target/debug/meshnet-agent connect /tmp/mn-laptop 'JOIN' laptop --probe
```

```sh
./target/debug/meshnet-agent connect /tmp/mn-desk 'JOIN' desk --probe
```

```text
Secret keys written to /tmp/mn-laptop. Never share those files.
device fingerprint: 8128-c9aa-e0c9-08d7-f006
device 1 is pending. Compare the fingerprint with the admin. Waiting for approval
```

**Terminal 4, the admin.** Put the fingerprints from the two terminals in place of `LAPTOP` and `DESK`:

```sh
admin() { python3 ops/mesh_admin.py /tmp/mn-control "$@"; }
admin list
admin approve 1 LAPTOP
admin approve 2 DESK
admin allow-ping 1 2
./target/debug/meshnet-relay --tls /tmp/mn-relay --listen 127.0.0.1:28080 \
  --stun 127.0.0.1:23478 --name meshnet-relay --allow-from /tmp/mn-control/pairs > /dev/null &
```

Now the laptop says:

```text
device 1 is approved
[    0.00s] probe mode, no system network card
[    0.00s] using signed snapshot b858026eb783fd0e.6: laptop is 10.77.0.2 in 10.77.0.0/24, peers: 1, rules: 2
[    0.26s] relay: connected
[    0.26s] desk: path is relay (starting point), round trip 0.5 ms
[    1.03s] ping reply from 10.77.0.3
[    1.28s] desk: encrypted session ready
```

Between two devices on one computer the path stays on the relay. Now take something away:

- **Stop the server** with Ctrl-C in terminal 1. Both devices say `no valid answer from the control server, asking again`, and the pings go on. Start it again with its last command: `the control server answers again`.
- **`admin remove 2`** in terminal 4. The desk ends with `HTTP 403 Forbidden (removed)`. The laptop has `peers: 0`.

At the end stop everything, the relay with `kill %1` in terminal 4, and delete the four folders `/tmp/mn-*`.

### Real computers

The [operator's guide](../../ops/runbooks/three-nodes.md), in Chinese, has every step for a server and three devices. In short:

| Command | What it does |
|---|---|
| `sudo ./meshnet/install.sh <key>` on Linux, the graphical installers on Windows and macOS | The normal way: a [service](13-service-and-commands.md) that starts with the computer |
| `meshnet-agent connect <folder> <key or line> <name>` | The connection alone, in a terminal, until Ctrl-C. Needs administrator rights for the card, and on Windows [`wintun.dll`](05-agent.md#windows) |
| the same with `--probe` | Only the agent's own pings. Needs no special rights |
| `meshnet-agent join <folder> <line> <name>` | Asks once, shows what the device would get, and applies nothing. The keys must exist (`meshnet-agent keygen <folder>`) |

Exit codes: 0 good, 1 an error or a refusal, 2 wrong usage, 3 `join` is still waiting for approval.

## 5. What works, what doesn't, what is unproven

**Works.** "Trial" is the [record of the three devices](../../records/acceptance/managed-trio.md), in Chinese:

| Claim | How it was tested |
|---|---|
| Three devices join through a public domain, behind Cloudflare and nginx | Trial, third run. All six directions answered |
| All three devices use real cards at once, as installed services | Trial: `ping` of the system in all six directions, 4 of 4 each. A web page and an SSH login from Windows, only while there was a rule |
| Ordinary programs use the network, through real cards | Trial. Second run: `ping` of the system on Linux and macOS, and TCP between the two only after its rule was added, and no longer once it was removed. Fourth run: on Windows `ping` to both others, and `curl` to a web server on Linux |
| On Windows the card takes only the virtual network | Trial, fourth run: one route to it, and no default route |
| `meshnet status` and `meshnet peers` ask an agent that joined this way, without administrator rights | Trial, fourth run, on Windows and Linux |
| The direct path is used, and the relay if UDP is blocked | Trial, third run: about 8 ms direct from Linux to the Mac, 310 to 330 ms over the relay, and back about 7 seconds after the block was lifted |
| The server is away for 14 seconds and no ping is lost | Trial, third run, 26 of 26 to each of two devices |
| A rule taken away stops the traffic of a running device, a removal ends it | The join test, and trial |
| Somebody else joins, or gets a rule with this device, and nothing is interrupted | The join test, and [with real cards during a download](13-service-and-commands.md#5-what-works-what-doesnt-what-is-unproven) |
| A 403 without the server's own word is only an outage | A unit test of the decision. Not tried with a real proxy |
| After the lease nothing goes on until the server answers | The join test in probe mode, with a lease of 6 seconds. A copy of the program without the check fails it |
| A changed, repeated, older or foreign snapshot is refused | Unit tests in memory |
| No device registers over plain HTTP or with a wrong certificate | The join test |
| The admin's pages cannot be reached from outside | Trial, third run: `/v1/admin/` and several tricks with paths gave 404, port 8070 refused |

**What is not safe:**

- **You must trust the server completely.** Whoever controls it can add a device and give it every right. The [page about the server](06-control-server.md#5-what-works-what-doesnt-what-is-unproven) has more about this.
- **With `public-ca`, a proxy such as Cloudflare reads along.** It sees names, addresses, public keys and rules. It cannot change a snapshot, because the server signs it, and it sees no traffic between devices.
- **A refusal is not signed.** Whoever controls the proxy can write the server's word `removed` and switch devices off. They gain no access by that.
- **A proxy that blocks devices is an outage.** If it takes them for robots for longer than the lease, their network stops. Exempt the two device pages from such checks.
- **When the agent ends, the card is gone**, and packets for the virtual network leave by the ordinary way, unencrypted. That is so after Ctrl-C and after an error, for `connect` also after a refusal, and for the service during a pause. Stop programs that depend on the network first.
- **On Windows, `connect` in a terminal leaves the keys readable for whoever may read the folder**, and says so when it makes them. The installer is meant to use a folder that only administrators can open.
- **The agent runs as root or administrator all the time.** Nobody else has reviewed this code.

**Does not work yet:**

- **Networks behind gateways are left out**, with a line in the log. For them you still need [config files](07-subnet-gateway.md).
- **Nothing is stored.** A device that starts while the server is away waits until it is back, also if its lease would still be good.
- **`meshnet status` hears nothing from `connect` while its engine does not run**, and never with `--probe`. The service always answers.
- **`meshnet-admin` cannot rename or reject a device.** The [web page](11-admin-page.md) can.
- **IPv4 only**, and only private addresses.

**Unproven:**

- **The start with the computer**, on all three systems. The services are set up for it, and nobody has restarted a computer since.
- **Sleep and wake** on real hardware. We only chose clocks that should be right.
- **Different home routers.** All three devices were in one home network, and the Linux one is a virtual machine (WSL2) on the Windows computer. So the direct paths say little about two strangers' networks.
- Long runs, more than three devices, and changing from one Wi-Fi to another.

## 6. Where is the code?

In reading order:

1. [`control.rs`](../../apps/agent/src/control.rs): the question, the waiting, and what counts as a refusal.
2. [`managed.rs`](../../apps/agent/src/control/managed.rs): **the heart.** Read `keep` and `stay`, then `follow` and `renew`.
3. [`agent.rs`](../../apps/agent/src/agent.rs): `run_while` looks at the lease before each packet.
4. [`probe_card.rs`](../../apps/agent/src/probe_card.rs): a card that only pings.
5. [`join.rs`](../../apps/agent/tests/join.rs): the test, with a line that can be cut.
6. [`mesh_admin.py`](../../ops/mesh_admin.py) and [`deploy/single-vps`](../../deploy/single-vps/): the admin's side.

## 7. Words to know

| Word | Meaning |
|---|---|
| **Join line** | Where the server is and how to recognise it. No secret, no permission |
| **Space key** | The same in one word, with a secret that can let a device in |
| **Fingerprint** | A short code for a device's two public keys. People compare it |
| **Pending** | The device has asked, and the admin has not decided |
| **Snapshot** | All that one device may know and do, at one version, signed by the server |
| **Lease** | How long a snapshot may be used without hearing from the server again |
| **Refusal** | The server says no. Everything else that goes wrong is only an outage |
| **Probe** | A mode without a network card, in which the agent sends and answers pings itself |
| **Reverse proxy** | A program such as nginx that takes requests from outside and passes some of them on |
| **Public CA** | An authority whose certificates every system accepts |
