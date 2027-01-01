# Testing

## Commands

```sh
cargo fmt --check && cargo clippy --workspace --all-targets
cargo test --workspace --no-fail-fast           # Linux, Windows, parts on macOS
cargo test --release --workspace -- --ignored   # the slow ones, about four minutes
```

| Area | Command | Needs |
|---|---|---|
| Live demos, real packets between simulated routers | `tests/network-lab/run.sh [tunnel\|connectivity\|gateway\|relay\|agent\|control\|cli]` | Linux, Docker |
| Their longer forms | `... tunnel kernel`, `agent outage`, `agent speed`, `gateway restarts`, `control stress`, `cli idle` | the same |
| nginx and the server as installed | `sudo bash deploy/single-vps/lab/check.sh target/debug` (43 lines `ok`) | Linux, root, nginx, Python 3 |
| The admin's page in Chrome, the app with the real service | [`tests/e2e`](../../tests/e2e/README.md) | Node.js, Chrome; the app only on Windows |
| Accounts, without a browser | `cargo test -p meshnet-control --test accounts`, `cargo test -p meshnet-storage --test accounts` | nothing special |
| The app's window with a played service | `cargo test -p meshnet-desktop --test window` (twelve lines `ok`) | Windows or macOS. `MESHNET_PICTURES=<folder>` saves pictures on Windows |
| Installers without rights | `packaging/{linux/test.sh,macos/test.sh,windows/test.ps1}` | that system |
| The Linux package on 20 systems, with their own kernels | [`tests/platform/linux/run.sh`](../../tests/platform/linux/README.md) | Docker, KVM |
| Installers for real | [`tests/install`](../../tests/install/README.md), on GitHub, only when started by hand (Actions > installers > Run workflow) | throw-away computers |
| A network on one computer, by hand | [recipe](../guide/4-工作原理.md#自己动手试) | nothing special |

Run `cargo test -p meshnet-agent -p meshnet-telemetry` once as root on Linux: some tests become an ordinary user or make a real card in a network of their own, and only say so otherwise. Several tests read `contracts/local-ipc/README.md`: its first two `json` examples must stay valid.

## Known failures

**On Windows two tests always fail.** Without `--no-fail-fast`, cargo stops at the first one and never runs the packages after it. Both pass on Linux. Both expect the system to hold back a writer whom nobody reads, and Windows buffers more.
- `whoever_never_reads_the_answer_loses_the_place` in `apps/control`
- `it_serves_everybody_while_nobody_reads_its_output` in `apps/relay`

**Three have an unexplained failure in their past**, all under heavy load. If you see one, keep the output.
- `a_conversation_survives_exactly_the_reloads_that_permit_it` in `crates/engine`: 6 of 240 on a busy computer, 20 of 240 with the release before.
- `approvals_at_the_same_time_never_share_an_address` in `crates/storage`: four times within a minute, never in 384 runs since.
- `an_edited_file_takes_access_away_and_a_broken_one_changes_nothing` in `apps/agent`: 12 of 1,500, never in 4,000 since.

On macOS only the tests of agent, cli, telemetry, engine, connectivity, control-domain and desktop have run.

## The lab

Each demo runs in a container of its own, without a network, with the repository read-only. Builds stay in a Docker volume for each copy of the repository, 1 to 3 GB. Remove those of this copy:

```sh
docker volume ls -q --filter "label=meshnet-lab=$PWD" | xargs -r docker volume rm
```

`sudo usermod -aG docker $USER` and a new login let you use Docker without root. Without Docker, root can run `apps/<name>/lab/demo.sh` or `crates/<name>/lab/demo.sh`, with the packages that `tests/network-lab/Dockerfile` lists.

## Traps

About the lab and the systems:
- A new network namespace inherits the **computer's** IPv4 settings. Where Docker runs, forwarding is on, and every simulated laptop is a router. Switch it off first.
- A simulated router must *drop* uninvited packets in `input`, or hole punching fails for a reason that real routers do not have.
- A UDP server with two network cards answers from the wrong address when it listens on `0.0.0.0`. STUN must listen on one address in such a lab.
- Bridged traffic can pass through the router's firewall (`br_netfilter`).
- The WSL kernel has no `netem`; lose packets with `numgen random mod 100 < 5 drop`. Its clock jumps: measure with `/proc/uptime`. WSL ends when no session is open, and the device in it goes offline.
- `pkill` in one network namespace hits programs in the others.
- For a second or two after a network card appears, IPv6 looks for duplicates and answers slowly. The first round trips in the lab are wrong by that.
- Tokio's pretended clock runs ahead while a real socket connects. Measure that with the real one.
- Two fixed durations that should overlap will one day not. Let one end the other. The demos are about time: run a failed one again by itself before you believe it.
- For a Windows pipe, "written" means "accepted". Cut the connection, or Windows goes on delivering from our memory.
- `SocketBindDeny=` is accepted and ignored by Ubuntu 24.04. Use `IPAddressDeny=`.

About our own code, all fell into once:
- Look, then sleep: news can come in between. Sleep "until the version is not the one I saw".
- Without `TCP_NODELAY` each TLS request took 40 ms more.
- Comparing a certificate's fingerprint without checking its signature looks as if it worked.
- nginx compares a tidied path and passes on the raw one.
- A button that moves under the mouse gets the second click. It happened on the page, and again in the app.
- A test that only asks "was something missing?" passes when one byte of nine million is. Remove a safeguard in a copy and see whether a test fails. We did that for most features, and several times none did at first.
- In SQLite, `UNIQUE` counts two NULLs as different, and `INSERT OR REPLACE` can put another row under a rule that was checked for the old one. The schema takes care of both.

## What was measured

Long record: `git show docs-archive-2027-01-01:records/acceptance/managed-trio.md`.

| When, version | What | Result |
|---|---|---|
| 2026-12-31, `feature/agent-join` | Windows, Mac, Linux join through the real domain behind Cloudflare and nginx | six directions; server away 14 s: no ping lost; UDP blocked: relay (310–330 ms), back to direct after 7 s |
| 2026-12-31, `ac96642` | all three installed, each with a real card | `ping` in six directions 4/4, 1–16 ms, all direct |
| 2026-12-31, `11bb4ca`, `a3de761` | admin's page: network, approval, rules, removal | 23 s from opening the page to six directions; a rule opens and closes `curl` and `ssh`; upgrades of the server lost no ping |
| 2026-12-31/01-01, server `93e1abc`, devices `db4fd1c` | public domain, space key, relay by name, Linux upgraded 0.1.0 → 0.2.0 | joined without approval, pinged each other after 4 s; change of space 1.2 s; same identity and address after the upgrade; the Mac (0.1.0) reconnected after a restart |
| 2027-01-01, GitHub | installers on Windows Server 2022/2025, macOS 15/26, Ubuntu 24.04 | all pass; eight problems found and repaired on the way |
| Lab | relay 1.0 Gbit/s, direct 0.84, gateway 0.7–0.8 (one fast computer with itself) | a 40 MB download survives a cut of 8 s with a pause of 1.6 s; 27 GB in 260 s |
| 2027-01-01, lab | the Linux programs in the root folders of Debian 11–13, Ubuntu 20.04–24.04, Rocky 8–9, Alpine, OpenWrt, busybox (the lab's kernel, no systemd) | with musl the service answers on all 11, in 2.3 MB of memory; with glibc on 5, in 6 MB. Relay 1.1 instead of 1.4 Gbit/s, direct 870 instead of 940 Mbit/s |
| 2027-01-01, lab, `feature/direct-paths` | seven situations between simulated routers, old and new build | direct after 0.65 instead of 3.5 s; IPv6 between two symmetric routers; 1.6 s without answers after a move. Table in [connectivity.md](connectivity.md#measured-in-the-lab) |
| 2027-01-01, 20 virtual machines with their own kernels (4.18 to 7.0) | one package for each CPU: installed, service runs, joined, pings 4/4 in both directions, the same again after a restart | all pass. x64: Debian 11, 12, 13, Ubuntu 20.04, 22.04, 24.04, 26.04, Rocky 8, 9, 10, Alpine 3.22, 3.24, OpenWrt 24.10, 25.12. ARM64, emulated: Debian 13, Ubuntu 24.04, Rocky 9, Alpine 3.24, OpenWrt 24.10, 25.12 |
| 2027-01-01, WSL2 with Ubuntu 24.04 | upgraded to that package | same address, pings 4/4 with Windows in both directions |
| 2027-01-01, lab | `map_port` with a real miniupnpd 2.3.4, a symmetric router on the other side | off: relay. PCP: direct after 0.5 s. Only NAT-PMP: 4.5 s. Router silent: relay, and it says so. Nothing left in the router after the end |
| 2027-01-01, simulation | 6,000 random worlds of two devices, by a tester who had not built it | found three serious mistakes; after the repair the longest wait for payload is 3.9 s (before it 30 s). A part of it is now `crates/connectivity/tests/worlds.rs` |
| Lab | a third device joins during a download of 4.3 GB | longest silence 9 ms |
| Lab | 18,683 packets captured in the middle | the known text 0 times |
| 2027-01-01, `446b321`, accounts | in Chrome with the real server, relay and two agents; `cargo test` of `meshnet-control` and `meshnet-storage`. The other crates did not change and were not run, nor was macOS | invited, registered, space made, two devices ping each other after about 1 s; no secret in 145 requests. Linux 157 passed; Windows all but the known one above. Without two safeguards, four tests fail |
| 2027-01-01, server `446b321` | upgraded from `f3c5542`, after a rehearsal with a copy of its data; then a temporary account through nginx and the public domain | away for less than 1 s; same version, rules and devices. The account saw no other space, made one, and two devices in it pinged each other. A real Linux device entered after a restart and pinged Windows 3/3. The Mac was off |
| Full test run, `d9676db` | `cargo test --workspace --no-fail-fast` | Linux 603 passed; Windows 595 passed, the 2 above failed. For macOS only a type check of connectivity, agent and CLI (`cargo clippy --target aarch64-apple-darwin`), no run |

Each larger feature was also tried by a tester who had not built it. Serious findings that changed the design are in [decisions.md](decisions.md).
