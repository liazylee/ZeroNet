# Decisions

What was chosen, what was rejected and why, and when to think again. Comments in the code name the numbers. A new decision gets the next number. If one is revised, change it here and say what it replaced. The long versions with all tables: `git show docs-archive-2027-01-01:records/decisions/<file>`.

## 0001 Tunnel library: boringtun 0.7

WireGuard as bytes in, bytes out, without socket or card, so one tunnel works directly and over a relay. Hidden behind our own small API in `crates/tunnel`.
**Rejected:** snow (we would write replay protection and rekeying), quinn (its own idea of paths), gotatun-noise (three weeks old then), defguard_boringtun and NepTUN (small user base; not on crates.io).
**Again if** ARM64 is a target, or a boringtun bug stays open. gotatun-noise is next, same protocol.

## 0002 Path finding and relay: our own

Small STUN client, own path logic without I/O or clock, own relay as WebSocket in TLS. Start on the relay, probe direct beside it, move after good probes. On Linux `rustix` lets routers split our UDP packets, or a firewall that drops "packet too big" makes full packets vanish while probes pass.
**Rejected:** ICE crates (hide what we want to learn), TURN (rights per IP, not per device), a UDP relay (useless where UDP is blocked), iroh-relay (its own identities).
**Again if** several network cards or IPv6 make candidates messy (crate `is`), or the relay is too slow (QUIC datagrams).

## 0003 Addresses and rules: allow only, by device

`ipnet`, standard collections, and a scan through the sender's rules. Only "allow", so order cannot matter. Rules name devices, so a reused address inherits nothing; released addresses rest. An answer needs no rule, except that a SYN never is one. Changed rules: new ones first, all old ones in one call, rules of a new or changed device last.
**Again if** there are tens of thousands of prefixes. With 299 rules per source a decision took 0.2 to 1.1 µs.

## 0004 Two keys for each device

X25519 tunnel key = who you are. Ed25519 path key = address on the relay and signature of requests. Independent, listed together. The probe secret is derived from both tunnel keys (DH + HKDF) with all four public keys mixed in.
**Rejected:** one key or one seed for both (both roles leak together), a probe secret from the server (it could steer paths).
**Again if** the control server shall not be trusted fully: then the path key signs the tunnel key, as Tailscale's Tailnet Lock.

## 0005 The agent: one loop owns the engine

One task owns tunnel and firewall, so there is no gap between check and use, and no locks. `tun-rs` for the card: it loads `wintun.dll` from an exact path. Queues drop and count. A new config is checked completely or not used. The log has a thread of its own (`Lines`), after Ctrl-S had stopped all traffic. The program does not wait for its runtime at the end, so whatever must be put back is waited for by name.
**Rejected:** locks around shared state, a task per peer.
**Again if** encryption fills one core below the speed we need.

## 0006 The control server: SQLite, signed requests, whole snapshots

One SQLite file with the important rules as constraints. Devices sign every request with the path key; no sessions. The admin has one random token, only its hash is stored. Devices get whole signed snapshots with a lease (24 h). Approval needs the fingerprint. A snapshot repeats the nonce of the request, or old answers could stretch a lease. Tunnel keys are unique among *members* only, or a stranger could register yours first. `restored` always makes a new token, refuses what does not fit the log, and shows the last change for the admin to judge.
**Rejected:** PostgreSQL (a second service), redb (no constraints), mTLS (ends at the first proxy), password and cookie.
**Not solved:** the server is trusted completely.
**Again if** a second server is needed for availability: SQLite and the nonces are tied to one process.

## 0007 The subnet gateway: the Linux kernel forwards, the engine decides

Own nft table `ip meshnet`, forwarding for two cards only, masquerade. The kernel's rules say only *where* a forwarded packet may go. How a card was before is noted in its own `tag`, which dies with the card. (A file in `/run` outlived what it described: three bugs.) Foreign firewalls are recognised and the exact command is printed; their rules are never touched. Published networks never overlap. On a bridge the way out by the same card stays open, because the rule cannot tell it from switching.
**Rejected:** our own TCP/IP stack (only TCP and UDP), inserting into Docker's chains.
**Again if** a gateway on Windows or macOS is needed: then our own stack. Or if sites with equal addresses are common: then translation.

## 0008 TLS for the relay: a pinned certificate

rustls + ring, TLS 1.3 only. The relay makes one certificate without an end, devices hold its SHA-256, several are allowed for a change. `public-ca` is the second choice. No `tls` in a config is an error. No resumption, as that would skip the check. The signature is checked besides the fingerprint, since a certificate is public.
**Rejected:** a private CA (one more secret), raw public keys (ordinary tools cannot look), native-tls.
**Login is not bound to the TLS session:** with a pin there is no middle. Bind it if two relays ever share a name.
**Again if** the tunnel becomes post-quantum, or rustls drops ring: one function in `crates/tls`.

