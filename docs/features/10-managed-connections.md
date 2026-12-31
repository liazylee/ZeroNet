# 10. Joining a managed network

## What this solves

An admin can grant two devices access without copying peer lists and rules to them. Each device keeps its own keys. The admin still supplies the relay with a list of permitted pairs.

## What happens to a ping

```text
 local keys -> register -> admin compares fingerprint -> approval
     |                                                   |
     +-------- signed request -> signed device snapshot <-+
                                  |
 system card or probe -> rules -> encrypted tunnel -> direct UDP or TLS relay
                                                           |
 destination card <- receiver's rules <- decrypted packet -+
```

Take a laptop pinging a Linux machine. The laptop uses its two existing keys to register. The admin compares the fingerprint with the one on the laptop, approves it and grants ping access. The laptop verifies the server signature on the exact reply bytes, checks the device and the request number, then builds its engine in memory. The receiver checks the packet against its own rules before handing it to Linux. An encrypted reply travels back. Both ends try direct UDP while the relay carries traffic.

## Decisions

[Decision 0012](../../records/decisions/0012-managed-connections.md) explains why an agent asks every five seconds, how a new version takes effect and why managed connections omit gateway networks. [The device contract](../../contracts/device-sync/README.md) defines the signed messages.

## Try it

With the project's dependencies already downloaded, run this from the repository root.

```sh
cargo test --locked --offline -p meshnet-agent --test join
```

Expect three passes. A temporary TLS server approves a device, renames it and grants a rule. The test starts the actual agent, removes the rule, waits for zero rules and removes the device. It expects HTTP 403 and exit code 1. No system card is needed.

For three computers use the [operator guide in Chinese](../../ops/runbooks/three-nodes.md). The commands use the folder created by `meshnet-agent keygen`.

| Command | Result |
|---|---|
| `join <folder> <join-line> <name>` | Request approval or show a verified preview. No configuration is stored |
| `connect <folder> <join-line> <name>` | Request approval or run the network until stopped |
| `connect <folder> <join-line> <name> --probe` | Send and answer ICMP echo packets inside the real tunnel without changing the host's network |

Both commands require HTTPS. A pending application prints the local fingerprint and exits with 3. Repeat after approval. Success returns 0, invalid usage 2 and errors 1. A removed device cannot rejoin with those keys.

## Limits and evidence

The [three-device trial](../../records/acceptance/managed-trio.md) used a real Linux TUN and probe mode on Windows and Apple Silicon. Only Linux applications used a system route. No background service, automatic relay provisioning, local status socket for `connect`, offline cache, gateway forwarding or protection against ordinary routing after exit. Prefer a disposable network. A policy change can interrupt traffic during the new handshake. Host firewalls still apply.

## Code

1. [Signed requests and replies](../../apps/agent/src/control.rs) and [session management](../../apps/agent/src/control/managed.rs).
2. [Packet loop and lease checks](../../apps/agent/src/agent.rs), [system card](../../apps/agent/src/card.rs) and [probe card](../../apps/agent/src/probe_card.rs).
3. [Admin commands](../../ops/mesh_admin.py) and [real server test](../../apps/agent/tests/join.rs).

## Words to know

The **join line** identifies the server and how to recognise it. A **fingerprint** identifies the device's two public keys together. A **snapshot** is the server's signed description of one device's permissions. Its **lease** limits how long the device can use the description. A **probe** here is a ping sent by the agent itself.
