# 0010: TLS for the control server

**Status:** accepted, 2026-12-30. **Feature:** `apps/control`, `crates/control-domain`

## Question
Whoever is on the way to the control server could read the admin's token. How do devices and the admin recognise the server, when it may have no domain name?

## Compared

| How a device recognises the server | For | Against |
|---|---|---|
| **SHA-256 of its own certificate, in the join line** | The same as for the relay ([0008](0008-relay-tls.md)), with the same code; works with a bare address, `curl` and browsers | The join line gets longer; a new certificate means a new line for every device |
| The certificate uses the server's Ed25519 key, which the join line has already | Nothing new in the line | Browsers do not accept Ed25519 certificates, so the planned web page could never use it |
| The server's key signs the certificate, in an extension of it (as libp2p does) | Certificates can change unnoticed | Our own reader for certificates, in the most delicate place |
| No check, because snapshots are signed anyway | Simplest | Somebody in between reads names, addresses and rules, and gets the admin's token |

| Who answers connections | For | Against |
|---|---|---|
| `axum::serve` with a listener that does TLS | A few lines | Cannot set a time limit for the head of a request, nor limit the number of connections |
| **A loop of our own, with hyper** | Both limits, in about 40 lines; hyper is below axum already | 40 lines |

## Decision
The options in bold. The join line is `https://host:port#<server key>,sha256:<fingerprint>`. With `public-ca` in its place, a public authority must confirm the certificate. `http://` means no encryption. Nothing after the key is an error: a line that lost its end while it was copied must not succeed with another check than the admin meant. (At first it meant `public-ca`. The independent check found that whoever gets a public certificate for the name could then play the server.)

TLS is what happens if nobody says anything. `--listen-without-encryption` switches it off, for a proxy on the same computer or for experiments. The files `tls.key` and `tls.crt` lie in the server's folder, so a backup of the folder has them.

Every connection carries one request. That costs a device one handshake every 25 seconds. In return, each connection has an end that can be calculated, and no client can keep a place by asking slowly for ever.

## What this does not solve
A stranger can still take all places for some seconds at a time, again and again. There is no limit for each address, because a whole office can be behind one.

A new certificate must be told to each device by hand. This is rarely needed: whoever could read `tls.key` could read the server's own key beside it, and then only a new network helps.

## Revisit if
The server moves or changes its certificate often. Then a snapshot can carry the next join line, since the server signs it.