## 0009 Local status: one document, then close

Unix socket or named pipe; the agent reads nothing, so there is nothing to attack. The loop writes the text once a second, a task hands out copies. Every local user may read it. Places that only an administrator can fill (`/run/meshnet`, `ProtectedPrefix\Administrators`). Facts in the document, advice in `meshnet`. It never shows the fingerprint of a false relay, because people would copy it.
**Rejected:** TCP on localhost (every web page could try it), HTTP over the socket.

## 0010 TLS for the control server: the pin is in the join line

`https://host:port#<server key>,sha256:<pin>` or `,public-ca`. Nothing after the key is an error: it meant `public-ca` once, and then whoever had a public certificate could play the server. Own loop with hyper instead of `axum::serve`, for time limits on the head and the number of connections. One request per connection, so each has an end.
**Rejected:** a certificate with the Ed25519 server key (browsers refuse it), no check because snapshots are signed (the token would leak).

## 0011 Networks behind gateways in the control server

The admin publishes, a rule opens single machines, and a visitor hears only of machines in its own rules. In JSON a device is `2`, a machine behind it `{"gateway": 2, "prefix": "..."}`, so nobody can misread one as the other. Withdrawing deletes the rules with it; the answer and the log show them. Private addresses only. A published network is never changed.
**The agent's half is not built:** permission on the gateway itself (or the server could open members' homes), leave out single networks and never the whole snapshot, add new routes before removing old ones, hold packets back when a rule is gone. See the [contract](../../contracts/device-sync/README.md#networks-behind-a-gateway).
**Again if** devices report to the server, or one network needs two gateways.

## 0012 The agent follows the server

A full snapshot every 5 s: each answer renews the lease, so there is one timer. An outage changes nothing until the lease ends. Only a refusal in the server's own words counts. After the lease: engine stopped, card kept. Nothing is stored; after a start the server must answer first. UDP is sent without waiting, because slow sends on macOS held up the relay. Networks behind gateways are left out.
**Revised on the way:** at first any failure ended the session (an outage of seconds would have ended every connection); then any 403 did (a proxy answers that too); every new version rebuilt the engine (now `apply` in place, 0015); a snapshot we cannot use ended the program (one odd device name could switch off all its peers).
**Not solved:** a refusal is not signed, so whoever controls the proxy can switch devices off.
**Again if** more than a few dozen devices ask: then ask with `after`.

## 0013 Admin's page, and several networks on one server

A database for each network, so no query can mix two. The server finds the network by the key that the request was signed for; join line and protocol stayed the same. Limit 32, as it tries them in turn. Plain JavaScript without build step, part of the program. Requests *and* answers are signed with the token's hash, after a test had shown that any program taking the port got the token, and that one in between could pass a proof on. Buttons do nothing for a second after something has moved, because a double click approved a second device. The relay follows a file, without restart. A damaged network file is left out, and the others start; a damaged `control.db` stops everything.
**Rejected:** a column `network` in each table, a password and cookie, the relay asking the server.
**Again if** the relay moves to another computer (then it must ask). Several people administer since 0019.

## 0014 Spaces with a key

*Space* is the word for people, *network* the one in code and files. The key is one word: server, public key, 16-byte secret, checksum. The device sends an HMAC of the secret and its own keys, never the secret: the proxy reads along. The admin chooses for each space who enters (key or approval) and what members may do (nothing, ping, everything). The latter becomes rules when a snapshot is made, each once and in fixed order. At most 20 enter by themselves in an hour. Rejected and removed devices stay out, but whoever has the key can make a new device: removing somebody means also replacing the key. Spaces from before stayed closed.
**Rejected:** a short number (somebody must translate it and is believed), rules written for each pair.

## 0015 A service that is always there, and an app that only looks

The service runs without a space too. Commands are written down and answered at once. One space at a time; the old one stays until the new one lets us in. Two local places: status (read only) and commands (the system says who asks). Windows and macOS: whoever sits at the computer may command; Linux: root. A pause ends with a restart of the service. The card goes only with pause, leave and the end. Windows: a real service that people may start but not stop, and a pipe right `0x12019B`, because "write" would let others answer in its place. One firewall rule lets in what comes to our virtual address; the space's rules have refused the rest already. App: the system's web view (`wry`), about 2 MB. Installers keep the device's place and go back if the new version does not answer.
**Rejected:** the app holds the connection, Electron, egui (no Chinese font), a native app per system.
**Not solved:** no signature by a known publisher. Any program of the person logged in can move the computer into another space.

## 0016 The page on a public domain, the relay by name

Same signed requests, so a proxy learns nothing that lets it ask (with a password, only as long as nobody can guess that, see 0019). "Stay signed in" keeps a key that no script can read, offered over HTTPS only, deleted only by signing out. nginx passes on to a Unix socket in a folder of the server's account; a port could be taken by any program while the server is off. The relay has a name of its own without proxy. The server looks STUN's name up every 5 min and tells devices an address; it starts in any case.
**Rejected:** password and cookie, Cloudflare Access, the relay through the proxied domain.
**Not solved:** whoever can change the page on its way can take the token when it is typed. The SSH tunnel remains for those who mind.

## 0017 Documentation in two parts

Since 1.0 (2027-01-01) `docs/guide` is for the owner, in Chinese, and `docs/dev` for whoever works on the code, in English. Before, each of 14 features had a page of up to 600 lines, each decision a file, and the same limit stood in up to five places, some of them out of date. Now each fact has one place. Output of demos is not copied into pages; the programs print it.

## 0018 Linux programs with their own C library

Agent and command are built with musl, so one package runs on old and small systems. The size was never what stopped them: with glibc the programs did not start on Debian 11, Ubuntu 20.04, Rocky 8, Alpine and OpenWrt. Costs 0.13 MB and a fifth of the speed by relay, which is still a gigabit. Server and relay stay with glibc: they run on one known computer, and a relay with musl was another 15% slower.
One package for each CPU, and `install.sh` adapts: it asks which service manager runs (systemd, OpenRC, procd), never for the name of the distribution. On OpenWrt it opens the firewall for the card, as on Windows: the rules of the space have decided already, and without it nobody could reach the router.
**Rejected:** building against an old glibc (not for Alpine and OpenWrt), a package for each distribution, starting without a service manager (nothing would start it again).
**Again if** the speed of a real device is limited by this; then first try another allocator.

## 0019 Direct paths: what others have proven, and no more

Revises the path logic of 0002. Taken over, each from at least one mature project or standard: a socket for IPv6 beside the one for IPv4, all local addresses, a ping in answer to a ping from a new address, a better direct address instead of the first one, another direct address instead of the relay, probing that depends on payload, and starting anew after a change of network or a sleep. Sources, comparison and what was left out: [connectivity.md](connectivity.md).
The messages stayed as they were, so old and new devices work together. Only IPv6 has a new one, the ping as large as a full packet, which older devices drop: nobody splits IPv6 packets on the way, and a path that loses only full packets looks perfect to small probes. Older devices have no IPv6 socket, except with `[::]` in a config file; those stay on the relay until both are new.
Looking for another network once a second instead of listening to the system: three systems, three interfaces, all with `unsafe`, to win half a second.
**Rejected:** UPnP, guessing and predicting ports, finding out the type of NAT, full ICE, payload on both paths.
**Again if** the trials in the real world show many pairs of hard and strict routers without IPv6 (then UPnP first), or hundreds of peers make a change of network a burst of probes.

## 0020 The router is asked for a port only on request

`map_port`, off by default, for each computer and not for a space: it changes somebody's router, and the control server must not be able to do that. PCP first, then NAT-PMP: 60 and 12 bytes to one address, no XML. The address counts only if it is public and the same that STUN sees; behind a second NAT it would mislead every peer. Deleted when the setting goes off or the program ends. On Windows the setting also opens the firewall for UDP to this program, since whoever comes through a forwarded port comes from an address nobody has sent to. By default that door stays shut.
**Rejected:** on by default, as Tailscale, NetBird and ZeroTier do; UPnP for now.

## 0019 Accounts for the admin's page, by invitation only

Name and password, but the same signed requests: the browser makes a key from the password (PBKDF2, 600,000 rounds, built into every browser), and the server keeps that key as it keeps the token's hash. So nothing new travels, there are no sessions, and removing an account works at once. Registration is one signed request with the invitation's key, which covers the new key. The link has it behind `#`, which browsers do not send. Two roles: `admin` is as good as the token, `user` sees only its own spaces. The owner of a space is written in the space's own file, so both appear in one step; an account's id is random and never used again, so nobody inherits spaces by taking a name. The token stays as the way back in.
A design review and tests by others changed this: refusals no longer carry a code, because one made with a password's key let any stranger try passwords at home; invitations end with the account or token that made them, or a thief could invite themselves back, and the key that signed is looked at again in the same transaction, because a request that was on its way did just that; deleting a space does not look its name up again, as that could be somebody else's new one.
**Rejected:** password and cookie (the proxy reads both), sessions (one more thing to store, end and steal), OPAQUE or another PAKE (would also stop guessing by the proxy, but is a large dependency in Rust and in a page without build step), sending invitations by e-mail (the server sends none).
**Not solved:** a proxy that reads along can try passwords against a signed request, about as fast as against a stolen PBKDF2 hash. Long random passwords are the answer, and the page offers one. Whoever knows a name can keep that account out of the page, 10 wrong tries a minute are enough.
**Again if** a space needs several owners, or accounts shall exist for people who cannot keep a good password: then a PAKE or passkeys.
