# 0006: The control server

**Status:** accepted, 2026-12-30. **Feature:** `crates/control-domain`, `crates/storage`, `apps/control`

## Question
Every device's config is copied by hand. What should be the one place that knows who is in the network, and how do devices learn of a change?

## Compared

| Database | For | Against |
|---|---|---|
| **SQLite** (rusqlite 0.44, built in) | One file, real constraints, nothing else to run | One writer at a time; needs a C compiler to build |
| PostgreSQL, as the design documents suggest | Many writers, many servers | A second service with users, updates and backups on a small VPS |
| redb | Pure Rust | No constraints, no queries: uniqueness and the log are ours to get right |

| A device proves itself by | For | Against |
|---|---|---|
| **Signing every request with its path key** | No session, no second secret, removal works at once, works behind a proxy | We refuse repeated requests ourselves |
| A client certificate (mTLS) | Standard | Ends at the first proxy; certificates to renew |
| A token per device | Simple | One more secret that can be copied |

| Devices learn of changes by | For | Against |
|---|---|---|
| Asking every few seconds | Trivial | Slow, or very many requests |
| **One question that stays open until something changes** | Heard at once; losing the connection is the normal case | One open connection per device |
| WebSocket, server-sent events | Many small events | A lost event needs the whole state anyway |

| Admin | For | Against |
|---|---|---|
| **One random token, only its hash stored** | Nothing to guess, no sessions, nothing a browser sends by itself | Must be kept safe; no separate persons |
| Password and session cookie | What a web page wants | Slow hash, attempts to limit, forged requests |

## Decision
The options in bold, with axum 0.8. Each device gets a full **snapshot**, never a difference, signed by the server's own key, with a **lease**: after 24 hours (adjustable) without contact it must not be used any more. One server serves **one network**. The most important rules are constraints in the database itself. What devices are told about STUN and relay is read by the agent's own config reader when the server starts, so a mistake shows there and not on every device. Migrations are ten lines of our own: the two usual crates do not support this rusqlite version yet.

Four additions to the plan: approving needs the fingerprint; a snapshot repeats the nonce of the request, or old answers could be collected and used later to stretch a lease; after a restart no time is accepted that the previous run could have accepted, and a running server measures time in a way that nobody can set back; tunnel keys are unique among members only, or a stranger could register yours first and lock you out.

After the review: news are held back for half a second, or hundreds of quick changes would cost a device as many requests, and it would be told to be quiet just before the change that matters. `restored` always makes a new admin token, because the one in a backup may have been replaced since for a good reason.

After the second review, on Linux: the last changes of a killed server lie beside its database, and SQLite adds them to whatever is there next. `init` deletes them. `restored` must not, because a backup may need them. It refuses what does not fit together, and names the state for the admin to judge. SQLite's own check is not enough for that: just after its log has begun anew, it finds nothing wrong with a mixture. But each change adds one numbered entry to our audit log, so a gap, a missing end, or another number of members than the log says gives it away. A mixture that changes only rules or names can still pass, which is why the admin is told the last change.

TLS came later: [0010](0010-control-server-tls.md).

## What this does not solve
The server is trusted completely: whoever controls it can invent a member. The lease is a compromise: short means a server failure soon stops the network, long means a removed device keeps reaching others that have lost the server.

## Revisit if
Several networks or several admins are needed (PRD P0-06, A15): a network column, not a second server. Or a second server for availability is needed: SQLite and the memory for nonces are tied to one process. Or the server should not be trusted fully: then the path key signs the tunnel key ([0004](0004-device-identity.md)).
