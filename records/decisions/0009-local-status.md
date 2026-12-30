# 0009: How the agent tells other programs how it is

**Status:** accepted, 2026-12-30. **Feature:** `crates/telemetry`, `apps/cli`, `apps/agent`

## Question
The agent runs as root and carries all traffic. How can a person ask it something without giving anybody a new way to disturb or attack it?

## Compared

| Connection | For | Against |
|---|---|---|
| **Unix socket, named pipe** (tokio) | The system decides who may connect; no new dependency | Two small parts, one per system |
| The crate `interprocess` | One interface; own access rights on Windows | A dependency for rights we do not need yet |
| TCP on localhost | Simplest | Every program and every web page in a browser can try it, and nobody knows who asks |

| Conversation | For | Against |
|---|---|---|
| **One JSON document, then close** | The agent reads nothing, so there is no input to attack | Commands need a new design |
| HTTP over the socket (Tailscale) | Grows well | A server library inside a program running as root |

| Who may read | For | Against |
|---|---|---|
| **Every local user** | `meshnet status` works without sudo, as with Tailscale | They see names, addresses and traffic of all peers |
| Only administrators | Private | Everybody asks as root, all the time |

## Decision
- One document with `"version": 1`, described in `contracts/local-ipc`. It holds facts and no secrets. Advice is given by the reader.
- The loop writes the finished text down once a second. A server task hands out copies: at most 32 clients at once, two seconds each. So no client can make the loop wait.
- The usual places can only be filled by an administrator: `/run/meshnet`, and a pipe name under `ProtectedPrefix\Administrators`. So nobody else can pretend to be the agent.
- A socket is replaced only if it is a socket and nobody listens on it. Two agents cannot do that at the same moment: an agent touches the socket only while it has the virtual card, and the system gives that to one at a time. If a socket cannot be made, the agent says so and carries traffic without it.
- `--socket <place>` on both programs, not an environment variable: `sudo` removes those.
- An address clash is a warning, not a reason to stop. Only a person knows which network matters. One look at this computer's networks, every five seconds, serves this and the routes to networks behind gateways, so there is one message for each clash.
- The document says why the relay cannot be used, with a fixed word for programs. It never contains the fingerprint that was shown: in an attack that is the attacker's, and people would copy it.

## Left for later
Commands such as "stop" or "reload". They need a request format and a check of who is asking: `SO_PEERCRED` on Linux, the caller's token on Windows.

An agent for macOS. There, a socket whose waiting line is full refuses like an abandoned one, so "nobody listens" needs another test, such as a lock file.

## Revisit if
The first command is added; or a computer with several people needs the status to be private.
