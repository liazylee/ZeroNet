# Direct connections

How two devices find a path without the relay, what others do, what was taken over on 2027-01-01 and why, and what only the real world can tell. The code is `crates/connectivity`, the decisions are [0019 and 0020](decisions.md#0019-direct-paths-what-others-have-proven-and-no-more), the constants are in [architecture.md](architecture.md#numbers).

**Nothing here is a measured success rate.** All trials were simulated, see [below](#measured-in-the-lab).

## What decides whether a direct path is possible

A router *maps* an inner address to an outer port and *filters* what may come in ([RFC 4787](https://www.rfc-editor.org/rfc/rfc4787.txt), sections 4 and 5). "Easy" uses the same outer port for every receiver, "hard" (symmetric) another one for each.

| One side | Other side | Direct |
|---|---|---|
| easy | easy, whatever it filters | yes, if both send |
| hard | easy, lets in any port of an address it has sent to, or anybody | yes, if the other side answers to where the ping came from |
| hard | easy, lets in only the exact address and port | no. The most frequent failure |
| hard | hard | no |
| any | open, or with a forwarded port | yes |
| IPv6 | IPv6, with the usual firewall of a router | yes, if both send: nothing is translated ([RFC 6092](https://www.rfc-editor.org/rfc/rfc6092.txt)) |

What is known about how often: few home routers are hard (under 2%), but 11% of the networks with a provider's own NAT and 40% of the mobile ones were ([Richter 2016](https://arxiv.org/abs/1605.05606); networks, not users). Hole punching worked in 70% ± 7.1% of 4.4 million attempts, and 97.6% of those at the first attempt ([libp2p 2026](https://arxiv.org/abs/2604.12484)). Mappings last 30 s at the worst home routers and often under a minute at providers ([Hätönen 2010](https://conferences.sigcomm.org/imc/2010/papers/p260.pdf), Richter). About half of Google's users have IPv6 ([statistics](https://www.google.com/intl/en/ipv6/statistics.html)).

## Techniques, before and now

| Technique | Before (c545248) | Now | Taken from, or why not |
|---|---|---|---|
| Hole punching, both at once | Yes: lists through the relay, then probes from both | The same. A ping from a new address is answered with our own ping at once. A lost list costs 0.25 s, not 1 s | ICE triggered checks, [RFC 8445](https://www.rfc-editor.org/rfc/rfc8445.txt) 7.3.1.4; [Tailscale](https://github.com/tailscale/tailscale/blob/v1.106.8/wgengine/magicsock/endpoint.go) `CallMeMaybe` |
| Addresses learned from pings | Yes | Unchanged | Peer-reflexive candidates, 7.3.1.3. It is what makes hard with easy work |
| IPv6 | Only if a config file said so, and then no IPv4 on Windows | A second socket, the address offered that the system sends from. Full-size pings must be answered before use, and every 30 s while somebody talks | [RFC 8421](https://www.rfc-editor.org/rfc/rfc8421.txt). Takes the problem of ports away |
| Local addresses | One, of the card towards the server | All IPv4 addresses of all cards, 8 in a list | Tailscale offers all too. Helps with cable and Wi-Fi, or another VPN that takes the default route |
| Discovery in the LAN | Through the relay's list | Unchanged | Multicast would help only without a relay, and tells strangers in every café |
| Which address wins | The first that answers | The better one: private before IPv6 before public if about as fast, and a much faster one after a minute. Two limits keep equal ones from taking turns | Tailscale `betterAddr` |
| First use of a direct path | 5 good probes, 0.5 s apart | 5 good probes, 0.1 s apart. After a failure 0.5 s, and 10, 20, 40 of them | Tailscale takes one. Five keep lossy paths out and now cost 0.4 s |
| Relay first, direct beside it | Yes | Unchanged | Everybody starts both at once. Waiting for direct would cost every first packet a delay to save some kilobytes |
| Retries on the relay | For ever, every 5 s | For ever: 5 s while somebody talks, 15 s otherwise | Tailscale ties them to traffic too. NetBird goes down to once an hour |
| When a direct path dies | To the relay | To another direct address that still answers, else to the relay | |
| Probes while nobody talks | 0.5 s direct, 5 s relay, list every 10 s | 15 s direct, 30 s relay, list every 60 s. No answer: 0.5 s at once | Tailscale stops after 45 s. We do not, because "is it there?" is shown. 15 s is the ICE keepalive and half of the worst mapping |
| Another network, sleep | Addresses looked at every 5 s. Relay noticed after 30 s, each path by itself | Looked at every second, sleep noticed by two clocks. Then all at once: new relay connection, STUN, all paths, and a break now is no black mark. The relay is also tried at once when STUN answers again | Tailscale's `Rebind`; [MOBIKE](https://www.rfc-editor.org/rfc/rfc4555.txt): a hint only starts a check |
| Port mapping by the router | No | PCP and NAT-PMP, **off** until somebody switches it on | [RFC 6887](https://www.rfc-editor.org/rfc/rfc6887.txt), [RFC 6886](https://www.rfc-editor.org/rfc/rfc6886.txt). The only cheap answer to hard with strict |
| Hairpinning | The public address is on the list, so it is tried | Unchanged, and rarely needed with all local addresses | 24% of routers could in [2005](https://bford.info/pub/net/p2pnat/) |
| Signals apart from traffic | One relay connection for both | Unchanged | Signals are a few hundred bytes a minute. A second connection would cost more |

## Left out on purpose

| Technique | Why |
|---|---|
| UPnP | The widest support (a third of homes in [2012](https://hal.archives-ouvertes.fr/hal-00835395)), but XML, HTTP and multicast with whoever answers in the LAN. Next, if PCP turns out to be rare |
| Guessing ports (birthday) | 256 sockets and about 1,000 probes for 98% ([Tailscale](https://tailscale.com/blog/how-nat-traversal-works)), looks like a port scan, can use up half of what a provider gives to one customer. With our one socket, 1,000 probes find 1.6% |
| Predicting ports | Worked with one of three German mobile networks ([Keller 2022](https://downloads.hci.informatik.uni-wuerzburg.de/2022-icce-keller.pdf)) |
| Detecting the type of NAT, several STUN servers | No decision would depend on it: trying tells more ([RFC 5128](https://www.rfc-editor.org/rfc/rfc5128.txt) 3.3.1). One server with one address can prove a hard NAT at best, never an easy one. [RFC 5780](https://www.rfc-editor.org/rfc/rfc5780.txt) 7.4 forbids to announce a second port without a second address |
| Measuring how long a mapping lasts | Saves a few packets an hour. Tailscale uses its own only for statistics |
| Full ICE | Roles, pairs, nomination: nothing of that helps two sides that decide for themselves |
| Payload on both paths when in doubt | Tailscale does. Here the second copy of a handshake looks like a recording and is answered with another handshake. We decide within 1.5 s instead |
| Devices as relays for others | Roadmap 2.0 |

## Measured in the lab

Simulated routers on one computer (the first seven: `tests/network-lab/run.sh connectivity`), the same situations with both builds where there are two numbers. 20 ms between packets, one run each, so read the seconds as rough.

| Situation | Before | Now |
|---|---|---|
| Two easy routers: direct after | 3.0–3.5 s | 0.65 s |
| The same LAN: direct after | 2.0 s | 0.4 s |
| Both hard, with IPv6 | relay | direct |
| One hard, the other with a forwarded port | relay (the old build cannot offer the port) | direct |
| One hard, the other strict | relay | relay |
| Direct UDP cut for 8 s: longest gap | 1.5 s | 1.6–2.0 s |
| Two direct paths cut, one 3 s after the other: longest gap | | 2.0 s |
| IPv4 comes back after 25 s, IPv6 was there all the time: relay after | 10.5 s in a first version | 0.1 s |
| One hard, the other strict, `map_port` on with a real miniupnpd | | direct after 0.5 s by PCP, 4.5 s by NAT-PMP |
| A device moves to another network: nothing arrives for | more than 19 s, until the end of the trial | 1.6 s |
| Old and new device together | | as the old one, no worse. IPv6 needs both new |

And in the simulation of `tests/path.rs`, for each device of a pair with a direct path, in an hour:

| | Before | Now |
|---|---|---|
| Messages to the relay | 1,800 (159 kB) | 300 (26 kB) |
| Direct probes, nobody talks | 14,400 | 480 |
| Direct probes, somebody talks | 14,400 | 14,400 |

**What to expect for the relay.** A sixth of the traffic that a *direct* pair leaves there, which grows with the square of the number of devices. About 3 s less of payload at each start, and after each move. Pairs that were on the relay only for want of IPv6 or a forwarded port leave it. Pairs of hard and strict routers stay, and their payload is by far the largest part. How many there are in reality is not known.

## To be tried in the real world

`meshnet peers` shows the path, `meshnet status` the addresses offered, the agent's log every change with its time. Note for each trial: both networks and providers, IPv6 yes or no, path after 10 s and after 5 min, round trip.

1. Two homes with different providers.
2. Phone hotspot to home, once with IPv6 on both sides, once with IPv6 switched off on one. The second is the hard case.
3. The same hotspot with `meshnet port-mapping on` at home. Does the router answer at all? Is its address public?
4. An office or hotel network: is UDP blocked? Is the relay used without an interruption of more than 2 s?
5. Both in one LAN: does the path use the private address? With another VPN running on one of them?
6. During `ping` and a large download: Wi-Fi to hotspot and back; cable out. Time until the path is direct again.
7. Sleep for 10 minutes, wake: time until `ping` answers, and until the path is direct.
8. Nobody talks for an hour: is the path still direct at the first packet? If not, the mapping lasted less than 15 s.
9. Full packets over IPv6: a download, and `ping` with 1,200 bytes.
10. Windows with its firewall on, as the one that a hard peer wants to reach.
11. A day of ordinary use: bytes for each pair in the relay's report, and battery of a laptop.
