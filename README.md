# MeshNet

A self-hosted mesh VPN, written in Rust and built from the ground up to learn how the technology works.

MeshNet aims to let remote computers reach each other as if they shared one private network. Devices connect directly when they can and fall back to a relay you run yourself when they cannot. Every packet is encrypted and checked against explicit access rules.

> **Status: work in progress.** On 2026-12-31 a Windows, a macOS and a Linux device [joined one network](docs/features/10-managed-connections.md) through a server on the internet and reached each other, directly and over the relay, each with a real network card. The network is run from [a web page](docs/features/11-admin-page.md). All three were in one home network. The code has not had a security audit. Do not use it to protect anything real.

## What is built

| Feature | What it does | State |
|---|---|---|
| [Encrypted tunnel](docs/features/01-encrypted-tunnel.md) | WireGuard tunnels to many peers, using [boringtun](https://github.com/cloudflare/boringtun) | Library; live demo on Linux |
| [Finding a path](docs/features/02-finding-a-path.md) | STUN, UDP hole punching, and automatic fallback to a relay | Library and relay server; live demo on Linux with simulated routers |
| [Addresses and access rules](docs/features/03-addresses-and-access.md) | Virtual address assignment, route conflict detection, default-deny firewall | Library |
| [Engine](docs/features/04-engine.md) | Joins identity, access rules and tunnel, so no packet skips a check | Library, tested in memory |
| [Agent](docs/features/05-agent.md) | The program that runs on each device: virtual network card, engine and path finder together | Works in the Linux lab, and with a real network card on Linux, macOS and Windows |
| [Control server](docs/features/06-control-server.md) | One place that knows who is in each network: approval, addresses, rules, signed snapshots, audit log | Works on Linux, also on a real server behind nginx; on Windows only its automatic tests have run, and one of them fails |
| [TLS for the relay](docs/features/08-relay-tls.md) | Protects the connection to the relay; devices recognise their relay by its certificate's fingerprint | Works in tests on Windows and Linux, and in the Linux lab |
| [Subnet gateway](docs/features/07-subnet-gateway.md) | Reaches one service on a machine that cannot run MeshNet, through a Linux computer beside it | Works in the Linux lab; on Windows only in-memory tests have run |
| [Status and diagnosis](docs/features/09-status-and-diagnose.md) | `meshnet status`, `peers` and `diagnose` ask the running agent; it warns when another network uses the same addresses | Works on Linux, macOS and Windows, without administrator rights |
| [Joining a managed network](docs/features/10-managed-connections.md) | One command joins a device; the admin approves it and decides what it may reach, also while it runs | Tried with three devices through a public domain, installed as services. Not yet: devices in different places |
| [Admin page](docs/features/11-admin-page.md) | Create spaces, approve devices and set their rights in a browser | Works on a real server at a public domain |
| [Spaces with a key](docs/features/12-spaces.md) | A space is a network of its own. Whoever has its key enters at once | Works on a real server |
| [Service and commands](docs/features/13-service-and-commands.md) | Connects when the computer starts, without a window or a login. `meshnet join <key>` enters a space, and several can be remembered | Installed, upgraded and removed on throw-away computers with Windows Server, macOS and Ubuntu |
| [App and installers](docs/features/14-desktop-app.md) | A window for Windows and macOS that needs no commands, and installers to double-click | Tried on the same computers. Not signed by a known publisher, so both systems warn |

Next: devices behind different home routers. Planned: networks behind gateways for managed devices.

## How it fits together

```text
        Device A                                            Device B
  +------------------+                                +------------------+
  | virtual card     |                                | virtual card     |
  |       |          |                                |       |          |
  | engine           |                                | engine           |
  |  rules + tunnel  |                                |  rules + tunnel  |
  |       |          |                                |       |          |
  | path finder      |======= direct (UDP) ===========| path finder      |
  +-------+----------+                                +-------+----------+
          |                +------------------+               |
          +----------------|  relay  +  STUN  |---------------+
             fallback      +------------------+    fallback
```

- **The receiver decides.** Each device checks incoming packets against its own copy of the rules, so a compromised sender cannot grant itself access.
- **Identity is a key, not an address.** A device can change networks without changing who it is.
- **The relay cannot read traffic.** It only forwards encrypted packets between pairs it has been told to allow. It can see which devices communicate.
- **A device knows its relay by a fingerprint.** The connection to it is protected by TLS, without a domain name or a certificate authority.

## Getting started

You need a recent stable [Rust toolchain](https://rustup.rs/) with support for the 2024 edition, and a C compiler (on Ubuntu: `sudo apt install build-essential`).

```sh
git clone https://github.com/liazylee/ZeroNet.git
cd ZeroNet
cargo test --workspace
```

See the engine allow and refuse packets between three simulated devices:

```sh
cargo run -p meshnet-engine --example decisions
```

Let two devices join a network on your own computer, with an admin who approves them [on a web page](docs/features/11-admin-page.md#4-try-it-yourself): four terminals and a browser, no special rights. For real computers there is an [operator's guide](ops/runbooks/three-nodes.md), in Chinese.

Follow a laptop reaching one machine on a factory network:

```sh
cargo run -p meshnet-policy --example site_access
```

None of these changes a setting of your system. The live demos, including three complete devices behind simulated routers, need Linux and Docker: `tests/network-lab/run.sh` runs them all. Each [feature page](docs/features/) gives the commands and expected output.

## Project layout

| Path | Contents |
|---|---|
| `crates/tunnel` | Encrypted tunnel |
| `crates/tls` | TLS for our own servers, relay and control server: certificates and their fingerprints |
| `crates/connectivity` | STUN, path probing, relay client |
| `crates/ipam` | Address pool and route conflict detection |
| `crates/policy` | Access rules and stateful firewall |
| `crates/engine` | Applies identity and rules to every packet |
| `crates/gateway` | Lets a Linux computer forward into its local network, and puts everything back |
| `crates/telemetry` | What a running agent says about itself, and the local connection to ask it |
| `crates/control-domain` | What the control server and a device say to each other, and how each checks it |
| `crates/storage` | The control server's database |
| `apps/relay` | Relay and STUN server |
| `apps/agent` | The program that runs on each device |
| `apps/cli` | The command `meshnet`, which asks the agent how things are, and tells it which space to be in |
| `apps/control` | Control server |
| `apps/desktop` | The window for Windows and macOS: shows how this computer is, joins, leaves and pauses |
| `apps/web-admin` | The admin's web page, which is a part of the control server |
| `contracts/` | The control server's interfaces and the agent's status, for other programs |
| `db/migrations/` | The form of the control server's database, and the rules that always hold |
| `deploy/single-vps/` | Control server and relay as services on one computer, behind nginx |
| `ops/` | The admin's command, and the operator's guide |
| `packaging/` | Installers for the agent |
| `tests/network-lab/` | Runs the live demos in containers, without root |
| `docs/` | Feature guides and the original design |
| `records/decisions/` | Options compared before building, and why one was chosen |
| `records/acceptance/` | What was measured on real devices |

Directories holding only a `.gitkeep` are reserved for planned work.

## Documentation

- [Documentation index](docs/README.md): start here.
- [Feature guides](docs/features/): how each part works, how to try it, and what is still unproven. No networking background needed.
- [Decision records](records/decisions/): the alternatives considered.
- [Original design](docs/TODO/) and [requirements](docs/source/PRD-v1.0.md), in Chinese. These describe the full plan, much of which is not built.

## License

[MIT](LICENSE)
