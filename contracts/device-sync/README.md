# Contract: device and control server

How a device joins a network and hears about changes. The types are in `crates/control-domain`. Background: [architecture](../../docs/dev/architecture.md). HTTP/1.1 with JSON. All numbers are whole numbers.

## The join line

Before the first contact a device needs one line from the admin. The server prints it when it starts.

```text
https://host:port#<server key>,sha256:<fingerprint>
```

The server key is an Ed25519 public key in 64 hexadecimal digits. The device trusts nothing that this key has not signed. **Each network on a server has its own**, so the key also says which network is meant: the server looks for the network whose key the request was signed for. What follows it says how to recognise the server **before sending anything**:

| Line | Meaning |
|---|---|
| `https://...#<key>,sha256:<fingerprint>` | TLS. The SHA-256 of the server's certificate (in its binary form, DER) must be this one, in 64 hexadecimal digits. There can be several, each after a comma; one of them must fit. Name and dates do not count |
| `https://...#<key>,public-ca` | TLS. A public authority must confirm the certificate for `host` |
| `http://...#<key>` | No TLS |

Refuse every other form: `http` with a fingerprint, and above all `https` without anything after the key. Somebody has probably lost the end of that line. Never go from one line of this table to a lower one by yourself. The part after `#` is never sent.

Only TLS 1.3 is spoken. **Each connection carries one request.** The server ends a connection if the handshake, the head of the request or its body takes longer than 5 seconds each, or everything together longer than 45 seconds. The head may have 16 KiB. There are 900 places. If one device asks many questions at once, each takes one, so ask one at a time. The server hangs up at once if all are taken: ask again a little later. Set `TCP_NODELAY`, or every request takes 40 milliseconds longer: the system would hold it back until the server has confirmed the end of the handshake.

## The space key

What the admin's page hands out: the same as a join line, and a secret that can let the device in. One word, without a character that a shell would change:

```text
mesh.example.org/AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAgICAgICAgICAgICAgICAquv2cs
```

Before the slash: the server, with `:port` unless that is 443. After it, base64url without padding of:

| Bytes | Meaning |
|---|---|
| 1 | `1`: a public authority confirms the certificate. `0x10 + n`: it has one of the `n` fingerprints below, 1 to 4 |
| 32 | The server key |
| 16 | The secret |
| 32 × n | SHA-256 of the certificates |
| 4 | The first bytes of SHA-256 over `MeshNet space key v1`, a zero byte, `<host>:<port>` (also if it is 443), a zero byte, and all bytes before these four |

Refuse a key whose last four bytes do not fit, or that has another length. The one above has a server key of 32 bytes `01` and a secret of 16 bytes `02`. Wherever a key is accepted, a join line is too.

## Every request is signed

A device has an Ed25519 key, its path key. The public half is its **path id**, 64 hexadecimal digits. Each request carries one header:

```text
authorization: MeshNet <path id>.<time>.<nonce>.<signature>
```

| Part | Meaning |
|---|---|
| time | Milliseconds since 1970 |
| nonce | 16 random bytes, 32 lowercase hexadecimal digits. New for each request |
| signature | 64 bytes in base64: Ed25519 over the bytes below |

The signed bytes, one after the other:

| Bytes | Content |
|---|---|
| 26 | the text `MeshNet device request v1` and a zero byte |
| 32 | the server's key |
| 8 | time, highest byte first |
| 16 | nonce |
| 32 | SHA-256 of the body, also if it is empty |
| 8 | length of the method, highest byte first |
| | method, such as `GET` |
| | path and query exactly as sent, such as `/v1/device/snapshot?after=...` |

So a proxy in front of the server must not change the path.

The server accepts each request of a registered device once, and only if its time is at most 60 seconds behind or 10 seconds ahead of its own. (Its own time is what its clock said when it started, plus the time since then. On Linux, time in which the computer sleeps is not counted, so the server can be behind. Setting the clock of a running server changes nothing here.) It also accepts no time that is earlier than 10 seconds after its own start, because the program that ran before may have accepted that request already. In each case the refusal `clock` contains `server_time`: sign again with a **new nonce** and that time. The device may remember the difference for later requests. It must never set its clock by it, because this answer is not signed.

The server does not remember the nonces of devices that are not registered. So a request that was refused with `not_registered` is accepted once if it comes again after the device was registered and approved, and its time is still good.

## POST /v1/device/register

```json
{ "name": "laptop", "tunnel_key": "3p7bfXt9wbTTW2HC7OQ1Nz+DQ8hbeGdNrfx+FG+IK08=" }
```

