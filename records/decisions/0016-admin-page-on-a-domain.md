# 0016: The admin's page on a public domain, and a relay with a name

**Status:** accepted, 2026-12-31. Replaces one answer of [0013](0013-admin-page-and-networks.md): the page may be on the internet. **Feature:** `apps/web-admin`, `apps/control`, `deploy/single-vps`

## Question
The page could be opened only through an SSH tunnel. Its owner wants `https://mesh.example.org`, behind Cloudflare like their other sites. And devices should know the relay by a name, so that a move to another server changes one entry in the DNS.

## Compared

| How to sign in from the internet | For | Against |
|---|---|---|
| **The same signed requests, and a browser that may keep the key** | The token is never sent, so neither Cloudflare nor nginx reads it. Another website can make no request, because a browser signs nothing by itself. The server stays as it is | The token is long: it must be pasted once in each browser |
| A password and a cookie | What people know | Cloudflare reads the password. Needs slow hashes, limits, sessions and protection against forged requests |
| Cloudflare Access | A login by somebody who knows how | Works only with that company, and it could always let itself in |

| Where the relay's name leads | For | Against |
|---|---|---|
| **A name of its own that is not proxied** ("DNS only") | The relay and STUN work as they are | The server's address can be read from the DNS |
| Through the proxied domain, as a WebSocket | No second name, port 443 | Every packet goes through Cloudflare. STUN cannot, so devices find no direct path |

## Decision
The options in bold.

- **nginx passes on exactly the page's four files and `/v1/admin/`**, to a Unix socket in a folder that only the control server can change (`admin_socket`). A port would go to whichever account on the server takes it while the control server is off, and that one could show a page of its own at the real address, where the browser keeps the key. The socket and the port for the tunnel accept signed requests only. The devices' address, which accepts the token itself, stays unreachable from outside.
- **"Stay signed in on this browser"** keeps the key made from the token in the browser's own store, as one that no script can read out, only use. It is offered only over HTTPS: at `localhost` the next program with that port would find it. Only signing out deletes it: a proxy that answers for a server that restarts says nothing about the token.
- **nginx limits how often one visitor can ask**, by the visitor's address. Cloudflare names it in a header, and nginx believes that only from Cloudflare's own addresses. The token has 256 bits, so guessing is hopeless. The limit is against wasting the server's time, and leaves room for one click that makes a hundred rules.
- **STUN by name is looked up by the server**, at the start and every five minutes, and devices still get an address. So installed agents need no update. Only public IPv4 addresses count: many systems call their own name `127.0.1.1`. The address in use stays while it is among the answers, and when there is no answer. The server starts in any case, if need be without STUN.
- **The installers are on the same domain**, under `/download/`, so that the page can link to them.

## What this does not solve
- **Whoever can change the page on its way can take the token when it is typed.** Cloudflare can, and so can somebody who takes over the server or the Cloudflare account. Through the SSH tunnel, which still works, only the server can.
- One token for everybody and everything. If a browser that is signed in is stolen, make a new token: `meshnet-control new-admin-token`. A program that can read the browser's files can probably take the stored key.
- The relay's certificate and the control server must move along when the relay's name leads to another server.
