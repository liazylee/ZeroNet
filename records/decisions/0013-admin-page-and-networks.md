# 0013: A web page for the admin, and several networks on one server

**Status:** accepted, 2026-12-31. **Feature:** `apps/web-admin`, `apps/control`, `apps/relay`, `deploy/single-vps`

## Question
Somebody should create a network in a browser, hand out one line, approve devices and say who may do what. One server had one network, made on the command line. The admin's interface could be reached from the server itself only, and the relay learned of a change only from the script `meshnet-admin`.

## Compared

| Several networks | For | Against |
|---|---|---|
| **A database for each, in one program** | Nothing in one can touch another: each has its own key, version, log and constraints. The schema stays as it is | A question across networks reads several files |
| A column `network` in each table, as [0006](0006-control-server.md) expected | One file, one transaction | Every query, trigger and test changes, and each one that forgets the column mixes two networks |
| A server for each network | Nothing to build | A page cannot start servers. Ports, services and a proxy entry for each |

| Which network does a device mean? | For | Against |
|---|---|---|
| **The one whose key it signed for** | The join line and the protocol stay the same, and so do installed agents | The server tries the keys one after the other, so there must be a limit: 32 |
| A name in the path or a header | One look | A new join line, a new version of the contract, and all devices need an update |

| How the admin reaches the page | For | Against |
|---|---|---|
| **A second port without TLS, on this computer only, through an SSH tunnel** | Nothing new can be reached from the internet, and the browser shows no warning | A command to type first |
| The port for devices, with its own certificate | One port | The browser warns each time, and people learn to click it away |
| The public domain | Open it anywhere | A proxy such as Cloudflare reads the admin token. One mistake in the page or in nginx is a mistake on the internet |

| How the page proves who asks | For | Against |
|---|---|---|
| **Requests and answers signed with the admin token** (HMAC, see below) | It never leaves the page, whoever has the port. A browser signs nothing by itself, so no other website can act for the admin | Our own small protocol. Long, and typed again after each reload |
| The admin token, sent with each request | The interface stays the same | Without TLS, whoever has the port gets it |
| Password and cookie | What people know | Slow hashes, limits for attempts, protection against forged requests |

| How the relay hears of a change | For | Against |
|---|---|---|
| **The server writes a file, the relay looks at it each second** | A few lines on both sides. No restart, so nobody is interrupted. If one of them is away, the other goes on | Both on one computer |
| The relay asks the server | Works between computers | Another client with a key, and an answer that must be signed |
| A restart with new arguments, as before | Exists | Cuts every connection, and only `meshnet-admin` did it |

## Decision
The options in bold. The page is plain JavaScript without a build step or a library, and part of the program. So it always fits to the server that serves it, and whoever learns from it can read all of it.

- **The first network stays where it is**, `control.db`, and keeps the admin's token. Further ones are `networks/<name>.db`. In place of its hash they have the one of a token that nobody has seen. If such a file is ever used alone, nobody gets in until somebody makes a new token.
- **Pages without a network's name mean the first one**, so scripts from before still work.
- **`admin_listen` accepts only addresses of this computer.** Another one is an error, not a warning.
- **The page's address accepts signed requests only**, and the devices' address, which has TLS, the token only. So no other program gets used to sending the token without TLS. A request is accepted once and only within a minute of its time, by the same guard as for devices.
- **The key is the token's hash**, because the server has nothing else. So whoever can read `control.db` can sign. That person has the server's own key as well.
- **A further network whose file is damaged is left out**, with a warning, and the others start. If it is only busy, or the disk has a problem, the server does not start, and systemd tries again. A damaged `control.db` still stops everything, because nobody would know the admin.
- **The relay's list is a file with public keys**, readable for every account on the server. Before, they stood in the list of processes for all to see.
- **Approving is one click, "same fingerprint".** On the command line the admin must type it. In the page that would lead to copying it from the line above, which checks nothing. The page sends the fingerprint that it showed, so at least the list cannot change in between.
- **Next to it is a check mark, set in advance: ping between the new device and all members.** A new member who can reach nobody looks like a fault. Everything else still needs a rule made by hand.

## What this does not solve
- A person can click without comparing.
- One token rules all networks. There are no separate persons.
- The page cannot delete a network.
- Another account on the server can take the page's port while the server is off, and show a false page to whoever opens it then. The relay cannot, because systemd (`IPAddressDeny=localhost`) keeps everything on `127.0.0.1` away from it, in both directions. `SocketBindDeny=` was the first idea. Ubuntu 24.04 accepts it, says nothing, and does nothing.
- A device is in one network at a time.

## What was revised
An independent test on the same day found that an open page gave the token to any program that took its port. This decision had named only the false page that *asks*. The first repair let the server prove that it knows the token before each request. The second look found that a program in between can pass the proof on: `localhost` is also `[::1]`, where our server does not listen. It also found the token in what the tab stores, readable for the next page at that address. Hence the signatures, and a key that is only in memory.

A double click approved a second device unseen, because the next one had moved under the mouse. Now the page ignores buttons for a second after something has moved, and shows them pale. A confirmation for each device was the alternative, but people learn to click that away too.

It also found that one damaged file kept all networks from starting, although "nothing in one can touch another" is the reason for having several.

## Revisit if
The relay moves to another computer: then it must ask the server. Several people administer: then persons, sessions and a log with names. The page shall be on the internet: then a login of its own, and not this token.