`name`: 1 to 63 characters, lowercase letters, digits, hyphens, no hyphen at either end. It is a wish; the admin can change it. `tunnel_key`: the public X25519 key in base64. Answer:

```json
{ "device": 1, "state": "pending" }
```

**With a space key**, the device adds `"admission"`: HMAC-SHA256 in 64 lowercase hexadecimal digits, with the 16 bytes of the secret as the key, about these four lines, with a line feed between them and none at the end: `MeshNet admission v1`, the server key, the path id, and the tunnel key, written as elsewhere. For the key above, a path id of 32 bytes `03` and a tunnel key of 32 bytes `04`, it is `a2fc5b68039ab1361f7a13c6d2e11b85ce8e04c54632f03520fb4986d5fce875`. **Never send the secret itself.** If the space lets in whoever has the key, a device that is new or waits is `approved` at once, perhaps with another name than it wished for, unless too many came within the hour. A code that does not fit is no error: the device waits for the admin. One that was rejected or removed stays so.

`state` is `pending`, `approved`, `rejected` or `removed`. Asking again is safe and changes nothing. A device cannot replace its tunnel key: new keys mean a new device.

The device shows its **fingerprint** to the person in front of it: the first 10 bytes of SHA-256 over `MeshNet device fingerprint v1`, a zero byte, the 32 bytes of the path id and the 32 bytes of the tunnel key, written as `0bfc-3b74-63db-366b-49de`. It calculates this itself, because the comparison is there to catch a wrong answer from elsewhere.

## GET /v1/device/snapshot

With `?after=<generation>.<version>` of the snapshot in use, the answer comes when there is another one, or after 25 seconds without news. News are held back for half a second, because changes often come in groups; the answer then contains all of them. Without `after` it comes at once. So use `after` to follow the network: a device that does cannot reach the request limit.

| Status | Meaning |
|---|---|
| 200 | A snapshot. The header `meshnet-signature` holds 64 bytes in base64 |
| 204 | Nothing new. Ask again. **This does not renew the lease** |
| 403 | Not a member, see below |
| 503 | `server_went_back`: `after` names a higher version than this server ever gave out in this generation. An old backup was probably put back. Keep the snapshot in use until its lease ends, and ask again every few minutes |

```json
{
  "format": 2,
  "network": { "name": "home", "prefix": "10.77.0.0/24" },
  "device": { "id": 1, "name": "laptop", "path_id": "8139...b394", "address": "10.77.0.2", "publishes": [] },
  "generation": "9f3c5a0b7d21e846",
  "version": 5,
  "request": "5d0c1f7e3b9a48d2a6e4c0917b3f5d28",
  "issued_at": 1798628400,
  "lease_seconds": 86400,
  "stun_server": "203.0.113.1:3478",
  "relay": { "address": "203.0.113.1:8080", "name": "my-relay", "tls": ["sha256:80fdbee8fdaafb5ed877aeb72720910ce411e50d63af59e355f82a2b07492b20"] },
  "peers": [
    { "id": 2, "name": "desk", "tunnel_key": "3p7b...K08=", "path_id": "3315...0d9d", "address": "10.77.0.3" }
  ],
  "rules": [
    { "source": 1, "destination": 2, "service": "tcp/443" },
    { "source": 1, "destination": { "gateway": 2, "prefix": "192.168.10.50/32" }, "service": "tcp/80" }
  ]
}
```

