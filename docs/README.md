# MeshNet docs

MeshNet is a learning project: build a mesh VPN to understand the technology and find out what can and cannot be done today.

| Folder | Meaning |
|---|---|
| `docs/features/` | **Built.** One page per finished feature. Start here. |
| `docs/TODO/` | **Designed, not built.** The original plan (Chinese). |
| `docs/source/` | The original PRD, never edited. |
| `records/decisions/` | Which approaches were compared before building, and why one won. |

## Built so far

| # | Feature | What exists |
|---|---|---|
| 1 | [Encrypted tunnel](features/01-encrypted-tunnel.md) | Library on Windows and Linux; live demo on Linux only |
| 2 | [Finding a path](features/02-finding-a-path.md) | Direct connection with relay fallback; live demo with simulated routers on Linux |
| 3 | [Addresses and access rules](features/03-addresses-and-access.md) | Decision logic on Windows and Linux; access rules are applied by the engine |
| 4 | [The engine](features/04-engine.md) | Joins identity, access rules and tunnel; tested in memory on Windows and Linux |
| 5 | [The agent](features/05-agent.md) | The first program you can run; works in the Linux lab, its network card is untested on Windows |
| 6 | [The control server](features/06-control-server.md) | Knows who is in the network; runs on Windows and Linux, but only an example program talks to it so far |
| 7 | [The subnet gateway](features/07-subnet-gateway.md) | Reaches machines that cannot run MeshNet, through a Linux gateway; works in the Linux lab |
| 8 | [TLS for the relay](features/08-relay-tls.md) | TLS 1.3 with a self-made certificate that every device knows; tested on Windows and Linux, attacked in the Linux lab |
| 9 | [Asking the running agent](features/09-status-and-diagnose.md) | `meshnet status`, `peers`, `diagnose`, and a warning about networks with the same addresses; works in the Linux lab, a real agent on Windows is untested |

## What is open

The next step is to let the agent use the control server. Until then configs are still copied by hand. It needs, in this order:

1. TLS for the control server. The certificate code of the relay (`crates/tls`) was made for both.
2. Networks behind a gateway in the server's rules and snapshots. It refuses them so far.
3. An agent that registers, asks for its snapshot instead of reading a file, and stops when the lease has ended.
4. A relay that hears from the server who may talk to whom, instead of a fixed list.

Smaller things, each explained on its page:

| Open | Page |
|---|---|
| UDP answers over 1252 bytes from a machine behind a gateway are lost. This matters for cameras | [07](features/07-subnet-gateway.md) |
| Direct test messages show the sender's path id to anybody on the way | [08](features/08-relay-tls.md) |
| Somebody who keeps breaking a connection can fill the agent's log with `path is` and `no path` lines | [08](features/08-relay-tls.md) |
| If the clocks of two devices were both set back, an attacker with recordings can keep them apart | [04](features/04-engine.md) |
| No real network card yet on Windows, none at all on macOS; nothing tried on the real internet | [05](features/05-agent.md) |
| No system service, no installer, no web page | [plan](TODO/12-开发顺序与验证计划.md) |

One test has an unexplained failure in its past: `an_edited_file_takes_access_away_and_a_broken_one_changes_nothing` in `apps/agent` failed 12 times in one series of 1,500 runs under load ("no packet arrived"), and never in more than 4,000 runs since. If you see it, keep the output.

## Every feature page answers

1. **What problem does this solve?** Plain language, no assumed networking knowledge.
2. **How does it work?** A diagram and a walk through one real packet or request.
3. **What did we choose, and what did we reject?** With a link to the decision record.
4. **Try it yourself.** Exact commands and the output to expect.
5. **What works, what doesn't, what is unproven.** Each claim says how it was tested.
6. **Where is the code?** The few files worth reading, in reading order.
7. **Words to know.** Short glossary.

A feature is finished only when its page is, and its commands have been run as written.

## The test lab

`MeshNetLab` is an Ubuntu system in WSL2 where we can be root, create virtual network cards, and simulate routers with network namespaces. From PowerShell: `wsl -d MeshNetLab -u root`. The repository is at `/mnt/c/Users/ADMIN/Documents/jobs/MeshNet`; Rust is in `/root/.cargo/bin`.

Traps we found:
- A simulated router must **drop** uninvited incoming packets in its `input` chain, or hole punching fails for a reason real routers don't have.
- This kernel has no `netem`. Packet loss can be made with an nft rule (`numgen random mod 100 < 5 drop`); delay must be injected in our own test code.
- The clock in WSL can jump. We measured 12.5 seconds ahead for a tenth of a second, every five seconds. Measure time with `/proc/uptime`, not the time of day, and suspect the clock when a test fails once in fifty runs.
- Network namespaces do not separate processes: `pkill` in one also hits programs in the others.

## Running everything on another computer

**Tests**, on Linux, macOS or Windows, with a stable [Rust](https://rustup.rs) and a C compiler:

```sh
cargo test --workspace
cargo test --release --workspace -- --ignored   # the slow ones, about four minutes
```

**Demos**, only on Linux and only as root, best in a virtual machine. They create network namespaces and remove them again. Root itself needs Rust. On Ubuntu 24.04:

```sh
apt install build-essential nftables iproute2 iputils-ping tcpdump conntrack iperf3 curl openssl python3 python3-cryptography
for demo in crates/tunnel crates/connectivity crates/gateway apps/relay apps/agent apps/control apps/cli; do
    bash $demo/lab/demo.sh || echo "FAILED: $demo"
done
```

On macOS nothing has ever been run. The compiler accepts everything for Apple Silicon. `meshnet-agent run` says that it is not supported there.

## The original plan

The tag `planning-v0.1` marks the first version of the plan. `docs/source/PRD-v1.0.md` is a byte-for-byte copy of the PRD as received; its SHA-256 is `c6a40b3e860bf60d995cf39e92b6bda4e7890eb46353fbd71226008d66ece774`. Change the design in `docs/TODO/`, never the original.
