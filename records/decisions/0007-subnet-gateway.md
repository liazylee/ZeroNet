# 0007: The subnet gateway

**Status:** accepted, 2026-12-30. **Feature:** `crates/gateway`, `crates/engine`, `apps/agent/src/lans.rs`

## Question
A controller, camera or printer cannot run MeshNet. How does a permitted laptop reach exactly one service on it, without changing the machine and without opening its whole network?

## Compared

| Who carries packets into the LAN | For | Against |
|---|---|---|
| **The Linux kernel**: forwarding plus address translation | Every protocol, fast, little code of ours | Linux and root only; must live with Docker, ufw |
| Our own TCP/IP stack, which ends connections and opens new ones | No system changes; same on Windows and macOS | TCP and UDP only, a second TCP/IP stack in our process |
| Our own translation table, raw packets | Teaches most | Still needs the kernel's help, so it saves nothing |

| How to give the kernel its rules | For | Against |
|---|---|---|
| **Run `nft`, text on standard input** | All or nothing in one step; tests compare text on any system | Needs the program `nft` |
| Crate nftables | Typed | Runs `nft` too; a dependency for one small table |
| Crates rustables, nftnl | Talk to the kernel directly | GPL-3.0; a C library |

| Another firewall blocks us | For | Against |
|---|---|---|
| **Detect it and print the exact command** | Touches nothing that is not ours | One manual step |
| Insert our rules into its chains | Works at once | Gone when it restarts; leftovers after a crash |

## Decision
The kernel forwards, limited by our own table `ip meshnet`. **The engine stays the only firewall that decides**, for every packet in both directions. So a connection the kernel still remembers gives no access after a rule is revoked.

- Forwarding is switched on for two cards, never for the whole computer. Machines on the LAN are kept from using the new way as a router.
- That includes the way out by the same card, or a machine could pass its own router's block under the gateway's name. Only on a bridge is that way open, because the kernel may show us what passes between its ports and this rule does not tell it from routing. (`ether daddr` would: what is routed is addressed to the bridge itself. In a trial that closed the way and kept the ports connected. Not built.) The rule names the exception (`iifkind "bridge" accept`, then `drop`): a real card has no kind, so `iifkind != "bridge" drop` would never be true there. Needs `nft` 0.9.1, as the names of the priorities do.
- A packet to the gateway's own virtual address that somebody redirects, as Docker does for a published port, may be forwarded. The engine has allowed exactly this address and port. The address in the published network, and connections that containers begin, stay closed: the engine has not judged those as what they become.
- If nobody can list our rules (`nft` without JSON), they are sent again at every look. If that fails, forwarding goes off.
- Old values are noted before the first change, and put back at stop or at the next start (see below).
- A virtual source address that does not come out of the tunnel is dropped, also when it is meant for the gateway itself.
- A rule may name an address, if it lies in a published network. Publishing alone permits nothing. Published networks never overlap, so an address has one gateway.
- On the visiting device its own network always goes first. The check is repeated every five seconds.
- Changing `publishes` needs no restart, on the gateway or elsewhere.

## Where to note how it was

| Place | For | Against |
|---|---|---|
| A file in `/run`, one per network namespace | Readable, can hold anything | Outlives what it describes: other cards under a reused namespace number, failed starts. Needs a lock of its own. We had this, and each of these happened |
| **The card's own `tag`**, a number the kernel keeps for free use | Belongs to one card, dies with it; one write is all or nothing | Another program could use it. Then we refuse to forward, change nothing and say so; if it happens while we run, everything is put back |

The tag for all cards together says that our rules may be there. It proves nothing: the kernel copies it into every new network namespace. If no card has a tag of ours, only the rules themselves count, and an ordinary device does not need `nft` for that.

**One agent at a time:** the virtual card is the lock. The system gives it to one process and takes it back when that process dies. An agent keeps it until everything is back; the next one waits up to five seconds, then says who is in the way.

## Left for later
Gateways on Windows and macOS (our own TCP/IP stack, as Tailscale does), two gateways for one network, the same addresses at two sites, large UDP answers. Dropping false virtual addresses on ordinary devices too, which would make `nft` a requirement for everybody.

## Revisit if
We need a gateway on Windows, or sites with equal addresses turn out to be common. Then translating to other addresses is the way.
