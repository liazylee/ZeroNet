# The agent and other programs on this computer

Two places. At the first one everybody may read [how the agent is](#the-conversation). At the second one, the service [takes commands](#commands), such as joining a space. Only the service has both: `meshnet-agent run` with a config file has the first one alone.

# The status document

How a program on this computer asks the running agent how it is. Version 1.

The Rust side of this is `crates/telemetry`; a test there reads the example below, so the two cannot drift apart.
Background: [decision 0009](../../docs/dev/decisions.md#0009-local-status-one-document-then-close).

## The conversation

1. Connect.
2. Read until the end. That is one JSON document in UTF-8.

There is no request. The agent never reads; what a client writes is lost. The document is at most about one second old.
A client that has not taken all of it after two seconds is cut off, and the document ends in the middle.

| System | Usual place | Who may read |
|---|---|---|
| Linux | Unix stream socket `/run/meshnet/agent.sock`, mode 0666, in a folder that only root can change | every local user |
| macOS | the same at `/var/run/meshnet/agent.sock` | every local user |
| Windows | named pipe `\\.\pipe\ProtectedPrefix\Administrators\MeshNet\agent`, from server to client only | every local user; no other computer |

`meshnet-agent run <config> --socket <place>` moves it. An agent started with `connect` always uses the usual place, and answers only while it has a system card and a valid lease. The service opens the door at any time, but while nothing passes it closes it at once: the document is empty. Take that for "not connected", and ask at its second place, which always answers.

On Windows, open the pipe **for reading only** (`GENERIC_READ`), or you get "access denied" (5). If all ends are busy (231), wait a moment and try again.
"Not found", and on Linux also "connection refused", mean that no agent is running.

## The document

```json
{
  "version": 1,
  "agent": {
    "release": "0.1.0",
    "uptime_seconds": 9,
    "config_refused": false
  },
  "device": {
    "name": "laptop",
    "address": "10.77.0.2",
    "network": "10.77.0.0/24",
    "card": "meshnet0",
    "listen": "0.0.0.0:41000",
    "stun_server": "10.1.0.1:3478",
    "public_address": "10.1.0.2:41000",
    "offered_addresses": ["10.1.0.2:41000", "[2001:db8::2]:41000"],
    "port_mapping": null
  },
  "relay": {
    "address": "10.1.0.1:8080",
    "state": "connected",
    "for_seconds": 9
  },
  "peers": [
    {
      "name": "server",
      "address": "10.77.0.3",
      "path": {
        "kind": "relay"
      },
      "path_reason": "direct path silent for 2000 ms",
      "round_trip_ms": 0.677,
      "last_answer_seconds": 3,
      "session": {
        "state": "ready",
        "age_seconds": 9
      },
      "sent": {
        "packets": 50,
        "bytes": 51400
      },
      "received": {
        "packets": 53,
        "bytes": 51652
      }
    }
  ],
  "lans": [],
  "packets": {
    "outgoing": {
      "passed": 50,
      "refused": 0
    },
    "incoming": {
      "passed": 50,
      "refused": 3
    },
    "dropped": {
      "no_path": 0,
      "sending_too_fast": 0,
      "arriving_too_fast": 0,
      "card_refused": 0,
      "unknown_address": 0,
      "not_for_this_device": 0,
      "not_decryptable": 0,
      "unreadable": 0,
      "ipv6": 2
    }
  },
  "clashes": []
}
```

| Field | Meaning |
|---|---|
| `version` | Always `1`. If it is another number, stop: fields have another meaning |
| `agent.config_refused` | The config file was changed and cannot be used; the last good one is in force. The reason is only in the agent's log |
| `device` | This computer. `stun_server` and `public_address` may be `null`. `public_address` is what the STUN server last said, and `null` again when it has not answered for a minute |
| `device.offered_addresses` | Where peers are told to try this device directly, the most useful first, at most eight. IPv6 here says that this computer has it. Missing with an older agent |
| `device.port_mapping` | `null`, also if it is missing, unless somebody has switched on that the router is asked to pass on the UDP port of this device. Then `{"state": "asking"}`; `{"state": "open", "address": "203.0.113.2:41000", "protocol": "pcp"}`, where `protocol` can also be `nat_pmp`: what arrives at that address of the router comes to this device, and peers are told so; or `{"state": "failed", "why": "..."}`, for people. After a failure it is tried again by itself |
| `relay` | `null` if none is configured. `state`: `connected` or `not_connected`, both with `for_seconds`, or `unknown`, which happens only without peers |
| `relay.problem` | Only with `not_connected`: `null` before the first failure, then `{"kind": "unreachable", "text": "cannot connect: ..."}` about the last one. The kinds are below, the text is for people. It never contains the fingerprint that was shown, because that may be an attacker's |
| `peers[].path` | Where packets go now: `{"kind": "relay"}`, `{"kind": "direct", "address": ...}`, or `null` for nowhere. **It does not say that the peer is there** |
| `peers[].last_answer_seconds` | Age of the last sign of life, on any path; `null` if there never was one. Every peer is asked at least every 15 seconds, and again at once if it does not answer, so 20 or more means that it is gone |
| `peers[].path_reason` | For people. The words may change |
| `peers[].round_trip_ms` | `null` if not measured |
| `peers[].session` | `state` is `ready` with `age_seconds`, or `missing` with `for_seconds`. An idle session ends after three minutes, and a new one follows within one more |
| `peers[].sent`, `received` | Packets inside the tunnel. `received` includes those that the rules then refused |
| `lans[]` | Networks behind gateways: `{"network": "192.168.10.0/24", "gateway": "factory", "state": "open"}`. `gateway` is the name of a peer, or `null` if this device is the gateway. `state`: `open`; `hidden` with `behind`, a network of this computer that goes first; or `failed` with `why`, for people. `open` permits nothing: that is what the rules do |
| `packets` | Counted since the agent started. `refused`: by this device's own rules. `dropped`: for another reason |
| `clashes[]` | Other networks of this computer with addresses of the virtual one: `{"network": "10.77.0.0/16", "interface": "eth0", "overlap": "around_ours"}`. `overlap` is seen from the virtual network: `same`, `inside_ours` or `around_ours`. `interface` may be `null`. The whole field is `null` if the routing table could not be read |

`relay.problem.kind` in detail: `unreachable` no TCP connection; `silent` a connection, but no answer in time; `not_proven` whoever answers
cannot prove to be the relay that the config names; `tls_failed` TLS did not come about for another reason; `not_a_relay`; `login_refused`.

`dropped` in detail: `no_path` no way to the peer, or it was full; `sending_too_fast`, `arriving_too_fast` this computer could not keep up;
`card_refused` the system did not take a packet; `unknown_address` no device has or publishes it; `not_for_this_device` a peer sent it to an
address that this device neither has nor publishes; `not_decryptable`, which includes recordings and handshakes from a device whose clock was
set back; `unreadable` not a proper IPv4 packet; `ipv6` not supported, and normal.

**Names are written by other people.** They may contain control characters. JSON hides only a part of those, so replace them before you print.

## What may change in version 1

New fields may appear; ignore those you do not know. Everything else gets a new version number.

# Commands

How a program tells the service to join, leave or pause, and asks for its state. The types are in `crates/telemetry/src/command.rs`. Background: [decision 0015](../../docs/dev/decisions.md#0015-a-service-that-is-always-there-and-an-app-that-only-looks).

1. Connect.
2. Write one line of JSON in UTF-8, at most 4096 bytes with the line feed at its end, within two seconds.
3. Read until the end. That is one JSON document.

| System | Place | Who may look | Who may change something |
|---|---|---|---|
| Windows | named pipe `\\.\pipe\ProtectedPrefix\Administrators\MeshNet\control`, both directions, bytes | administrators, the system, and whoever is logged in at this computer or by remote desktop. Others cannot connect | the same |
| macOS | Unix stream socket `/var/run/meshnet/control.sock`, mode 0666 | every local user | root, and whoever sits at the computer: the owner of `/dev/console` |
| Linux | `/run/meshnet/control.sock`, mode 0666 | every local user | root |

`meshnet-agent service <folder> --socket <place> --commands <place>` moves both. Whoever runs the service may change something too. That is root, except in a test. A line that is too long, or is no command, is answered with `not_understood`; who sends none within the two seconds gets no answer. On Windows, connect with "identification" as the highest impersonation level, or whoever answers could act in your name.

| Line | What happens |
|---|---|
| `{"do":"look"}` | Nothing |
| `{"do":"join","key":"mesh.example.org/AQ...","name":"desk"}` | Joins the space. One that is in use already stays until the new one lets this device in. `key` can be a [space key](../device-sync/README.md#the-space-key) or a join line. Without `name`, the device takes the name of the computer, or a word for its system and four digits of its fingerprint if that name has no usable letters. During a pause the device joins, and the pause stays. The answer comes when the key is written down, not when the device is in |
| `{"do":"use","space":"3f0a..."}` | The same with a space from the list `spaces`. The one in use stays as it is, and one that is joining is called off, also if that is the same space at another address |
| `{"do":"leave"}` | Forgets the space in use, or with `"space":"3f0a..."` another one from the list. The keys of the device stay. A space that is joining takes the place of the one in use at once, and a pause ends |
| `{"do":"pause"}` | Nothing passes until `resume`, or until the service starts again. A restart of the computer does that. On Windows, shutting down and switching on again may not: Windows can put a service to sleep in place of ending it |
| `{"do":"resume"}` | |
| `{"do":"map_port","on":true}` | From now on the service asks the home router to pass on one UDP port to this device (PCP or NAT-PMP), in every space and also after a restart. With `false`, it tells the router to stop that, and never asks again. No connection is interrupted. This needs no space. Nobody else can switch it on, also not the control server |

The answer to each of them:

```json
{
  "refused": null,
  "state": {
    "release": "0.2.0",
    "may_change": true,
    "phase": "waiting",
    "for_seconds": 12,
    "why": "the admin has to approve this device",
    "space": { "id": "0101010101010101", "name": null, "server": "mesh.example.org:443" },
    "joining": null,
    "spaces": [{ "id": "0101010101010101", "name": null, "server": "mesh.example.org:443" }],
    "device": { "name": "desk", "fingerprint": "0bfc-3b74-63db-366b-49de" },
    "map_port": false,
    "status": null
  }
}
```

| Field | Meaning |
|---|---|
| `refused` | `null`, or `{"kind": "not_allowed", "text": "..."}` if nothing was changed. The kinds: `not_allowed`, `bad_key`, `bad_name`, `no_space`, `unknown_space`, `not_understood`, `failed`. Later there may be others: show the text |
| `may_change` | Whether whoever asked may do more than look |
| `phase` | See below |
| `why` | For people, may be `null`. The words may change |
| `space` | The one in use, `null` if there is none. `id`: the first 16 digits of its server key. `name` is `null` until the control server has let this device in once. Until then, `server` is what people can call it by |
| `joining` | `null`, or `{"space": {...}, "phase": "waiting", "for_seconds": 3, "why": "..."}`: a space that takes the place of the one in use as soon as it lets this device in. Its phase is `connecting`, `waiting`, `refused` or `failed`. Without a space in use, the new one is `space` from the beginning |
| `spaces` | All that this device remembers, also those two |
| `device.fingerprint` | For the admin to compare. `null` until the device has keys |
| `map_port` | Whether the router is asked to pass on a port, see the command. What came of it is `status.device.port_mapping`. If it is missing, the service is older, and never asks |
| `status` | The [document above](#the-document) while the phase is `connected`, otherwise `null` |

| `phase` | Meaning |
|---|---|
| `no_space` | Waits for `join` |
| `connecting` | Asks the control server for the first time since it started or since the last `join`, `use` or `resume`. If that fails, or there is no answer after five seconds, `why` says so, and it goes on trying |
| `waiting` | The admin has to approve this device |
| `connected` | Packets can pass. Whether others answer is in `status` |
| `paused` | |
| `cut_off` | The control server was silent until the lease ended. Nothing passes until it answers |
| `refused` | The admin has rejected or removed this device. It asks again each minute |
| `failed` | Something on this computer is in the way, or the control server says something that this device cannot use. It tries again by itself. If `space` is `null`, the service cannot read its own files. Then `spaces` is empty, though the file may have some |

The space key is a secret and is in no answer. Names come from other people, as in the document above. A reader must accept new fields, and treat a phase that it does not know as a problem with the text in `why`.
