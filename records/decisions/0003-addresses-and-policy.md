# 0003: Virtual addresses, route conflicts and access rules

**Status:** accepted, 2026-12-29. **Feature:** `crates/ipam`, `crates/policy`

## Question
How do devices get unique virtual IPs, how do we notice clashing networks, and how do we decide who may talk to what?

## Compared

| Option | For | Against |
|---|---|---|
| Standard library only | No dependency | We write prefix maths by hand |
| **ipnet 2.12.3** (MIT/Apache) | Parsing, containment, host lists | None significant |
| prefix-trie 0.10.2 | Fast longest-prefix match | Unneeded for hundreds of peers |

## Decision
**ipnet plus standard collections.** Rules are allow-only, grouped by network and source device, and scanned; no match means deny. Allow-only makes order irrelevant. Rules name devices, not IPs, so a reused address cannot inherit access. Released addresses are quarantined.

## Revisit if
Profiling shows a problem, or we reach tens of thousands of prefixes. Measured 2026-12-29 with 300 peers and 299 rules per source: the slowest kind of decision took 0.2 to 1.1 µs (median). See [the feature page](../../docs/features/03-addresses-and-access.md).
