# MeshNet

Self-hosted mesh VPN in Rust: agent, CLI, desktop app, control server, relay. A learning project: its docs are also how its owner learns the technology. 1.0 of the plan was declared done on 2027-01-01 (the programs say 0.2.0). The repository is public: no real domains, addresses, tokens or keys in it.

## Where to look

| Question | File |
|---|---|
| Which program or crate does what, entry points, **invariants**, constants, files on disk | `docs/dev/architecture.md` |
| Why is it so, what was rejected | `docs/dev/decisions.md` (numbers such as 0015 in comments point there) |
| Is this a known limit | `docs/dev/limits.md` |
| Direct paths: what others do, before and after, trials to do | `docs/dev/connectivity.md` |
| How to test, known failures, lab, traps, measured results | `docs/dev/testing.md` |
| Messages and formats | `contracts/{device-sync,admin-api,local-ipc}/README.md` (binding; tests read `local-ipc`) |
| Operating a server, commands, error messages | `docs/guide/3-服务器手册.md`, `docs/guide/2-使用手册.md` |
| **What the owner has answered, what is next** | `docs/guide/5-待办与路线图.md`, section 1 first |
| Installers | `packaging/README.md`, trials `tests/install/README.md` |
| Details dropped for 1.0 | `git show docs-archive-2027-01-01:<old path>` |

## Layout

`apps/` programs (agent, cli, control, relay, desktop, web-admin) · `crates/` libraries · `contracts/` interfaces · `db/migrations/` schema · `deploy/single-vps/` units and nginx · `ops/mesh_admin.py` admin's command · `packaging/` installers · `tests/` lab, browser, install trials · folders with only `.gitkeep` are reserved.

## Before you change something

- Read the invariants in `architecture.md`. The engine is the only place that lets a packet pass, the receiver decides, an outage is no refusal, no silent fallback, no secret in any output.
- A change of a message changes its contract in the same commit. A change of the database is a new migration; the old ones never change.
- `unsafe` is denied. Few dependencies; no build step for the two web pages. Words on the pages exist in English and Chinese (`words.js`).
- Comments say why, in simple English. The code says *network* for what people call a *space*.

```sh
cargo fmt --check && cargo clippy --workspace --all-targets
cargo test --workspace --no-fail-fast   # on Windows two tests always fail, see docs/dev/testing.md
```

The installer trials on GitHub start only by hand: Actions > installers > Run workflow.

## Documentation

Two parts, and each fact in one place:
- `docs/guide/` for the owner, in Chinese, plain words, addressed as 您: what it is, how to use it, how it works, what is open.
- `docs/dev/` and this file for whoever works on the code, in English, short, made for looking up.

Update them in the same commit as the change, by editing, not by appending a history. A finished feature changes: what the overview says it can do, the manual, a section of `4-工作原理.md` if it teaches something, `architecture.md`, a decision, and the lines in `limits.md` that are no longer true. Results of a trial are one row in `testing.md`. Questions only the owner can answer go into section 1 of `5-待办与路线图.md`.