`stun_server` and `relay` can be `null`. `relay.tls` says the same as in an [agent's config](../../crates/engine/examples/laptop.toml): a list of one or more certificate fingerprints, or the text `"public-ca"`, or the text `"none"`. `peers` are only the devices that share a rule with this one. `service` is `tcp`, `udp`, `ping`, `tcp/443` or `udp/5000-5010`. `destination` is the number of a device, or an object for machines behind one, see [below](#networks-behind-a-gateway). `device.publishes` is not empty only on a gateway.

### Before using a snapshot

Refuse it, and keep the one in use, unless all of this holds:

1. The signature is the server's, over the text `MeshNet snapshot v1`, a zero byte, and the body **exactly as received**.
2. `format` is known, and so is every field. An unknown field may be a limit that you would otherwise ignore.
3. `device.path_id` is your own.
4. `request` is the nonce of the request you sent. Otherwise somebody may be handing out an old answer.
5. If `generation` is the one you have, `version` is not lower. Another generation is fine: the admin has restored a backup. Remember the newest one of each space for as long as the program runs, also if the device leaves the space and comes back.

`SignedSnapshot::open_answer` does all five. After a refusal, wait a few seconds before asking again.

### Networks behind a gateway

A gateway ([decision 0007](../../docs/dev/decisions.md#0007-the-subnet-gateway-the-linux-kernel-forwards-the-engine-decides)) is a member that leads others to machines without MeshNet. A `prefix` is a block of private IPv4 addresses; one machine is a `/32`.

| Where | Meaning |
|---|---|
| `device.publishes` | This device is the gateway to these networks. That alone permits nothing |
| `"destination": 2` in a rule | Device 2 itself, and nothing behind it |
| `"destination": { "gateway": 2, "prefix": "..." }` | Only these machines, and **not device 2 itself**. If `source` is this device, it sends packets for them to device 2. If `gateway` is this device, it passes them on |

A visitor is not told how large the network is. The machines in its own rules are all it needs. They can overlap: a rule for `192.168.10.50/32` and another one for `192.168.10.0/26`. `Snapshot::networks_behind` gives a list without overlaps that covers exactly them. Each address has at most one gateway.

**The server alone must not be able to do the following. A device refuses it, or asks the person who runs it:**

1. **Be a gateway.** Whoever controls the server could otherwise open the home network of every member. Pass packets on only into networks that somebody has allowed *on this device*. A permission for a network covers every part of it.
2. **Send packets for public addresses to a gateway.** The server hands out only blocks inside `10.0.0.0/8`, `172.16.0.0/12` and `192.168.0.0/16`.

**Leave out what does not work, and use the rest.** That is the network or the prefix, with the rules about it, and never the whole snapshot: it may also say that somebody was removed. Do so, and tell the person at the device, if

- one of the two points above is not fulfilled,
- this computer has a network of its own with these addresses,
- the prefix contains an address that the device needs to build the tunnel: that of the relay, of the STUN server, or **of this server**. Leave out such a *rule* before you make the list of networks, or a wide one that is no good hides a small one that is. The server refuses rules about the first two if it knows their addresses. It cannot know a name's, nor under which address devices find itself.

**When rules change, the routes do too.** Add the new ones before you take old ones away, or packets go out unencrypted in between. And do not let packets for a machine leave by the ordinary way just because its rule is gone. Programs still have open connections, and would go on talking to whoever has that address in the local network. How long to hold them back is not settled yet.

The server does not know what a device has left out. "Published" is what the admin wants, not what works.

### The lease

A snapshot may be used for `lease_seconds`, counted **from the moment the request was sent**, with a clock that nobody can set **and that goes on while the device sleeps**. On Linux that is `CLOCK_BOOTTIME`. `CLOCK_MONOTONIC`, and so `Instant` in Rust, stands still during sleep: a laptop that sleeps most of the time would accept a removed device for days. After the lease the device must stop its connections. To renew, ask without `after` when half of the time is over. Applying the same version again changes nothing.

A snapshot stored on the device can be checked again with `SignedSnapshot::open_stored`. Then points 4 and 5 cannot be checked, and only `issued_at` tells the age.

### Not a member

`403` with `not_registered`, `pending`, `rejected` or `removed`. Ask again every few seconds while pending. This answer is not signed, so it is no reason to delete anything. It does not have to be: a removed device loses access because the *others* stop accepting it.

## Errors

```json
{ "error": "clock", "message": "the time of this request is ...", "server_time": 1798628400123 }
```

| Status | `error` | What to do |
|---|---|---|
| 400 | `bad_request` | A mistake in the program |
| 401 | `signature` | Wrong server key, or a proxy changes the path, or the admin has deleted this space |
| 401 | `clock` | Sign again with `server_time` |
| 401 | `repeated` | Every request needs a new nonce |
| 404 | `no_such_page` | A mistake in the program, or a proxy changes the path |
| 405 | `wrong_method` | A mistake in the program |
| 408 | `too_slow` | The body did not come within 5 seconds |
| 409 | `other_tunnel_key` | Make both keys anew |
| 413 | `bad_request` | The body is larger than 16 KiB |
| 429 | `too_many_requests` | More than 256 in about a minute. Wait |
| 429 | `too_many_pending` | 100 devices are waiting already. Tell the admin |
| 500 | `internal` | Try again later |
| 503 | `server_went_back` | See above. Tell the person at the device that the admin has to act |

## Reserved for later

A report from the device: which snapshot it uses, and which networks it has left out and why.

Format 1 had no networks behind gateways. No released program knows it.
