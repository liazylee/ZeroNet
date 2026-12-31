# 0011: Networks behind gateways in the control server

**Status:** accepted, 2026-12-31. **Feature:** `crates/storage`, `crates/control-domain`, `apps/control`

## Question
Agents can reach machines behind a [gateway](0007-subnet-gateway.md), but only with config files written by hand. How does the control server hold such networks, who may publish one, and what is each device told?

## Compared

| Who says that a network is published | For | Against |
|---|---|---|
| **The admin, at the server** (as in NetBird) | One request, no second waiting list | The person at the gateway is not asked, and the admin does not see whether it works |
| The gateway offers, the admin approves (Tailscale, Headscale) | Both agree, by design | A second kind of request, waiting list and state; people forget one half of it |
| The network is in the gateway's certificate (Nebula) | Needs no server | A new certificate for each change |

| What a visitor is told | For | Against |
|---|---|---|
| **Only the machines that its own rules name** | It learns nothing else; its own networks clash with fewer addresses; a rule and the way there cannot contradict each other | Its routes change with the rules |
| The whole published network | Routes change rarely | Shows how large the factory is. One published `/16` hides itself from every visitor that has any part of it at home |

| If a network is withdrawn, its rules | For | Against |
|---|---|---|
| **Are deleted with it** | Nothing can come back to life | To replace a gateway means writing them again |
| Stay asleep | Convenient | Whoever publishes these addresses next wakes them |
| Must be deleted before | Nothing by surprise | More steps, the same end |

## Decision
The options in bold.

- **In a rule, machines behind a gateway look different from a device**: `{"gateway": 2, "prefix": "192.168.10.50/32"}` where a device is just `2`. With one more field beside the number, a careless reader could overlook it and open the gateway itself. The snapshot has format 2.
- **The database refuses** overlapping networks, rules outside the network of exactly this gateway, and any change of a row. A rule keeps its network alive by a foreign key over both the network and its gateway. Withdraw and publish again, instead of changing.
- **The answer to a withdrawal, and the log, contain every rule** that went with it, in the form in which it can be asked for again.
- **Only private addresses** (RFC 1918). Else somebody who controls the server could lead a member's traffic for any place on the internet through a gateway of their own.
- **Two people must agree, and the second one is at the device.** Whoever controls the server could otherwise turn a member into a door to its owner's home. The contract demands a permission on the gateway itself. The agent will have to keep to it.
- **What a device cannot accept, it leaves out**: this network and the rules about it, never the whole snapshot. Else one bad line would keep it from hearing that somebody was removed.

## What an independent challenge changed
The first plan refused to start the server if the relay had an address inside a published network. After a power failure that would have ended the network a day later, with nobody there to read why. Now such a *rule* is refused, which is more exact, and a start only warns.

It also found that deleting only with a count in the log cannot be repaired, that `UNIQUE` counts two empty values as different, and that `INSERT OR REPLACE` could have put `10.0.0.0/8` under a rule that was checked for `192.168.10.0/24`. We had asked for consent only at the gateway. The limit to private addresses protects the visitor too.

## Left for the agent
Written down in the [contract](../../contracts/device-sync/README.md#networks-behind-a-gateway): the permission on the gateway; adding new routes before taking old ones away; and that packets for a machine must not leave unencrypted when its rule is gone. Today the agent removes first.

## What this does not solve
The admin sees what is published, not whether it works: a gateway that is off, not plugged in or not willing looks the same. To move a network takes several requests, and visitors can see the state in between.

## Revisit if
A device can report to the server. Then it can also offer networks, and the admin sees which ones are open. Or one network needs two gateways: then "no overlap" must become "no overlap between different places".
