# The status document

How a program on this computer asks the running agent how it is. Version 1.

The Rust side of this is `crates/telemetry`; a test there reads the example below, so the two cannot drift apart.
Background: [feature 09](../../docs/features/09-status-and-diagnose.md).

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

`meshnet-agent run <config> --socket <place>` moves it. An agent started with `connect` always uses the usual place, and answers only while it has a system card and a valid lease.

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
    "public_address": "10.1.0.2:41000"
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
| `relay` | `null` if none is configured. `state`: `connected` or `not_connected`, both with `for_seconds`, or `unknown`, which happens only without peers |
| `relay.problem` | Only with `not_connected`: `null` before the first failure, then `{"kind": "unreachable", "text": "cannot connect: ..."}` about the last one. The kinds are below, the text is for people. It never contains the fingerprint that was shown, because that may be an attacker's |
| `peers[].path` | Where packets go now: `{"kind": "relay"}`, `{"kind": "direct", "address": ...}`, or `null` for nowhere. **It does not say that the peer is there** |
| `peers[].last_answer_seconds` | Age of the last sign of life, on any path; `null` if there never was one. Every peer is asked at least every 5 seconds, so 20 or more means that it is gone |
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
