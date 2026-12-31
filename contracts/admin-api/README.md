# Contract: admin and control server

What the admin can do over HTTP. Built by [feature 06](../../docs/features/06-control-server.md). HTTP/1.1 with JSON, times in seconds since 1970.

## Who is the admin

Whoever sends the token that `meshnet-control init` showed:

```text
authorization: Bearer meshnet-admin-<64 hexadecimal digits>
```

Never put it in an address or on a command line, where others can see it. A token in the address (`?token=`) is not accepted.

## Is it the right server?

Whoever gets the token rules the network, so check that before sending it. The server's certificate is `tls.crt` in its folder. It is public: copy it to where you work. It always says `meshnet`, wherever the server runs. Take its key out:

```sh
openssl x509 -in admin.crt -pubkey -noout > admin.pub
```

With curl, one file that only you can read holds everything:

```text
silent
show-error
cacert = "admin.crt"
pinnedpubkey = "admin.pub"
connect-to = "::203.0.113.1:8070"
header = "authorization: Bearer meshnet-admin-..."
```

```sh
curl -K admin.curl https://meshnet/v1/admin/status
```

**Do not leave out `pinnedpubkey`.** With `cacert` alone, curl also believes the authorities that your computer trusts anyway, for example one of your company, and each of them can make a certificate for `meshnet`. **Never use `-k` without it:** that sends the token to whoever answers. If the server gets a new certificate, do this again. Each connection carries one request, and the server ends slow ones, see [the other contract](../device-sync/README.md#the-join-line).

## Pages

| Request | Body | Answer |
|---|---|---|
| `GET /v1/admin/status` | | The network, its version, how many devices are in which state, how many addresses cannot be given out yet, and `devices_ahead` |
| `GET /v1/admin/devices` | | `{ "devices": [ ... ] }`. Also `?state=pending`, `approved`, `rejected`, `removed` |
| `POST /v1/admin/devices/{id}/approve` | `{ "fingerprint": "0bfc-..." }` | The device, now with an address |
| `POST /v1/admin/devices/{id}/reject` | | The device. Only for one that waits |
| `PATCH /v1/admin/devices/{id}` | `{ "name": "desk" }` | The device |
| `DELETE /v1/admin/devices/{id}` | | The device. Only for a member. Its rules are deleted |
| `GET /v1/admin/rules` | | `{ "rules": [ ... ] }` |
| `POST /v1/admin/rules` | `{ "source": 1, "destination": 2, "service": "tcp/443" }` | 201 and the rule; 200 if it exists already |
| `DELETE /v1/admin/rules/{id}` | | 204 |
| `GET /v1/admin/audit` | | `{ "entries": [ ... ] }`, the newest 100. For older ones `?before=<id>` |

A device:

```json
{
  "id": 1, "name": "laptop", "state": "approved", "address": "10.77.0.2",
  "fingerprint": "7b98-78ab-3ce2-68cc-c5d1",
  "path_id": "8139...b394", "tunnel_key": "3p7b...K08=", "registered_at": 1798628400
}
```

`devices_ahead` in the status is a list of device numbers, normally empty. These members have proved that they hold a newer version than the server knows: an old backup was put back, and `meshnet-control restored` was forgotten. The list starts empty whenever the server starts.

An audit entry. `version` is the version of the network after this:

```json
{ "id": 7, "at": 1798628400, "actor": "admin", "action": "rule added",
  "detail": "rule 1: laptop -> desk tcp/443", "version": 5 }
```

## What to rely on

- When an answer says that something was changed, it is on the disk, together with its audit entry. If no answer comes, simply ask again: a repeated request changes nothing and returns what there is. (A rule that is already deleted gives 404.)
- **Approving needs the fingerprint**, as the device itself shows it. The server compares, so nobody can approve another device by mistake or because the list changed in the meantime.
- Approving works from every state. A device that was removed comes back with a new address and without its old rules.
- A rule allows `source` to use `service` on `destination`. Everything else is forbidden. Both must be numbers of members. A machine or network behind a gateway is refused: snapshots cannot carry that yet.
- Every change reaches the devices that wait after about half a second. Those that cannot be reached go on until their lease ends.

## Errors

```json
{ "error": "wrong_fingerprint", "message": "the fingerprint is not the one of device 1. ..." }
```

| Status | `error` |
|---|---|
| 400 | `bad_request` |
| 401 | `not_admin` |
| 404 | `unknown_device`, `unknown_rule`, `no_such_page` |
| 405 | `wrong_method` |
| 408 | `too_slow`: the body did not come within 5 seconds |
| 409 | `wrong_fingerprint`, `wrong_state`, `name_taken`, `tunnel_key_taken`, `no_address` |
| 413 | `bad_request`: the body is larger than 16 KiB |
| 500 | `internal`: the server's own log says more |

## Reserved for later

Several networks, several admins with different rights, and the approval of networks behind a [gateway](../../docs/features/07-subnet-gateway.md).
