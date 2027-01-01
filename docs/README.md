# MeshNet docs

MeshNet is a learning project: build a mesh VPN to understand the technology and find out what can and cannot be done today.

| Folder | Meaning |
|---|---|
| `docs/features/` | **Built.** One page per finished feature. Start here. |
| `docs/TODO/` | **Designed, not built.** The original plan (Chinese). |
| `docs/source/` | The original PRD, never edited. |
| `records/decisions/` | Which approaches were compared before building, and why one won. |
| `records/acceptance/` | What was measured on real devices (Chinese). |
| `ops/runbooks/` | Step by step for whoever runs a network (Chinese). |

## Built so far

| # | Feature | What exists |
|---|---|---|
| 1 | [Encrypted tunnel](features/01-encrypted-tunnel.md) | Library on Windows and Linux; live demo on Linux only |
| 2 | [Finding a path](features/02-finding-a-path.md) | Direct connection with relay fallback; live demo with simulated routers on Linux |
| 3 | [Addresses and access rules](features/03-addresses-and-access.md) | Decision logic on Windows and Linux; access rules are applied by the engine |
| 4 | [The engine](features/04-engine.md) | Joins identity, access rules and tunnel; tested in memory on Windows and Linux |
| 5 | [The agent](features/05-agent.md) | The program on each device; works in the Linux lab, and with a real network card on Linux, macOS and Windows |
| 6 | [The control server](features/06-control-server.md) | Knows who is in the network, also behind gateways, and is protected by TLS; runs on Linux, also on a real server (on Windows only its tests have run) |
| 7 | [The subnet gateway](features/07-subnet-gateway.md) | Reaches machines that cannot run MeshNet, through a Linux gateway; works in the Linux lab |
| 8 | [TLS for the relay](features/08-relay-tls.md) | TLS 1.3 with a self-made certificate that every device knows; tested on Windows and Linux, attacked in the Linux lab |
| 9 | [Asking the running agent](features/09-status-and-diagnose.md) | `meshnet status`, `peers`, `diagnose`, and a warning about networks with the same addresses; on Linux, macOS and Windows |
| 10 | [Joining a managed network](features/10-managed-connections.md) | One command, an approval, and rights that change while the device runs; tried with three devices through a public domain |
| 11 | [The admin's web page](features/11-admin-page.md) | Create networks, approve devices and set their rights in a browser; several networks on one server; used on a real server, at a public domain |
| 12 | [Spaces with a key](features/12-spaces.md) | A network that a device enters with one key, without waiting for the admin; used on a real server |
| 13 | [The service and its commands](features/13-service-and-commands.md) | A service that starts with the computer, and `meshnet join`, `use`, `leave`, `pause`; installed and tried on throw-away computers with Windows Server, macOS and Ubuntu |
| 14 | [The app and the installers](features/14-desktop-app.md) | A window for Windows and macOS that shows how this computer is and does what the commands do, and installers to double-click; tried on the same computers |

## What is open

Three devices, installed as services and with real network cards, reach each other in a [space](features/12-spaces.md) that an admin runs on [a web page](features/11-admin-page.md). What is missing, in this order:

1. **The new installers on the owner's Windows and Mac**, **a restart of Windows**, and **devices in different places**. All three were in one home network. The owner has [some questions](TODO/17-三端组网待确认.md) to answer.
2. **Installers with a publisher that Windows and macOS know.** They warn before they open ours. Signing needs a paid certificate and an account with Apple.
3. **Networks behind gateways for managed devices.** The [contract](../contracts/device-sync/README.md#networks-behind-a-gateway) asks for things that the agent does not do yet: a permission on the gateway itself, leaving out single networks instead of refusing everything, and adding new routes before it takes old ones away. Until then such networks need [config files](features/07-subnet-gateway.md).
4. **A relay on another computer than the control server.** It reads its list of pairs from a file, so today both must be on one.

Smaller things, each explained on its page:

| Open | Page |
|---|---|
| UDP answers over 1252 bytes from a machine behind a gateway are lost. This matters for cameras | [07](features/07-subnet-gateway.md) |
| Direct test messages show the sender's path id to anybody on the way | [08](features/08-relay-tls.md) |
| Somebody who keeps breaking a connection can fill the agent's log with `path is` and `no path` lines, about nine times faster if there is no relay | [08](features/08-relay-tls.md) |
| The relay's log grows by about 100 MB a day for 40 connected pairs, also when nobody uses them | [02](features/02-finding-a-path.md) |
| On IPv6 paths with small packets, full packets can still be lost while the path counts as good | [02](features/02-finding-a-path.md) |
| `meshnet status` and `diagnose` do not show that another program closed the way into the virtual card. Only the log does | [05](features/05-agent.md) |
| Strangers can take all places of the control server for up to 15 seconds at a time, again and again. One member can take a quarter of them | [06](features/06-control-server.md) |
| An `unreachable` or `blackhole` route in the table `default` keeps the way to a published network closed, though the kernel would ask it last | [07](features/07-subnet-gateway.md) |
| If the clocks of two devices were both set back, an attacker with recordings can keep them apart | [04](features/04-engine.md) |
| A refusal of the control server is not signed. Whoever controls the proxy in front of it can end managed agents | [10](features/10-managed-connections.md) |
| An old backup of the control server is not noticed by the server, because our agent does not name the version it has. The agents notice and refuse it | [11](features/11-admin-page.md) |
| There is one token for everybody and everything on the admin's page. Whoever could change the page on its way, such as a proxy that ends TLS, could steal it | [11](features/11-admin-page.md) |
| The Linux package needs glibc 2.39, as in Ubuntu 24.04 or Debian 13 | [13](features/13-service-and-commands.md) |
| If the service on Windows has crashed within the minute before an upgrade, Windows may start it again while its files are being replaced. Only read, never seen | [14](features/14-desktop-app.md) |
| `meshnet-agent connect` in a terminal writes two lines every 35 seconds while the server is silent. The service does not | [10](features/10-managed-connections.md) |

**On Windows two tests always fail**, seen when everything ran there again on 2026-12-31. Both pass on Linux. Both are about somebody who does not read, and expect the system to hold back whoever writes. Windows probably takes more into its own memory than they assume; we have not looked closer.

- `whoever_never_reads_the_answer_loses_the_place` in `apps/control`: the server is done with 50 MB that nobody read.
- `it_serves_everybody_while_nobody_reads_its_output` in `apps/relay`: "they were all kept", so more than three reports arrive.

Two tests have an unexplained failure in their past. `approvals_at_the_same_time_never_share_an_address` in `crates/storage` failed four times within a minute, on Linux, while this computer compiled in six places and ran all tests on Windows too. The output was not kept. It passed 384 times since, also with a busy disk. And `an_edited_file_takes_access_away_and_a_broken_one_changes_nothing` in `apps/agent` failed 12 times in one series of 1,500 runs under load ("no packet arrived"), and never in more than 4,000 runs since. If you see one of them, keep the output.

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

The demos create virtual network cards and simulate routers with network namespaces, which needs root. `tests/network-lab/run.sh` gives them that without touching your computer: each runs in a Docker container of its own, without a network and with the repository read-only.

```sh
tests/network-lab/run.sh                 # all seven, side by side, about a minute after the first build
tests/network-lab/run.sh agent outage    # one of them, with its option
tests/network-lab/run.sh shell           # a root shell in the lab
```

You need Linux, a Rust toolchain from [rustup](https://rustup.rs) and [Docker](https://docs.docker.com/engine/install/). After a fresh installation, `sudo usermod -aG docker $USER` and a new login let you use it. Whoever may use Docker is as powerful as root. The kernel is your own; it loads modules such as `nf_tables`, or WireGuard for `tunnel kernel`, when a demo asks for them.

What is built stays in a Docker volume, 1 to 3 GB for each copy of the repository, also after a git worktree is deleted. This removes the one of the copy you are in, and without the last part of the filter those of all copies:

```sh
docker volume ls -q --filter "label=meshnet-lab=$PWD" | xargs -r docker volume rm
```

Without Docker, for example in a virtual machine, root can run the scripts directly. Root itself needs Rust then, and on Ubuntu 24.04 the packages that `tests/network-lab/Dockerfile` lists: `bash apps/agent/lab/demo.sh`. They build into `/root/meshnet-target`, which stays until you delete it.

Until the end of 2026 the lab was an Ubuntu in WSL2 with kernel 5.15, and the outputs on the feature pages are from there unless they say otherwise.

Traps we found:
- A new network namespace starts with the IPv4 settings of the **computer**, not with the kernel's defaults. Where Docker runs, forwarding is on, so every simulated laptop is a router. Our demos switch it off first. WSL hid this.
- A simulated router must **drop** uninvited incoming packets in its `input` chain, or hole punching fails for a reason real routers don't have.
- The WSL kernel has no `netem`, so packet loss is made with an nft rule (`numgen random mod 100 < 5 drop`), and delay is injected in our own test code.
- The clock in WSL can jump. We measured 12.5 seconds ahead for a tenth of a second, every five seconds. Measure time with `/proc/uptime`, not the time of day, and suspect the clock when a test fails once in fifty runs.
- Network namespaces do not separate processes: `pkill` in one also hits programs in the others.
- Two fixed durations that should overlap will one day not, on a busy computer. Let one end the other.
- The demos are about time. `control` and `control stress` each failed once while two full test runs and four compilers worked beside them, and passed four times since, also with the compilers alone. If a demo fails on a busy computer, run it again by itself first.

## Running the tests

On Linux, macOS or Windows, with a stable [Rust](https://rustup.rs) and a C compiler:

```sh
cargo test --workspace
cargo test --release --workspace -- --ignored   # the slow ones, about four minutes
```

On macOS only a part has run, on one Mac with Apple Silicon: the tests of the agent, the engine, the path finder and `control-domain`, and the agent itself with `connect`. The other tests, and `meshnet-agent run` with a config file, have never been tried there.

## The original plan

The tag `planning-v0.1` marks the first version of the plan. `docs/source/PRD-v1.0.md` is a byte-for-byte copy of the PRD as received; its SHA-256 is `c6a40b3e860bf60d995cf39e92b6bda4e7890eb46353fbd71226008d66ece774`. Change the design in `docs/TODO/`, never the original.
