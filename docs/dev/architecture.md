# Architecture

Where things are, what must always hold, and which number lives where. Why it is so: [decisions.md](decisions.md). What does not work: [limits.md](limits.md). What travels between programs: [contracts](../../contracts/).

## Programs

| Program | Source | Runs on | Talks to |
|---|---|---|---|
| `meshnet-agent` | `apps/agent` | each device, as root / LocalSystem | control server (HTTPS, polls), relay (WebSocket in TLS), STUN and peers (one UDP socket for IPv4, one for IPv6), the router only if `map_port` is on, local clients |
| `meshnet` | `apps/cli` | each device, no rights | the agent's two local places |
| `meshnet-app` | `apps/desktop` (wry web view, page in `page/`) | Windows, macOS, no rights | the agent's place for commands |
| `meshnet-control` | `apps/control`, page in `apps/web-admin` (built into the program) | server, account `meshnet` | devices 127.0.0.1:8070 (TLS), admin's page 127.0.0.1:8071 and `/run/meshnet-admin/socket` |
| `meshnet-relay` | `apps/relay` | server, account `meshnet-relay` | devices TCP 28080 (TLS), STUN UDP 23478 |
| `meshnet-admin` | `ops/mesh_admin.py` + `deploy/single-vps/meshnet-admin` | server, root | control server with the token |

nginx stands in front of the control server and passes on only: two device pages, the page's four files, `/v1/admin/`, `/download/`. Everything else is 404. The relay learns its pairs from `/run/meshnet-pairs/pairs`, which the control server writes.

## Crates

Dependencies point downwards only. None of the pure ones opens a socket.

| Crate | Job | Start reading at |
|---|---|---|
| `tunnel` | WireGuard (boringtun) for many peers. Bytes in, bytes out | `tunnel.rs`: `encrypt`, `decrypt` |
| `tls` | TLS 1.3 by pinned certificate. Feature `server` makes certificates; agents are built without it | `client.rs`: `Pinned` |
| `connectivity` | STUN, signed probes, address lists, path choice, another network or sleep, relay client. Uses `tls` | `path.rs` and `surroundings.rs` (pure), then `endpoint.rs` (the sockets) |
| `ipam` | `Prefix`, address `Pool`, `conflicts` | `conflict.rs`: `clash` |
| `policy` | Default-deny firewall with flows. Uses `ipam` | `firewall.rs`: `check`, `permits` |
| `engine` | The only joint of identity, rules, tunnel. Uses `tunnel`, `policy`, `connectivity` | `engine.rs`: `from_tun`, `from_network`, `apply` |
| `gateway` | Linux: nft table, forwarding per card, put everything back | `gateway.rs`: `publish`, `withdraw` |
| `telemetry` | Status document, commands, local sockets and pipes, `Lines` (a log that waits for nobody), `Text` (safe to print) | `document.rs`, `command.rs`, `local.rs` |
| `control-domain` | Join line, space key, signed requests, signed snapshots. Shared by server and agent | `request.rs`, `snapshot.rs`, `space.rs` |
| `storage` | One SQLite file for each network, and the accounts in the first one. Every change through `Store::change` | `db/migrations/*.sql` first, then `devices.rs`, `accounts.rs`, `lib.rs` |

