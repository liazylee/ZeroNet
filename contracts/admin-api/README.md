# Contract: admin and control server

What the admin can do over HTTP. Served by `apps/control`; the page in `apps/web-admin` uses all of this. Background: [architecture](../../docs/dev/architecture.md). HTTP/1.1 with JSON, times in seconds since 1970.

## Who may ask

| Who | May | How they show it |
|---|---|---|
| The holder of the admin token | Everything | The token through TLS, or signed requests |
| An [account](#accounts) with the role `admin` | The same | Signed requests |
| An account with the role `user` | Make up to 5 networks, and everything about those. Any other one does not exist for it: 404 `no_such_network` | Signed requests |
| Somebody with an [invitation](#accounts) | Make one account, or give one a new password | Signed requests |

The token is what `meshnet-control init` showed:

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

**On the server itself there is a second way**, without TLS: the address `admin_listen` or the Unix socket `admin_socket` in `control.toml`, `127.0.0.1:8071` in a new folder. It serves the web page and everything below, and nothing for devices. The server refuses to start if other computers could reach that address. From elsewhere, use an SSH tunnel.

**It does not accept the token**, because nothing there tells you who has the port. Both sides show that they know it instead. All codes are HMAC-SHA256 in 64 lowercase hexadecimal digits, and the key is the SHA-256 of the token, 32 bytes.

```text
authorization: MeshNetPage <time>.<nonce>.<code>        in the request
meshnet-proof: <code>                                   in the answer
```

An account signs with the key made from its [password](#accounts), and an invitation with its own. Everything else is the same, but the header says who it is:

```text
authorization: MeshNetAccount <name>.<time>.<nonce>.<code>
authorization: MeshNetInvitation <id>.<time>.<nonce>.<code>
```

The time is in milliseconds since 1970, the nonce 32 lowercase hexadecimal digits, new for each request. The codes are about these lines, with a line feed between them and none at the end:

| Request | Answer |
|---|---|
| `MeshNet admin request v1` | `MeshNet admin answer v1` |
| time | nonce of the request |
| nonce | status, such as `200` |
| method, such as `GET` | SHA-256 of the body, in hexadecimal digits |
| path and query exactly as sent | |
| SHA-256 of the body, in hexadecimal digits, also if it is empty | |

Believe no answer without the right code, not even a refusal. **The server gives a code only to whoever has sent a right one**: a code made with somebody's password would let strangers try passwords at home. So these have none: 401 `not_admin`, 429 `too_many_tries`, 408 and 413, and 404 `no_such_page` or 405 for a page that does not exist. **A proxy in front of it has answers of its own**, such as 429, 502 or a page that looks for robots. They mean "no answer, try again". Only a 401 without the right code says that the token or password may be wrong, and it does not say whether there is such an account. After 10 wrong codes for one name within a minute, the right one is refused too until the minute is over, with 429 `too_many_tries`. The token has no such limit. If the refusal is `clock`, sign again with its `server_time` and a new nonce, as [devices do](../device-sync/README.md#every-request-is-signed).

An example: token `meshnet-admin-example`, time `1798628400000`, nonce `000102030405060708090a0b0c0d0e0f`, `POST /v1/admin/rules?x=1` with the body `{}`. The code of the request begins with `d7f2ef66`, and that of the answer `200` with the body `{}` with `f9562cc9`.

## Networks

One server can have up to 32 networks. They know nothing of each other: the same keys, names and addresses can exist in two of them.

| Request | Body | Answer |
|---|---|---|
| `GET /v1/admin/networks` | | `{ "you": { "name": "alice", "role": "user" }, "networks": [ ... ], "left_out": [ ... ] }`: who asks (`name` is `null` for the token), the status of each network that they may use, for admins the first network first, and for admins a sentence for each file that the server cannot use |
| `POST /v1/admin/networks` | `{ "name": "lab", "prefix": "10.78.0.0/24" }`, and if wanted the two fields of `PATCH` | 201 and its status. It has the settings of `control.toml`, and is served at once. It belongs to the account that has made it, for good |
| `PATCH /v1/admin/networks/{name}` | One or both of `{ "admission": "key", "members_may": ["ping"] }` | The status |
| `GET /v1/admin/networks/{name}/key` | | The [space key](#the-space-key) |
| `POST /v1/admin/networks/{name}/key` | | The same, with a new secret. With the old key, devices can only ask from now on. Members notice nothing |
| `DELETE /v1/admin/networks/{name}` | | 204. Only for a network without members, and never for the first one. The file is moved aside, to `networks/deleted/<name>-<time>.db` |

`admission` says what the [key](../device-sync/README.md#the-space-key) is good for: `"key"` lets in every device that has it, with `"approval"` the admin decides about each one. **A device that was rejected or removed does not come back with the key, but whoever has the key can make a new device.** To lock somebody out, remove the device *and* make a new key.

`members_may` is what every member may do with every other one, without a rule for it: `[]`, `["ping"]` or `["ping", "tcp", "udp"]`. It is not listed among the rules, and says nothing about machines behind gateways. Without these fields, a new network has `"approval"` and `[]`, and so has every network from before.

**All pages below exist for each network**, as `/v1/admin/networks/{name}/...`, for example `GET /v1/admin/networks/lab/devices`. As they stand here, without a name, they mean the first network, the one that `init` made. Its name and its addresses cannot be changed. If the file of one is damaged when the server starts, that network is in `left_out`.

## Accounts

There is no open registration. An admin makes an invitation, and whoever has it chooses a name and a password. The first three rows and the last one are for admins only: others get 403 `not_allowed`.

| Request | Body | Answer |
|---|---|---|
| `GET /v1/admin/accounts` | | `{ "accounts": [ ... ], "invitations": [ ... ] }`. An account has `name`, `role`, `is_locked`, `made_at`, and `networks`, the names of those that it has made. An invitation that can still be used has `id`, `expires_at`, and either `role` or `account`, the other one is `null` |
| `POST /v1/admin/invitations` | `{ "role": "user" }` or `{ "role": "admin" }` for a new account, `{ "account": "alice" }` for a new password | 201 and the invitation, with its text in `invitation`, or covered in `hidden` like [the space key](#the-space-key). It is never told again |
| `DELETE /v1/admin/invitations/{id}` | | 204. It opens nothing any more |
| `GET /v1/admin/salt` | | `{ "salt": "..." }`, for everybody, without a code. Only at the page's address, like the next three |
| `GET /v1/admin/invitation` | | Signed with an invitation: what it is for |
| `POST /v1/admin/invitation` | `{ "name": "alice", "hidden_key": "..." }` | Signed with an invitation: 201, `name` and `role`. That uses it up. For a new password, `name` must be the account's |
| `POST /v1/admin/password` | `{ "hidden_key": "..." }` | 204. Signed by an account, with the key until now |
| `DELETE /v1/admin/accounts/{name}` | | 204. Its networks stay, and from then on only admins may use them |

**An invitation** is `meshnet-invitation-<id>-<64 hexadecimal digits>`. The digits are the 32 bytes of the key that it signs with. It is good once, for seven days. The page takes it from a link, `https://mesh.example.org/#invite=<invitation>`: what stands behind `#` is not sent to any server.

**The key of an account** is PBKDF2 with HMAC-SHA256, 600,000 rounds and 32 bytes, of the password in Unicode's form NFKC. Its salt is `MeshNet account v1`, the `salt` of the server and the name, with a line feed between them. **The server never sees the password**, so it cannot refuse a bad one. Whoever writes another program should ask for 12 characters, as the page does.

**`hidden_key`** is the new key, covered like the space key, with the key that signs the request and its nonce, but about `MeshNet hidden request v1`. If you sign again, for example after `clock`, cover it again with the new nonce.

An example: the salt `fd54a6e62da5581bd81c51020e8d9c2f7fd733c76f2ac53489778e51a48ce64e`, the name `alice` and the password `correct horse battery staple` give the key `ee8a9072817f...125d3`. Covered with the key of 32 bytes `07` and the nonce of the [example above](#is-it-the-right-server), it is `c8c844964238...f7bc3`.

- A new password must be another one: 409 `same_password`. It ends the old one at once, everywhere, and with it all open invitations for or by this account. So does removing the account. `meshnet-control new-admin-token` ends all open invitations.
- **If no answer comes** to a `POST` with `hidden_key`, ask for something with the new key. That shows whether it was done.
- After `meshnet-control restored`, `is_locked` is true for every account: nobody can sign in before they have used an invitation for a new password.

## The space key

[It](../device-sync/README.md#the-space-key) is a secret, so it is not a part of the status. With the token, over TLS, the answer is `{ "key": "mesh.example.org/AQ..." }`. If the server has no TLS there is no key: 409 `no_tls`. Nor if it does not know at which address devices reach it, because it listens on all of them and `control.toml` has no `join`: 409 `no_join`.

**For signed requests the answer is `{ "hidden": "<hexadecimal digits>" }`**, because a proxy may read along. These are the bytes of the key's text, each combined by XOR with one byte of a stream. The stream is one block of 32 bytes after the other, as many as needed: HMAC-SHA256, with the same key as for the codes, about `MeshNet hidden answer v1`, the nonce of the request and the number of the block, which begins with 0, with a line feed between them. A nonce is accepted once, so no stream is used twice.

An example: with the token and the nonce of the [example above](#is-it-the-right-server), the key that the other contract shows is hidden as 176 digits that begin with `f8d02a2c0812f968` and end with `f551eb56c7826d`.

## Pages

| Request | Body | Answer |
|---|---|---|
| `GET /v1/admin/status` | | The network, its `owner` (the account that has made it, or `null`), its version, how many devices are in which state, how many rules and published networks there are, how many addresses cannot be given out yet, `devices_ahead`, `admission`, `members_may`, `join`, the [line](../device-sync/README.md#the-join-line) without the secret of the [key](#the-space-key), and `key_id`: 16 hexadecimal digits that say nothing about the key, and are other ones after it was replaced |
| `GET /v1/admin/devices` | | `{ "devices": [ ... ] }`. Also `?state=pending`, `approved`, `rejected`, `removed` |
| `POST /v1/admin/devices/{id}/approve` | `{ "fingerprint": "0bfc-..." }` | The device, now with an address |
| `POST /v1/admin/devices/{id}/reject` | | The device. Only for one that waits |
| `PATCH /v1/admin/devices/{id}` | `{ "name": "desk" }` | The device |
| `DELETE /v1/admin/devices/{id}` | | The device. Only for a member. Its rules are deleted, and the networks behind it with theirs |
| `GET /v1/admin/published` | | `{ "published": [ ... ] }`: the networks behind [gateways](#machines-behind-a-gateway) |
| `POST /v1/admin/published` | `{ "gateway": 2, "prefix": "192.168.10.0/24" }` | 201 and the network with its `id`; 200 if it exists already |
| `DELETE /v1/admin/published/{id}` | | The network and `"rules": [ ... ]`, those about it. They are deleted too |
| `GET /v1/admin/rules` | | `{ "rules": [ ... ] }` |
| `POST /v1/admin/rules` | `{ "source": 1, "destination": 2, "service": "tcp/443" }` | 201 and the rule; 200 if it exists already |
| `DELETE /v1/admin/rules/{id}` | | 204 |
| `GET /v1/admin/audit` | | `{ "entries": [ ... ] }`, the newest 100. For older ones `?before=<id>` |

A device:

```json
{
  "id": 1, "name": "laptop", "state": "approved", "address": "10.77.0.2",
  "fingerprint": "7b98-78ab-3ce2-68cc-c5d1",
  "path_id": "8139...b394", "tunnel_key": "3p7b...K08=", "registered_at": 1798628400,
  "seconds_since_asked": 3
}
```

`seconds_since_asked` says when this device last proved to the server who it is. `null`: not since the server started. An agent that follows the network asks every five seconds, other devices at least every 25. It says nothing about whether other devices can reach it.

`devices_ahead` in the status is a list of device numbers, normally empty. These members have proved that they hold a newer version than the server knows: an old backup was put back, and `meshnet-control restored` was forgotten. The list starts empty whenever the server starts.

An audit entry. `actor` is `admin` for the token, `account alice`, `device 3`, or `console` for a command on the server. What happens to accounts and invitations is in the log of the first network. `version` is the version of the network after this. Several entries can have the same one: if a gateway is removed, each of its networks has an entry too.

```json
{ "id": 7, "at": 1798628400, "actor": "admin", "action": "rule added",
  "detail": "rule 1: laptop (device 1) -> desk (device 2) tcp/443", "version": 5 }
```

## Machines behind a gateway

A camera cannot run MeshNet. A member beside it can lead others there; it is the gateway ([decision 0007](../../docs/dev/decisions.md#0007-the-subnet-gateway-the-linux-kernel-forwards-the-engine-decides)). That takes two steps, and the first one permits nothing:

```json
POST /v1/admin/published   { "gateway": 2, "prefix": "192.168.10.0/24" }
POST /v1/admin/rules       { "source": 1, "destination": { "gateway": 2, "prefix": "192.168.10.50" }, "service": "tcp/443" }
```

In a rule, `destination` is a number for a device, or an object for machines behind one. **The two never include each other**: the rule above does not open device 2, and `"destination": 2` opens nothing behind it. For one machine you can write just its address; the answer always says `192.168.10.50/32`.

- **Name single machines.** A rule for the whole network includes the gateway's own address in it, such as `192.168.10.10`, and with it all services of that computer.
- Only private addresses can be published: blocks inside `10.0.0.0/8`, `172.16.0.0/12` and `192.168.0.0/16`. No two published networks may overlap, not even behind one gateway, nor may one overlap the virtual network.
- A published network cannot be changed. To make it larger, or move it to another gateway, withdraw it and publish the new one. **That deletes the rules about it.** The answer contains them; to add one again, send it without its `id`. The log has them too, and also those about the networks of a gateway that is removed. Visitors can notice the time in between.
- **Published does not mean that it works.** The gateway must be on, plugged into that network, and allowed to do this by whoever runs it. The server does not hear about any of that yet.
- A visitor learns only which machines its own rules name, not how large the network is.
- A rule must not include the address of the relay or the STUN server. If you move one of them into such a rule later, the server says so when it starts, and devices leave that rule out.

## What to rely on

- When an answer says that something was changed, it is on the disk, together with its audit entry. If no answer comes, simply ask again: a repeated request changes nothing and returns what there is. (Three exceptions: what is already deleted gives 404, a network that exists already gives 409 `name_taken`, and each `POST` for a new key makes another one. Ask with `GET` which one counts.)
- **Approving needs the fingerprint**, as the device itself shows it. The server compares, so nobody can approve another device by mistake or because the list changed in the meantime.
- Approving works from every state. A device that was removed comes back with a new address and without its old rules.
- A rule allows `source` to use `service` on `destination`. Everything else is forbidden. Both must be members; `destination` can also be [machines behind one](#machines-behind-a-gateway).
- Every change reaches the devices that wait after about half a second. Those that cannot be reached go on until their lease ends.

## Errors

```json
{ "error": "wrong_fingerprint", "message": "the fingerprint is not the one of device 1. ..." }
```

| Status | `error` |
|---|---|
| 400 | `bad_request`, `bad_name`, `bad_prefix` (of a new network) |
| 401 | `not_admin`; for signed requests also `clock`, `repeated` |
| 403 | `not_allowed`: only for admins |
| 404 | `unknown_account`, `unknown_invitation`, `unknown_device`, `unknown_rule`, `unknown_network` (a published one), `no_such_network`, `no_such_page` |
| 405 | `wrong_method` |
| 408 | `too_slow`: the body did not come within 5 seconds |
| 409 | `wrong_fingerprint`, `wrong_state`, `name_taken`, `too_many_networks`, `too_many_of_yours` (5 networks for a `user`), `too_many_today` (20 made in a day), `account_name_taken`, `other_account` (the invitation is for a new password of another one), `replaced_meanwhile` (the password or token that signed this, before it was done), `same_password`, `no_account` (the token has no password), `has_members`, `first_network`, `no_tls`, `no_join`, `tunnel_key_taken`, `no_address`; for networks behind a gateway `overlap`, `not_published`, `hides_server` |
| 413 | `bad_request`: the body is larger than 16 KiB |
| 429 | `too_many_tries`, see [above](#is-it-the-right-server); `too_many_requests`: 10,000 in a minute |
| 500 | `internal`: the server's own log says more |

## Reserved for later

A network for several accounts, rights between `user` and `admin`, and whether a published network really works.
