# MeshNet

A self-hosted mesh VPN, written in Rust and built from the ground up to learn how the technology works. [中文说明](docs/guide/1-项目概览.md)

Remote computers reach each other as if they shared one private network. They connect directly when they can, and through a relay that you run yourself when they cannot. Every packet is encrypted and checked against explicit access rules.

> **Not audited. Do not use it to protect anything real.** Version 1.0 of the plan is done: Windows, macOS and Linux devices join a network through a server on the internet and reach each other. So far all of them stood in one home network; different home routers were only simulated. [Everything else that is missing or unproven](docs/dev/limits.md).

## What it does

- **Create a network in a browser, paste one key on each device.** Or approve each device by its fingerprint.
- **Accounts by invitation only.** Each one makes its own networks and sees no others.
- **Rules by device, protocol and port.** Nothing is allowed until a rule says so. A right that is taken away stops within seconds, in the middle of a download too.
- **Direct or relayed, without a break.** STUN and UDP hole punching, with a fallback to the relay and back.
- **A service that starts with the computer**, an app for Windows and macOS, and the command `meshnet` with `status`, `peers` and `diagnose`.
- **Goes on without the server** for as long as its last answer is valid, 24 hours by default.
- **Subnet gateway on Linux**, for machines that cannot run MeshNet, so far with config files only.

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
  +-------+--+-------+                                +-------+--+-------+
          |  |             +------------------+               |  |
          |  +-------------|  relay  +  STUN  |---------------|--+
          |    fallback    +------------------+   fallback    |
          |                +------------------+               |
          +----------------|  control server  |---------------+
             who is there, +------------------+  signed answers
             who may do what
```

- **The receiver decides.** Each device checks incoming packets against its own copy of the rules, so a compromised sender cannot grant itself access.
- **Identity is a key, not an address.** The tunnel is WireGuard, through [boringtun](https://github.com/cloudflare/boringtun).
- **The relay cannot read traffic**, and the control server never carries any. The relay does see which devices communicate.

## Getting started

You need a recent stable [Rust toolchain](https://rustup.rs/) and a C compiler (on Ubuntu: `sudo apt install build-essential`).

```sh
git clone https://github.com/liazylee/ZeroNet.git
cd ZeroNet
cargo test --workspace --no-fail-fast               # two tests are known to fail on Windows
cargo run -p meshnet-engine --example decisions     # who stops which packet, and why
cargo run -p meshnet-policy --example site_access   # a laptop reaches one machine at a factory
```

None of these changes a setting of your system. With Linux and Docker, `tests/network-lab/run.sh` runs complete devices behind simulated routers.

## Documentation

| For | Where |
|---|---|
| People who use or run it, or want to learn how it works (Chinese) | [Overview](docs/guide/1-项目概览.md), [manual](docs/guide/2-使用手册.md), [server](docs/guide/3-服务器手册.md), [how it works](docs/guide/4-工作原理.md), [roadmap](docs/guide/5-待办与路线图.md) |
| People who work on the code (English) | [Architecture](docs/dev/architecture.md), [decisions](docs/dev/decisions.md), [limits](docs/dev/limits.md), [testing](docs/dev/testing.md), [contracts](contracts/) |

## License

[MIT](LICENSE)