Agent: `agent.rs` (the loop), `control.rs` + `control/managed.rs` (one membership: `stay` is the life of the card, `follow` the new versions), `service.rs` (`Desk` holds what should be, `Work` makes it so), `service/spaces.rs` (`spaces.json`), `lans.rs` (routes, gateway, looks every 5 s), `port_mapping.rs` (asks the router for a port, a task of its own; messages in `port_mapping/messages.rs`), `card.rs`, `windows/` (service, install, firewall, rights of folder and service; those of the pipe are in `telemetry/src/local/windows.rs`).
Control: `server.rs` (`Server` has many `Network`s), `device.rs` (`find`: which network a request was signed for), `guard.rs` (freshness), `caller.rs` (who asks for an admin's page), `admin.rs`, `accounts.rs`, `seal.rs` (signatures of the page, covered keys), `folder.rs` (`control.toml`, lock), `stun.rs` (lookup by name), `relay_pairs.rs`.

## How things flow

**Packet out:** card → queue → loop → `Engine::from_tun`: whose address, may we (sender's check, opens the flow), encrypt → best path. **Packet in:** path → `Engine::from_network`: decrypt proves the sender by tunnel key → inner source owned by that sender, destination is us or a network we publish → **our own rules** → card.

**Path:** starts on the relay at once. Each side sends its address list over the relay, probes direct addresses, and moves up after 5 good probes. From one direct address it moves to a better one, or to another that still answers when the first is silent, else back to the relay. Each side decides for itself. How often it asks depends on whether there is payload. STUN, probes and data share the UDP sockets: bytes 4–7 are the STUN cookie, `MNP1` marks a probe, everything else is WireGuard. Research, comparison and trials still to do: [connectivity.md](connectivity.md).

**Another network:** `Endpoint` compares once a second which of our addresses leads to the internet, and two clocks that differ after a sleep. Then the relay client gets a new connection (at once if another address leads there, else if a ping is not answered within 3 s), STUN is asked, and every peer's `PathMachine` starts to search again.

**Join:** key → `register` with HMAC `admission` made from the secret and the device's two public keys → approved at once, or pending until the admin approves with the fingerprint → snapshot → config → engine → card.

**Follow:** a full snapshot every 5 s. Same content for us: only the lease is renewed. Different peers or rules: `Engine::apply` in place. Anything else (address, relay, STUN): new engine on the same card, new card if the address changed. Cannot be used: traffic stops, card stays.

**Change of space:** the old membership carries traffic while a second one only asks. It is taken over when the new server has said yes *and* nothing here is in the way.

**Admin's page:** every request and answer is signed by HMAC. The key is SHA-256 of the admin token, or PBKDF2 of an account's password, made in the browser. Neither token nor password travels. Space keys and invitations come XOR-covered.

**Account:** admin makes an invitation → link with its key behind `#` → the page signs with that key and sends the account's new key covered → account in, invitation out, one transaction. Who asks is found out in `caller.rs`, once, before any page. `Caller` says who it is, `Within` gives a handler its network only if the caller may use it.

**Upgrade by an installer:** programs in place → stop the old → `adopt` its key and name → start → **ask it** → only then delete the old; else put everything back.

## Invariants

Breaking one of these is a security or data bug, whatever the tests say.

Identity and packets
- Only the **tunnel key** says who somebody is. The path id is a postal address; where a datagram came from never changes a decision.
- **The receiver decides**, with its own copy of the rules. The sender's check only saves traffic and lets answers in.
- Nothing bypasses `Engine`. One loop owns it, so nothing happens between "allowed?" and "encrypt".
- Rules are allow-only and name devices, or machines behind exactly one gateway. A rule for a gateway never includes what is behind it, nor the other way round.
- TCP SYN without ACK is never an answer. A fragment without ports is refused.
- `apply`: check the whole config first. Add new rules before removing old ones; but remove a departed or changed device completely before its rules are added. Tell the path finder `removed`, then `added`.
- At most one handshake start per peer and second: boringtun remembers only two.

Paths
- A list or a ping only suggests an address. Only an answer to our own fresh random ping moves the path.
- Addresses of the virtual network, of published networks and loopback are excluded *before* the route exists, or the tunnel runs inside itself.
- An IPv6 address is used only after pings as large as a full packet were answered, whatever else works or does not. Only an address that has answered gets such pings.
- Whoever moves the path calls `move_to`: how often everything is asked depends on which path is in use.
- The router is asked for a port only if somebody at this computer has said so. The control server cannot.

Managed devices
- Lease is counted from *before* the question, with a clock that runs during sleep (`CLOCK_BOOTTIME`, macOS `CLOCK_MONOTONIC`, Windows `GetTickCount64`). It is looked at before every packet. The new lease counts only when the new rules are in force.
- An **outage is no refusal**. Only 403 with `not_registered`, `pending`, `rejected`, `removed`, or 409 `other_tunnel_key`, is one.
- No version is followed by an older one in the same generation, also after leaving and coming back, for as long as the program runs.
- After a refusal or the end of the lease the card stays and swallows packets. It goes only with pause, leave, another address and the end of the program, because without it packets leave unencrypted. After a start there is none until the server has let the device in.
- The server never chooses key files, listening addresses or forwarding. Private IPv4 and TLS only.

Server
- A page about a network takes `Within`, never a network by name or from `networks()`. `Caller::may_use` is the only place that compares an owner. A network that somebody may not use is the same as none, to the last byte.
- No answer has a code (`meshnet-proof`) before the request had a right one. Otherwise strangers could try passwords at home.
- Accounts and invitations count only in `control.db`. Whatever ends an access (new password, removal, new token, `restored`) also ends the invitations that it could have made. Whatever gives a lasting access checks the `Credential` again inside its own transaction.
- The strongest rules are constraints in the schema. A change, its audit entry and the new version are one transaction. The log is append-only.
- Snapshots are whole, signed over the exact bytes, and repeat the nonce of the request. Unknown fields are errors.
- A rule is once in a snapshot and always in the same order. Agents refuse duplicates.
- Requests are accepted once, 60 s behind to 10 s ahead, and never from before 10 s after the start. Time is measured from the start, not read from the clock.
- The address for devices accepts the admin token (TLS). The page's address accepts only signatures. nginx must not make the first one reachable: it writes the two device paths out again, since `..%2F` passes its comparison.
- Looking for members and closing a space is one step. Files of deleted spaces are moved to `networks/deleted/`.

This computer
- Every wait has an end, every queue a size, and what is dropped is counted. The loop never waits for a reader of the log or a local client (`Lines`, `serve`).
- The status place never reads. Commands have a place of their own, and the *system* says who is asking.
- The virtual card is the lock: one agent at a time, and it keeps the card until everything is put back.
- Gateway order: note (`tag` of the card) → rules → forwarding; backwards at the end. Never touch rules of others. An own network of the computer always goes first.
- No key, token or secret in a log, an answer, the command line or an error message. Errors of parsers that could quote a key are replaced by fixed words.
- Text from others goes through `Text` or `printable`; the pages write `textContent`, never HTML.
- There is no silent fallback to less protection: a missing `tls` or a cut join line is an error.

## Numbers

| What | Value | Where |
|---|---|---|
| Card MTU / largest relay payload | 1280 / 1500 | `tunnel.rs` `TUN_MTU`, `relay_protocol.rs` |
| Tunnel tick; session keys renewed; session without traffic ends | 250 ms; ~2 min; 3 min | `TICK_INTERVAL`, boringtun |
| Peer without session tried again; call back after an old clock | 30–60 s; at most every 5 s | `engine.rs` |
| Flow timeout; most flows | 10 min; 100,000 | `engine.rs` |
| Probes of the path in use: with payload, without for 10 s, unanswered | 0.5 s; 15 s; 0.5 s | `path.rs` `PathConfig` |
| Probes of others while on the relay: first 10 s, then with payload, without | 0.5 s; 5 s; 15 s | `path.rs` |
| Probes of others and of the relay while on a direct path; rest after a lost full ping; full ping on IPv6 in use | 30 s | `spare_interval` |
| Relay without an answer | asked every 1 s, for 11 s, then as when quiet | `path.rs` |
| Up after; down after | 5 good ones 0.1 s apart (then 10, 20, 40, 0.5 s apart); 1.5 s from the first unanswered | `path.rs` |
| Direct path lasts this long, penalty is forgotten | 60 s | `stable_after` |
| Address list: repeated; size; new addresses | 10 s, growing to 60 s when quiet or direct; 8; 16 at once, then one per 5 s | `path.rs`, `addresses.rs` |
| Looks for another network; at all cards | 1 s; 30 s | `surroundings.rs`, `endpoint.rs` |
| Port mapping: lifetime asked for; asked again; each protocol given up after | 2 h; at half of it and every 10 min; 4 tries, 3.75 s | `port_mapping.rs` |
| Peer counts as gone | 20 s without an answer | `SILENT_AFTER` |
| STUN: asked; address forgotten | 20 s; 60 s without an answer, at once in another network | `endpoint.rs` |
| Relay: retry; ping; dead after; login within | 0.5–10 s plus a random part; 10 s; 30 s, or 3 s when in doubt; 5 s | `relay_client.rs`, `relay_protocol.rs` |
| Relay places; queue per device; looks at pairs and certificate | 1,000; 128 packets; 1 s | `apps/relay` |
| Device asks; after a refusal | 5 s; 60 s | `managed.rs` |
| Lease | 24 h (`lease_minutes = 1440`), 5 min to 30 days | `settings.rs` |
| Long poll; changes gathered | 25 s; 0.5 s | `device.rs` |
| Places for devices / admin; longest connection | 900 / 64; 45 s, 5 s per step | `connections.rs`, `server.rs` |
| Requests per device | 256 in about a minute | `guard.rs` |
| Waiting devices; enter by key per hour; networks | 100; 20; 32 | `storage/devices.rs`, `server.rs` |
| Address rests after removal | until the last lease has ended | `storage` |
| Local places: clients; write; read a command | 32; 2 s; 2 s, 4096 bytes | `telemetry/local` |
| Routes and clashes looked at; config file | 5 s; 0.5 s, same twice | `lans.rs`, `config_file.rs` |
| Route metric of gateway networks | 5000 | `lans.rs` |
| Broadest prefix that may be published | /8, private only | `ipam/prefix.rs`, schema |
| Agent's log on Windows and macOS | 1 MB, and one `agent.old.log` | `log_file.rs` |
| Invitation lasts; spaces of a `user`; made in a day; wrong keys for a name | 7 days; 5; 20; 10 in a minute, then all are refused | `storage/accounts.rs`, `server.rs` |
| Rounds for a password's key; shortest password (only the page knows) | 600,000; 12 | `web-admin/app.js` |
| nginx per visitor on `/v1/admin/` and the page | burst 200, then 10/s | `deploy/single-vps` |

## Files of the programs

**`control.toml`** in the server's folder (`/var/lib/meshnet/control`), read at the start, unknown fields are errors: `listen`, `admin_listen` (this computer only), `admin_socket`, `join = { address, tls }`, `relay_pairs`, `lease_minutes`, `stun_server`, `relay = { address, name, tls }`. Beside it `control.db` (first network, admin token hash, server key, accounts), `networks/<name>.db`, `tls.key`, `tls.crt`. Put new top-level lines *first*: after a `[relay]` table they would belong to it.

**`spaces.json`** in the service's folder: the key of each space, which one is in use, and `map_port`. `node/tunnel.key` and `node/path.key` beside it are the device.

**Agent config file** (`meshnet-agent run`, for networks behind gateways): documented by [`crates/engine/examples/laptop.toml`](../../crates/engine/examples/laptop.toml), which a test reads. `tls` is `["sha256:..."]`, `"public-ca"` or `"none"`. `[device] publishes = [...]` makes a gateway; visitors repeat it under that peer. Rules, peers and `publishes` may change while it runs; `[device]` identity and `[connection]` need a restart.

Places on each system: [user's manual](../guide/2-使用手册.md#文件和日志).
