# 0012: An agent that follows the control server

**Status:** accepted, 2026-12-31. Three answers were revised on the same day, [see below](#what-was-revised). **Feature:** `apps/agent`, `deploy/single-vps`

## Question
The control server hands out signed snapshots ([0006](0006-control-server.md)), and the agent only reads files. How does it ask, when does it stop, and what does it do with a new version? The [contract](../../contracts/device-sync/README.md) binds it.

## Compared

| When a question fails | For | Against |
|---|---|---|
| **Go on until the lease ends, and stop at once only after a refusal** in the server's own words | What the lease is for: an outage takes nothing away, a removal does | A removed device that is kept from the server goes on until its lease ends. The others refuse it earlier |
| Stop after any refusal, invalid answer or timeout | Simplest, and the fastest to forget a right | Each restart of the server ends every agent. The network is never more reliable than one computer |

| When the lease has ended | For | Against |
|---|---|---|
| **Stop the engine, keep the card, go on asking** | Nothing passes, and nothing leaks. It recovers by itself | A card that leads nowhere |
| End the program | Simple | The route goes with the card, and programs send packets for the virtual network out by the ordinary way, unencrypted |

| How to hear of changes | For | Against |
|---|---|---|
| **A full snapshot every five seconds** | Each answer renews the lease, so there is one timer. 12 questions a minute, and the server allows 256 | Up to five seconds late; one TLS handshake each time |
| A question that stays open (`after`), as the contract recommends | Half a second late, fewer handshakes | "Nothing new" does not renew the lease, so a second timer and a second question are needed |

| Using a new version | For | Against |
|---|---|---|
| **A new engine on the same card, if the version says something new for this device** | Never a mixture of old and new. If it cannot be built, the old rights are gone too. Changes about strangers interrupt nothing | After a change that does concern the device, new sessions with all its peers; open conversations are forgotten |
| A new engine for each version | The same, with one comparison less | Every device is interrupted whenever anybody joins |
| Change the engine in use, as the file watcher does | No interruption | The watcher keeps the old rules if the new ones are no good. Here that would keep a right that was taken away |

## Decision
The options in bold.

- **`connect` is the only command somebody needs.** It makes keys if there are none, prints the fingerprint, waits for the approval, waits for a server that cannot be reached, and then runs. `join` remains, to look without applying anything.
- **A device registers at each start.** A snapshot names only the path key. Registration also notices a tunnel key that was replaced.
- **A refusal is HTTP 403 with `not_registered`, `pending`, `rejected` or `removed`, or 409 with `other_tunnel_key`.** Any other 403 is an outage.
- **Only a signed answer to this very question counts**, and none older than the newest one seen, also if that one changed nothing here. The agent corrects its idea of the time once for each question, never the computer's clock. No question may take longer than 30 seconds, no snapshot be larger than 4 MiB, no other answer larger than 16 KiB.
- **The lease is counted from before the question**, with a clock that runs while the computer sleeps: `CLOCK_BOOTTIME` on Linux, `CLOCK_MONOTONIC` on macOS, `GetTickCount64` on Windows. The loop looks at it before each packet, so a question that hangs cannot keep an engine alive.
- **Nothing is stored.** After a start the server must answer first.
- **Private IPv4 networks only, and TLS everywhere**: a join line with `http://` or a relay without TLS is refused. The snapshot goes through the config parser, and the server cannot choose key files, listening addresses or forwarding.
- **Networks behind gateways are left out**, with their rules, until a person can allow them [on the device itself](0011-gateways-in-the-control-server.md).
- **`--probe` replaces the card by one that pings**, so that the same way through rules, encryption and relay can be tried without administrator rights.
- **UDP is sent without waiting.** On macOS two runs went silent after about ten seconds, because single sends took over 100 ms and held up the relay. A full socket now loses one packet instead.

**The server on one computer.** The control server listens on `127.0.0.1` behind nginx, which passes on exactly the two device pages. Devices check a public certificate (`public-ca`), because a proxy such as Cloudflare shows its own and changes it at will. Relay and STUN are reached directly: such a proxy carries only HTTP. The relay still takes its pairs from the command line, so `meshnet-admin` writes them after each change and restarts it if they differ.

## What was revised
**An outage is no refusal.** The first version ended the session after any refusal, invalid answer or timeout. We had thought of the safe side only. It contradicted the contract, which gives the device its rights *for the length of the lease*, and the reason why there is one: with five seconds between questions, an outage of a few seconds would have ended every agent, and with it every connection. In the [trial](../acceptance/managed-trio.md) the server was now stopped for 14 seconds. All three agents went on, and none of 52 pings from the Linux device was lost.

**A proxy's 403 is no refusal either.** The second version looked only at the status. But a proxy answers 403 too, for example to whoever it takes for a robot, and that would have ended every agent at once. Now the server's own word must be there.

**A new version is no reason to start again.** Each change raises the version for everybody, so at first each one rebuilt the engine on every device. Now the agent compares its own config before and after.

**An answer that we cannot use is no refusal.** The third version ended when the config parser refused a signed snapshot, and took the card with it. An independent test found a way there: a config file refuses a name in which somebody may have pasted a key, and a device name of 43 letters looks like one. So one approved newcomer could switch off every device it shared a rule with. Now such a name is replaced, and whatever else cannot be used stops the traffic but neither the agent nor the card. What programs send in the meantime is thrown away, so nothing old goes out later.

Two copies of the program with the first change reversed fail the tests: without the look at the lease, `after_the_lease_it_waits_and_goes_on_with_a_new_one`; without the end after a refusal, both tests that remove a device.

## What this does not solve
- **A refusal is not signed.** Whoever controls the proxy can forge the server's word and end an agent. They gain no access by that.
- **After a refusal, an error or Ctrl-C the card is gone**, and packets for the virtual network leave by the ordinary way.
- One new rule still interrupts all sessions of both devices, and a download in progress can hang.
- That clocks go on during sleep was not tried on real hardware.

To go back, stop `connect` and use `meshnet-agent run` with a config file. Neither the protocol nor the database has changed.

## Revisit if
Rules change often: then change the engine in place where a version only adds. More than a few dozen devices ask: then ask with `after`. Or a refusal gets a signature: then an unsigned one can count as an outage.
