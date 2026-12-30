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
- Old values are noted in `/run/meshnet` before the first change, and put back at stop or at the next start.
- A rule may name an address, if it lies in a published network. Publishing alone permits nothing. Published networks never overlap, so an address has one gateway.
- On the visiting device its own network always goes first. The check is repeated every five seconds.
- Changing `publishes` needs no restart, on the gateway or elsewhere.

## Left for later
Gateways on Windows and macOS (our own TCP/IP stack, as Tailscale does), two gateways for one network, the same addresses at two sites, large UDP answers.

## Revisit if
We need a gateway on Windows, or sites with equal addresses turn out to be common. Then translating to other addresses is the way.
