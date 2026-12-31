# 08: TLS for the relay

> **Works on Linux and Windows in tests, and between simulated networks in the Linux lab.** Since the end of 2026 [three devices](10-managed-connections.md) have used it on a real server. It hides what the relay connection says, **not that two devices know each other**: see [what it does not hide](#what-tls-does-not-hide).

## 1. What problem does this solve?

When two devices cannot reach each other directly, a [relay](02-finding-a-path.md) passes their packets on. The packets themselves were always encrypted by the [tunnel](01-encrypted-tunnel.md). But each one travelled in an open envelope, with the name of the other device written on it.

So anyone on the way, such as the owner of a café's Wi-Fi, could see **which devices talk, when and how much**. Worse, they could take over a connection after its login: be "the laptop" as far as the relay knows, or play the relay for the laptop. They could not read your files, but they could throw your packets away.

TLS is the protection behind the lock in a browser's address bar. It answers two questions:

1. **Can others read or change this?** No, everything is encrypted.
2. **Who am I talking to?** This is the harder one. Encryption is worth nothing if the person at the other end is the attacker.

A browser answers the second question with a *certificate authority*: a company that confirms "this really is example.com". That needs a domain name. Our relay may have just an IP address, and we do not want to depend on a company.

## 2. How does it work?

The relay makes a **certificate** for itself: a public key with some data around it. Only the relay has the secret key that belongs to it. The config of every device holds the certificate's **fingerprint**, a short number computed from it. If one bit of the certificate were different, the fingerprint would be too.

```text
 laptop                          the way                          relay
 config: fingerprint fd44...     (Wi-Fi, provider)                certificate + secret key

   | ---- "hello, let us speak TLS" -------------------------------> |
   | <--- certificate, and a signature made with the secret key ---- |
   |                                                                 |
   |  1. is its fingerprint the one in my config?                    |
   |  2. was the signature made with the key of that certificate?    |
   |     both yes: go on.  Otherwise hang up, having said nothing    |
   |                                                                 |
   | ==== encrypted from here ====================================== |
   | <--- login: "prove who you are, sign this random number" ------ |
   | ---- my id, and my signature ---------------------------------> |
   | ==== packets for other devices ================================ |
```

So both ends prove who they are, one after the other. First the relay to the device, by TLS. Then the device to the relay, by the login that existed before.

### One real connection

This is situation 2 and then 4 of the demo below.

1. **The laptop connects.** Its config says `tls = ["sha256:..."]`. It greets the relay and gets the certificate.
2. **It compares.** The fingerprint matches, and the signature too. Only now does it send anything of its own.
3. **It logs in and pings the server.** Somebody on the way recorded 7,385 bytes of this connection. We searched them for both devices' ids, and found neither. Without TLS, the same search in the same place found them 46 times.
4. **Now the attacker does more than listen.** Its router sends the laptop to a program of its own, which plays the relay and shows a certificate of its own.
5. **The laptop hangs up.** The attacker's program got four attempts, no login, and 0 readable bytes. The laptop's log says why:

```text
[   10.01s] relay: still not connected to 203.0.113.1:8080: it shows a certificate that is not in `tls`. ...
```

### The classic mistake

A certificate is **public**. The relay shows it to everyone who asks, so an attacker can have a perfect copy, with the right fingerprint. What it cannot copy is the secret key.

Therefore the second question in the drawing matters as much as the first: *was the signature made with that key?* Many examples on the internet that compare fingerprints leave it out, and everything still seems to work. We have a test in which an attacker shows the genuine certificate without its key. It fails if someone ever removes that check.

### Three things a config can say

In the `relay` line, `tls` must be one of these:

| Value | Meaning |
|---|---|
| `["sha256:fd44..."]` | Exactly this certificate. **The normal choice.** The list may hold several |
| `"public-ca"` | The relay has a domain name and a certificate from a public authority, such as Let's Encrypt. The name and the dates are checked, as in a browser |
| `"none"` | No TLS. For experiments |

**Leaving it out is an error**, and the message says what to write. A device never falls back to an unprotected connection by itself: that would let an attacker switch TLS off just by disturbing it.

The relay is as strict. It wants `--tls <folder>` or `--no-tls` and does not start without one of them.

### A certificate without an end

Certificates usually expire. With a fingerprint, dates add nothing: the config already says "exactly this one". They would only make every device stop working on the same day, some years from now. So we ignore them, and a device whose clock is wrong can connect too.

### What TLS does not hide

- **The addresses.** Someone on the way sees that your computer talks to the relay's address, and when, and how much.
- **The ids in direct attempts.** Devices also try to reach each other [directly](02-finding-a-path.md), and those small test packets carry the sender's id in readable form. In the demo the laptop's id was in them 6 times. Whoever watches *both* devices can still see that they belong together.
- **Anything from the relay itself.** It must know who a packet is for. Whoever runs it sees which devices talk, but not what they say.

## 3. What did we choose, and what did we reject?

A self-made certificate, recognised by its fingerprint, using the rustls library: compared in [decision 0008](../../records/decisions/0008-relay-tls.md). Choices made while building:

- **Only TLS 1.3.** Both ends are ours, so nothing older is needed. It is not even compiled in.
- **No shortcuts for returning clients.** TLS can *resume* an earlier session, and then does not look at the certificate again. After a change of certificate, a device that knows only the old one would have gone on working until its next restart, and failed then. We switched that off: every connection is checked.
- **The device says what is wrong.** Before, a device that could not log in gave the same general hint for every reason. Now it names the reason. It does *not* show the fingerprint it saw, because during an attack that is the attacker's, and people would copy it into the config.
- **Every new reason is said, but not without limit.** A harmless reason, such as "connection refused", must not hide a serious one that follows. But whoever is on the way can choose how each attempt fails, and could fill the disk with our log. So 12 lines about the relay may follow each other, and after that there is one every 10 minutes at most. When it is over, the log still ends with what is true.
- **Half a pair stops the relay.** If only one of the two files is there, it does not make a new pair, which would lock out every device.

## 4. Try it yourself

### The demo

On Linux with Docker, in the repository folder. After the first build it takes about half a minute.

```sh
tests/network-lab/run.sh relay
```

It runs seven situations side by side. In each, the laptop's way to the relay leads through an attacker's router. The attacker is a small Python program that shares no code with MeshNet. Real output:

```text
=== 1. Without TLS, somebody listens
laptop pings server: 10 packets transmitted, 10 received, 0% packet loss, time 1859ms
the attacker recorded 5324 bytes of the connection to the relay.
ids in it: the laptop's 7 times, the server's 39 times
the laptop said: warning: the relay is used without TLS, as the config says. Anyone on the way sees
the laptop said: which devices talk and when, and can take over the connection.

=== 2. With TLS, the same listener
laptop pings server: 10 packets transmitted, 10 received, 0% packet loss, time 1805ms
the attacker recorded 7385 bytes of the connection to the relay.
ids in it: the laptop's 0 times, the server's 0 times
but outside that connection, in the laptop's attempts to reach the server directly,
the laptop's id was there 6 times, in 534 bytes of UDP

=== 3. Without TLS, the attacker plays the relay
the attacker, playing the relay: 1 connections accepted by the laptop, 0 refused.
read from the laptop: 898 bytes, with its id 4 times and the server's 5 times

=== 4. With TLS, the attacker plays the relay, with a certificate of its own
the laptop says:
[   10.01s] relay: still not connected to 203.0.113.1:8080: it shows a certificate that is not in
`tls`. Either it was given a new one, or something on the way pretends to be it. Compare with the
line that the server itself prints when it starts
the attacker, playing the relay: 0 connections accepted by the laptop, 4 refused.
read from the laptop: 0 bytes, with its id 0 times and the server's 0 times
the attacker's TLS library says: refused [SSL: TLSV1_ALERT_ACCESS_DENIED] tlsv1 alert access denied (_ssl.c:1000)

=== 5. The same, but the laptop was given the fingerprint of the attacker
the attacker, playing the relay: 1 connections accepted by the laptop, 0 refused.
read from the laptop: 898 bytes, with its id 4 times and the server's 5 times

=== 6. The relay gets a new certificate while it is in use
openssl, a program that is not ours, was shown the old certificate before and the new one after
laptop pings server: 25 packets transmitted, 25 received, 0% packet loss, time 4832ms
neither device lost its connection
restarted laptop, which knows both certificates: relay: connected
restarted server, which knows only the old one: relay: still not connected to 203.0.113.1:8080: it shows a certificate that is not in `tls`

=== 7. The relay stops, and later something else is at its address
everything the laptop said about the relay:
[    0.25s] relay: connected
[    0.51s] relay: connection lost, trying again
[   10.51s] relay: still not connected to 203.0.113.1:8080: cannot connect: Connection refused (os error 111)
[   12.76s] relay: still not connected to 203.0.113.1:8080: it shows a certificate that is not in `tls`. Either it was

RESULT: PASS
```

What to look for:

- **1 and 2** differ only in TLS. The search that finds nothing in 2 is the one that found 46 ids in 1, so it does work.
- **4 and 5** differ only in the fingerprint in the laptop's config. In 5 it is the attacker's, and the attacker reads everything that the relay would. So its program works, and **the fingerprint alone** stopped it in 4. The lesson: copy that line from the relay itself, over a way you trust. Even in 5 the attacker did not get the content of the pings; that is protected by the tunnel.
- **6** has a deliberate mistake. Nobody told the server about the new certificate. Nothing happens at first, because its connection stays open. It fails at its next start.
- **7** is about the log. The laptop first hears that nobody answers. When something with a foreign certificate appears at the same address, it says so at the next attempt.

### The tests

On Linux or Windows:

```sh
cargo test -p meshnet-tls -p meshnet-relay
```

Expect 42 passes on Linux: 11 for certificates and fingerprints, 15 for the relay, 9 for both together, 7 for the program `meshnet-relay` itself. Two are only for Linux, so 40 are left on Windows, and one of those is [known to fail](../README.md#what-is-open) there. One more is skipped because it is slow. It sends almost 18 million small messages over one connection, since a TLS key may only be used for about 17 million, and must then be replaced on the way:

```sh
cargo test --release -p meshnet-tls --test tls -- --ignored --nocapture
```

It printed `17825792 records in 17.617245s` on Windows and 7.3 seconds in the lab.

### What does it cost?

```sh
tests/network-lab/run.sh agent speed
```

It measures the relay with and without TLS by turns, 5 seconds each way, in a release build. From seven runs, on a computer that was also busy with other work:

| Relay | Speed, median of 28 | Lowest and highest | Processor time of the relay, for the same amount of data |
|---|---|---|---|
| with TLS | 1.0 Gbit/s | 0.3 to 1.5 | about 35% more |
| without TLS | 1.4 Gbit/s | 0.5 to 1.8 | |

So TLS cost about a quarter of the speed, on one fast computer (Intel i9-12900KS) where the "internet" is memory. Single measurements vary more than that. On a real relay the internet connection will usually be the limit, long before the processor.

### By hand

**Build the relay**, on Linux:

```bash
cargo build --release -p meshnet-relay
```

**Start it** (put your own address in place of `203.0.113.1`; how to allow devices is in the [agent's page](05-agent.md#5-two-machines-by-hand)):

```bash
./target/release/meshnet-relay --tls ~/meshnet-relay --listen 0.0.0.0:8080 --stun 203.0.113.1:3478 --name my-relay
```

The first time, it makes `tls.key` and `tls.crt` in that folder. After that it uses them. Every time, it prints the line for the devices:

```text
relay "my-relay" on tcp 0.0.0.0:8080 with TLS, STUN on udp 203.0.113.1:3478
the line for every device's config, below [connection]:
relay = { address = "PUBLIC-ADDRESS-OF-THIS-COMPUTER:8080", name = "my-relay", tls = ["sha256:fd441a2b168ebf806d8bafb8a41048f9d1ac4fc68fce9dd17117efbd0c1081c8"] }
```

**Make a backup of the folder.** Without it, a new relay means a new line in every config. `tls.key` is secret: whoever has it can play your relay.

**Change the certificate**, for example because the key may have been seen:

1. Make a new one, in another folder. Nothing changes yet.

   ```bash
   ./target/release/meshnet-relay new-certificate ~/meshnet-relay-next
   ```

   ```text
   tls = ["sha256:d272f24aa0a49835c1e9138f96682cb10d57cbfe81c3d9e725c2f6c1ab49b569"]
   Certificate and secret key written to /home/you/meshnet-relay-next. The line above is public, the key is not.
   ```

2. **Add** that fingerprint to the list in every device's config, beside the old one: `tls = ["sha256:fd44...", "sha256:d272..."]`. Restart the agents, as this setting is only read at the start.
3. Copy the new files over the old ones. The relay keeps running and nobody is disconnected.

   ```bash
   cp ~/meshnet-relay-next/* ~/meshnet-relay/
   ```

   The relay says `new connections now get the certificate sha256:d272...`. If something is wrong with the files, it says `the changed certificate is not used, the old one stays:` and the reason. Correct that before the next restart, because a relay does not start with broken files.
4. **Remove** the old fingerprint from the configs. Until you do, whoever has the old key can still play the relay.

| If the agent says `relay: still not connected to ...:` and then | It means |
|---|---|
| `it shows a certificate that is not in tls` | Wrong fingerprint in the config, a new certificate, or an attacker. Compare with what the relay itself prints |
| `it shows the right certificate but does not have the key for it` | Somebody pretends to be your relay |
| `it hung up when TLS began`, or `it does not speak TLS` | The relay may run with `--no-tls`, or another program listens there |
| `it does not answer like a relay without TLS` | The config says `"none"`, but the relay uses TLS |
| `no public authority confirms its certificate` | Only with `"public-ca"`: wrong name, expired, or a self-made certificate |
| `it refuses the login` | TLS is fine. The relay's `--name` or `--allow` does not match |
| `cannot connect` | What follows says why: the name was not found, or the relay is not running, or a firewall keeps it out. If the name has several addresses, each is listed with its own reason |
| `it does not answer in time` | Something accepts the connection and then says nothing: another program, or an overloaded relay |

[`meshnet diagnose`](09-status-and-diagnose.md) shows the same reason, with what to do about it.

**With a public authority**, let a program such as certbot get the certificate, and copy its `privkey.pem` to `tls.key` and its `fullchain.pem` to `tls.crt` after every renewal. In the configs write `tls = "public-ca"` and the relay's domain name as its address. **We have not tried this with a real certificate.**

## 5. What works, what doesn't, what is unproven

**Works:**

| Claim | How it was tested |
|---|---|
| With TLS, neither device's id is readable in the relay connection | Linux lab: a recording between the laptop and the relay, searched by a program that shares no code with ours and finds the ids without TLS |
| An attacker with another certificate gets no login, not even the request before it | Linux lab, and in memory on both systems with the real client |
| The right certificate without its key is refused | Test on both systems |
| No silent fallback: a device that expects TLS tells a plain relay nothing, one without TLS gets nowhere at a relay with TLS, and a config without `tls` is refused | Tests on both systems |
| Two fingerprints: either is accepted. An expired pinned certificate too | Tests on both systems |
| A changed certificate drops nobody and is used for new connections; a broken or mixed pair changes nothing. Also when nobody reads the relay's output any more | Tests on both systems, one with 16 clients that connect without pause; Linux lab, seen by `openssl` |
| The relay goes on while nobody reads its output, for example after Ctrl-S in its terminal. At most one report on traffic waits then, and 1,000 other messages; of later ones only the number is written | Test that starts the program with one worker thread, Linux. By hand on Linux: a stopped terminal, and a pipe on one processor. Before the repair, relay and STUN stood still for everybody |
| Someone who connects and says nothing delays nobody, and is thrown out after 5 seconds. The same if they stop in the middle of TLS or after it, or send one byte now and then. A device gives up on a silent relay just as fast, and tries again | Tests on both systems |
| A connection outlives its first TLS key | Slow test, both systems |
| `"public-ca"` refuses a wrong name, an expired and a self-made certificate | Tests with an authority of our own. Once by hand against two public websites: accepted, and refused under a wrong name |
| The program does not start without `--tls` or `--no-tls`, nor with both, and does what they say | Tests that start the program, both systems |
| The log names a new reason, and nobody outside can fill it with lines about the relay | Tests with a pretend clock: three ways of attacking for a whole day. Linux lab, situation 7 |
| The file with the secret key can be read by its owner only | Test on Linux |

To see that the tests notice something, we removed these checks from the code one at a time: the comparison of the fingerprint, the proof of the key, the error for a missing `tls`, the time limits, "this key belongs to this certificate", "both files must be there", the permissions of the key file, the relay's demand for one of its two options, and the limit on log lines. Each time a test failed. "No resumption" is different: it is switched off at both ends, and either one is enough. So a test fails only if both are removed.

**Does not work yet, or is not safe:**

- **On Windows the key file is not protected.** It gets the permissions of its folder.
- **The relay does not warn** if others can read an existing `tls.key`.
- **Changing a certificate needs a restart of every agent that uses a config file, twice.** Devices that [follow a control server](10-managed-connections.md) hear of new fingerprints by themselves. That has not been tried.
- **Someone who breaks the relay connection again and again** can still cause other lines in the agent's log: `path is` and `no path`, for each peer. Only the lines about the relay are limited.
- **Strangers can still fill the relay's 1,000 places** for 5 seconds at a time, and now each of them also costs it a little computing. There is no limit per address.
- **A recording made today could be read by a future quantum computer.** That is true of the tunnel inside as well.
- **The login is not tied to the TLS connection.** With a correct fingerprint nothing can stand in between, so this adds little. [Decision 0008](../../records/decisions/0008-relay-tls.md) explains it.

**Unproven:** a certificate from a real authority on our relay; proxies in companies that open TLS (a fingerprint should refuse them); many devices connecting at the same moment. No security expert has reviewed this.

## 6. Where is the code?

In reading order:

1. [`crates/tls/src/config.rs`](../../crates/tls/src/config.rs): the three things a config can say.
2. [`crates/tls/src/client.rs`](../../crates/tls/src/client.rs): **the heart.** `Pinned` holds the two questions from the drawing.
3. [`crates/tls/src/server.rs`](../../crates/tls/src/server.rs): making, checking and replacing the certificate.
4. [`crates/tls/tests/tls.rs`](../../crates/tls/tests/tls.rs) and [`apps/relay/tests/tls.rs`](../../apps/relay/tests/tls.rs): every attack in the table, tried. [`program.rs`](../../apps/relay/tests/program.rs) beside it starts the real program.
5. [`relay_log.rs`](../../apps/agent/src/relay_log.rs): what the agent says about the relay, and how often.
6. [`relay_client.rs`](../../crates/connectivity/src/relay_client.rs) and [`apps/relay/src/lib.rs`](../../apps/relay/src/lib.rs): `connect` and `login`, where TLS comes before anything else.
7. [`apps/relay/lab/attacker.py`](../../apps/relay/lab/attacker.py): the attacker.

The crate knows nothing about relays. The [control server](06-control-server.md) uses it too.

## 7. Words to know

| Word | Meaning |
|---|---|
| **TLS** | The usual way to protect a connection on the internet. The S in HTTPS |
| **Certificate** | A public key with some data around it, such as a name and dates |
| **Certificate authority (CA)** | An organisation that confirms whose certificate it is |
| **Self-signed** | A certificate confirmed only by its own key. Worthless to a stranger, fine for someone who knows its fingerprint |
| **Fingerprint, SHA-256** | A number of fixed length computed from any data. Nobody can make other data with the same number |
| **Pinning** | Accepting exactly one known certificate instead of asking an authority |
| **Signature** | A proof that somebody has a secret key, without showing the key |
| **Handshake** | The first messages of a connection, in which both agree on keys |
| **Man in the middle** | An attacker who sits between two parties and plays each of them to the other |
| **Id, path id** | A device's name on the relay: the public half of its path key |
| **Key rotation** | Replacing a key by a new one, without a moment in which nothing works |
| **Resumption** | Continuing an earlier TLS session without checking the certificate again. Switched off here |
