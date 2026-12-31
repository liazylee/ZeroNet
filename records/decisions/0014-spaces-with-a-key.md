# 0014: Spaces with a key

**Status:** accepted, 2026-12-31. **Feature:** `crates/control-domain`, `crates/storage`, `apps/control`, `apps/web-admin`

## Question
An admin creates a space on the page and hands out one key. Whoever runs `meshnet join <key>`, or pastes it into the app, is in. What is in the key, who may enter with it, and what may a new device do?

A *space* is what the interface calls a network ([0013](0013-admin-page-and-networks.md)): its own database, server key, addresses, devices and rules. Only the word on the page changes.

## Compared

| What is in the key | For | Against |
|---|---|---|
| **Server, its public key, and a secret, in one word** | Works without asking anybody first. The device can check every answer, also behind a proxy such as Cloudflare | About 90 characters: made to be pasted, not typed |
| A short number, as with ZeroTier | Can be read out | Somebody must translate it into a server and a key, and is believed. Here that would be the proxy |
| The join line of before, with one more field | Nothing new | `#`, `,` and `:` need quotes in a shell, and people forget them |

| Who may enter | For | Against |
|---|---|---|
| **The admin chooses for each space: whoever has the key, or each device after an approval** | One step for one's own devices, and a door that stays closed for others | Two ways to explain |
| Always an approval | A leaked key opens nothing | Not what was asked for: the key alone should be enough |
| Always the key | One way | Whoever finds the key in an old chat is in |

| How the device shows that it has the secret | For | Against |
|---|---|---|
| **A code made from the secret and the device's own keys** (HMAC) | The proxy in front of the server reads the request, and learns nothing that lets another device in | One more thing to calculate |
| The secret itself | Simplest | Cloudflare reads it |

| What members may do with each other | For | Against |
|---|---|---|
| **A setting of the space: nothing, ping, or everything. It becomes rules when a snapshot is made** | A device that enters at night, with no page open, can reach the others. One switch for all | Two places to look at: the setting and the rules |
| Rules for each pair, written when a device enters | Only one mechanism | Grows with the square of the devices, and nobody can take it back with one click |

## Decision
The options in bold.

**The key** is `<host>[:<port>]/<letters>`. The port is left out if it is 443. The letters are base64url without padding of:

| Bytes | Meaning |
|---|---|
| 1 | How to recognise the server's certificate: `1` a public authority, `0x10 + n` one of `n` fingerprints, 1 to 4 |
| 32 | The space's public key, which signs all snapshots |
| 16 | The secret, random |
| 32 × n | The fingerprints |
| 4 | The first bytes of SHA-256 over `MeshNet space key v1`, a zero byte, `<host>:<port>`, a zero byte, and everything before |

The last four bytes find a key that lost its end or was changed by hand. They are no protection against somebody who changes it on purpose: send it on a way you trust. A server without TLS has no key. Old join lines are accepted wherever a key is, and mean "without the secret".

**Entering.** The registration has one more field, `admission`: HMAC-SHA256 with the secret as key, in 64 lowercase hexadecimal digits, about these lines with a line feed between them: `MeshNet admission v1`, the space's public key, the device's path id, its tunnel key. All three as they stand elsewhere in the interface. The request itself is signed with the path key as before, so nobody else can use the code.

- If the space lets in whoever has the key, and the code is right, a new or waiting device becomes a member at once. If its name is taken, it gets `-2`, `-3` and so on.
- The code is looked at first, before the limit for waiting devices. Otherwise strangers could fill that list and keep out whoever has the key.
- **At most 20 devices an hour enter by themselves.** The next ones wait for the admin, and so does a device for which there is no address, or whose tunnel key a member has. So a leaked key cannot use up the addresses in one night.
- A wrong or missing code is not an error: the device waits for an approval, as before.
- **Rejected and removed devices stay out**, whatever they show. But whoever still has the key can make new device keys and enter as somebody new. So removing somebody you no longer trust takes two steps, and the page says so: remove the device, and replace the key.
- Replacing the key changes only the secret. Members notice nothing. `meshnet-control restored` replaces the keys of all spaces, because the one in an old backup may have been replaced for a reason.
- **On the page's address, the key is never sent in the clear.** The page asks for it with a request of its own, and the answer is covered with a stream made from the admin's key and the nonce of that request (see the [contract](../../contracts/admin-api/README.md#the-space-key)). Otherwise the proxy would read there what the code hides from it.

**What members may do** is `[]`, `["ping"]` or `["ping", "tcp", "udp"]`. In a snapshot it looks like ordinary rules between this device and each member, so devices from before understand it. **Each rule is there once, also if the admin made the same one by hand, and always in the same order.** An agent refuses a snapshot with a rule twice, and nothing passes then. The relay's list has all pairs.

**Existing spaces do not change**: approval, no default access. In a new one, the page suggests the key and `ping`.

**A space without members can be deleted**, except the first one, which knows the admin. Looking for members and closing the space is one step, so that nobody is let into a file that is on its way out. The file is moved aside, not destroyed.

## What this does not solve
- A device is connected to one space at a time. It can remember several.
- There is one key for each space, and it does not end by itself.

## What was revised
A reviewer who had not written this read it before anything was built. Three things would have gone wrong. A default of `ping` beside the admin's own ping rules would have put the same rule into a snapshot twice, and every installed agent refuses that: switching it on would have cut off the network that is in use. The page would have fetched the key through the proxy in the clear, three times in ten seconds, while the device's HMAC carefully hid it. And strangers who fill the waiting list could have kept out whoever has the key.
