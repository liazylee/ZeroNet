# 12: Spaces, and the key that lets a device in

> **Works on one computer, not yet on a real server.** The server, the page and the rules are tested, also with real agents that reached each other after entering with a key. The [agent](05-agent.md) itself and an app that take such a key are built separately ([decision 0015](../../records/decisions/0015-service-and-app.md)); here, an example program shows it.

## 1. What problem does this solve?

To put your own laptop into your own network, you had to do this: copy a line to the laptop, run a command, read a code of 20 digits on its screen, go back to the admin's page, compare the digits, approve, and allow it to ping the others. For each device, although all of them are yours.

Now you create a **space** and get a **key**:

```text
mesh.example.org/AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAgICAgICAgICAgICAgICAquv2cs
```

Whoever pastes it into MeshNet is in, with an address, and can ping the others. You can sleep meanwhile.

A space is what we called a network so far: its own devices, addresses and rules, apart from all other spaces on the same server. Your family can have one, and your friends another.

## 2. How does it work?

### What is in the key?

Before the slash: where the server is. After it, 53 bytes, written as letters that no program changes when you copy them:

```text
   01      01 01 01 ... 01       02 02 ... 02      ab af d9 cb
 +----+-----------------------+----------------+---------------+
 | 1  |          32           |       16       |       4       |  bytes
 +----+-----------------------+----------------+---------------+
   |            |                     |                |
   |   the space's public key    the secret     finds a mistake
   |                                            when copying
   how to recognise the server
```

- **The public key** says which space is meant, and lets the device check every answer. It was in the [join line](06-control-server.md#why-the-line-has-two-keys-in-it) before.
- **The secret** is new. It is 16 random bytes that only the server and the key know.
- **The last four bytes** are calculated from all others. If you lose the end of the key while copying, the device says so at once, and does not search for a server that does not exist.

### Follow one device in

You paste the key on a new laptop.

1. The laptop makes two pairs of keys, as [always](10-managed-connections.md#from-one-line-to-a-ping). They are its identity.
2. It calculates a **code** from the secret and its own two public keys. Then it sends the server its public keys, a name it would like, and the code. **Not the secret.**
3. The server knows the secret too, does the same calculation, and compares.
4. The space is set to "whoever has the key". So the laptop becomes a member and gets an address. The name `laptop` is taken already? Then it is `laptop-2`.
5. The space also says "members may ping each other". So the laptop's [snapshot](06-control-server.md) contains all other members, and a rule for each direction. The others get the same at their next question, within five seconds.
6. The log says `device entered with the key: laptop-2 (device 2), fingerprint ...`.

### Why a code, and not the secret?

Between the laptop and your server stands Cloudflare, or another company that carries your domain. It opens the encryption, reads the request, and closes it again. If the secret were in there, somebody at that company could let a device of their own into your space.

The code is good **for this laptop only**. Whoever copies it can say "I am a device with exactly these keys", but does not have the other halves of them. This is the same trick as with [the admin's page](11-admin-page.md#why-does-the-page-never-send-the-token): both know a secret, and neither ever says it. The page, too, gets the key only covered.

### What if somebody finds the key?

Then they are in. That is the price of the short way, and you choose for each space whether you want to pay it:

| Who may enter | Good for | A stranger who has the key |
|---|---|---|
| **Whoever has the key** | Your own devices | is in |
| **Each device after you approve it** | A space with other people | can ask, and you see a fingerprint that you do not know |

Three things limit the damage:

- **At most 20 devices enter within an hour.** The next ones wait for you. Otherwise somebody could take all addresses of the space in one night.
- **Nothing more than what the space allows.** With "ping", a stranger learns that your devices are there, and their public keys. With "everything", they can try every service.
- **You can replace the key.** Members notice nothing, and with the old key one can only ask.

### Throwing somebody out takes two steps

You remove the device of somebody you no longer trust. It cannot come back: a removed or rejected device stays out, whatever it shows. **But the person still has the key.** They delete MeshNet's folder, and their computer is a new device, with new keys. The key lets it in.

So the question "Remove this device?" has a second one with it: **also replace the key?** For an old laptop of your own you do not need that. For a person you do.

### What members may do with each other

A rule says who may use what on which device. With ten devices that ping each other, those are 90 rules. And if the eleventh enters at night with a key, nobody is there to add 20 more.

So a space has a setting: members may do **nothing**, **ping**, or **everything** with each other. It is not written as rules. When a device asks for its snapshot, the server adds them on the way out. That is why one click takes everything back.

What needs care is the word *add*. Perhaps you allowed `ping` from laptop to desk by hand last month, and now the setting says it too. Then the same rule would be in the snapshot **twice**, and every installed agent refuses such a snapshot, because something must be wrong with it. Switching the setting on would have cut everybody off. A reviewer found this on paper, before anything was built. Now each rule is there once, and always in the same order: the agent starts its connections anew when its rules change, and a different order looks like a change.

The setting says nothing about [machines behind a gateway](07-subnet-gateway.md), such as cameras. They need a rule each, also with "everything".

### How does a space end?

Only an empty space can be deleted, so that nobody is cut off by a slip. But "empty" can change in the moment in which you look: a device could enter while the server is already closing the file. It would be told "you are in", in a space that is gone. So looking and closing are **one step**. Whoever asks at the same time is either in before, and then the space stays, or finds it closed.

The file is not destroyed. The server moves it to `networks/deleted/`, with the time in its name. To bring a space back, stop the server, move the file back to `networks/` under the name of the space, such as `lab.db`, and start the server.

## 3. What did we choose, and what did we reject?

| Question | Chosen | Rejected |
|---|---|---|
| What is in the key | Server, public key and secret, in one word | A short number that somebody must translate, and whom one must believe |
| Who may enter | You choose for each space | Always the key, or always an approval |
| Showing that one has the secret | A code for this device alone | The secret itself: the proxy would read it |
| What members may do | A setting that becomes rules on the way out | Rules for each pair, written when a device enters. Nobody could take them back with one click |
| Deleting | Only empty spaces, and the file is kept | Everything at once |

[Decision 0014](../../records/decisions/0014-spaces-with-a-key.md) has the reasons. **Spaces from before stay as closed as they were**: with an approval, and nothing allowed without a rule. They have a key too now, but it only lets devices ask.

## 4. Try it yourself

This changes no setting of your system. You need this repository, Rust and Python 3.10. All commands start in the repository, in `bash`. A small [example program](../../apps/control/examples/device.rs) plays the devices. It has no network card and sends no pings, but it enters with a key and shows what the server tells it.

**Terminal 1, the server:**

```sh
cargo build -p meshnet-control --bins --examples
export MESHNET_CONTROL=./target/debug/meshnet-control
python3 ops/mesh_admin.py /tmp/mn init home 10.77.0.0/24
./target/debug/meshnet-control run /tmp/mn
```

**Terminal 2.** First two short names, then a space and its key:

```sh
admin() { python3 ops/mesh_admin.py /tmp/mn "$@"; }
device=./target/debug/examples/device
admin add-network lab 10.99.7.0/24 --admission key --members-may ping
key=$(admin --network lab key); echo $key
```

```text
lab 10.99.7.0/24: admission by key, members may: ping
127.0.0.1:8070/EbfGGb...KfQxlA
```

This key is longer than the one above, because our server has no certificate from a public authority. So the key contains the certificate's fingerprint, another 32 bytes.

**Two devices enter**, and both would like to be called `laptop`:

```sh
$device /tmp/mn-laptop register $key laptop
$device /tmp/mn-work register $key laptop
admin --network lab list
```

```text
device 1 is approved
device 2 is approved
ID NAME STATE FINGERPRINT ADDRESS
1 laptop approved 2eaf-a45f-accb-d992-5652 10.99.7.2
2 laptop-2 approved ba77-6aff-fbf9-0f0a-d7ca 10.99.7.3
```

**What does the first one know?** Now allow the same thing again by hand, and something new:

```sh
timeout 2 $device /tmp/mn-laptop watch $key
admin --network lab allow 1 2 ping
admin --network lab allow 1 2 tcp/22
timeout 2 $device /tmp/mn-laptop watch $key
```

```text
[  0.04s] version 3: I am laptop 10.99.7.2; peers: [laptop-2 10.99.7.3]; rules: [laptop -> laptop-2 ping, laptop-2 -> laptop ping]
rule 1 allows ping from 1 to 2
rule 2 allows tcp/22 from 1 to 2
[  0.04s] version 5: I am laptop 10.99.7.2; peers: [laptop-2 10.99.7.3]; rules: [laptop -> laptop-2 ping, laptop-2 -> laptop ping, laptop -> laptop-2 tcp/22]
```

`ping` from `laptop` to `laptop-2` is there once, though it is allowed in two ways.

**Throw the second one out**, and watch how it comes back as somebody new:

```sh
admin --network lab remove 2
$device /tmp/mn-work register $key laptop
rm -r /tmp/mn-work
$device /tmp/mn-work register $key laptop
```

```text
2 laptop-2 removed ba77-6aff-fbf9-0f0a-d7ca -
device 2 is removed
device 3 is approved
```

**Now with both steps.** With the old key, the next one can only ask:

```sh
admin --network lab remove 3
admin --network lab new-key
rm -r /tmp/mn-work
$device /tmp/mn-work register $key laptop
```

```text
3 laptop-2 removed aab6-d1c5-a7fe-4ef1-60a2 -
127.0.0.1:8070/EbfGGb...-Omyag
device 4 is pending
```

**The end of the space:**

```sh
admin delete-network lab
admin --network lab remove 1
admin delete-network lab
ls /tmp/mn/networks/deleted
```

```text
error: /networks/lab returned HTTP 409 (has_members)
1 laptop removed 2eaf-a45f-accb-d992-5652 -
deleted lab
lab-1798755434.db
```

At the end stop the server with Ctrl-C and delete `/tmp/mn`, `/tmp/mn-laptop` and `/tmp/mn-work`.

The same on the [admin's page](11-admin-page.md), with a mouse: `http://localhost:8071` while the server runs, and the token is in `/tmp/mn/admin.token`.

## 5. What works, what doesn't, what is unproven

**Works:**

| Claim | How it was tested |
|---|---|
| From "new space" on the page to devices that ping each other, without an approval | A run in Chrome with the real server, relay and agents, on one computer: the first replies came one to three seconds after the agents started. A [script](../../tests/e2e/enter.mjs) entered for them, because this version's agent does not take a key |
| Only the right code opens. One from an old key, from another space, or copied from another device does not | Tests of the database and of the program |
| Rejected and removed devices stay out | Test. A constraint in the database says it too |
| At most 20 enter within an hour, also if somebody sets the clock back or removes devices in between | Test |
| Strangers who fill the waiting list do not keep out whoever has the key | Test |
| What members may do is added to the rules, each once and in a fixed order, and the relay hears of the same pairs | A test compares all three settings with a slow and simple way to calculate the same. Another one reads the snapshots with the agent's own code |
| Nobody enters a space while it is deleted | A test that puts a device exactly between the look and the end, and 24 rounds of devices and an admin at the same moment |
| Spaces from before stay as closed as they were, and get a secret that nobody knows | Test with a database of the version before |
| Installed agents go on when the server is upgraded, and when `ping` for all comes on top of rules from `meshnet-admin allow-ping` | Two real agents of version 0.1.0 with a server of their time, which was then replaced by this one on the same folder. They went on pinging the whole time, without a new snapshot. Rules that the page made with each approval are in another order: there, each device builds its connections anew once |
| The page never shows a key that was replaced: not by another browser, not by a command on the server, and not if the answer got lost | A run in Chrome behind a proxy that swallows answers. The status has a number that changes with the key |
| The key never passes the page's address in the clear | Test, and a run in Chrome through a proxy that notes everything |
| After a backup was put back, all keys are new | Test. The one in the backup may have been replaced for a reason |

We took away 20 safeguards of the server and 7 of the page, one at a time, in a copy of the program, to see whether a test notices. Three were not noticed at first. One of them was the step between looking and closing: the 24 rounds hit it only by luck. That is why there is a test now that forces it.

**What is not safe:**

- **The key does not end by itself**, and there is one for the whole space. You cannot see who has it.
- **The key is as good as the way on which you send it.** Whoever can change it leads your device into a space of their own.
- **"Everything" means everything.** Whoever has the key can then try every service on every device, also those that you have forgotten. Only a firewall on the device itself stands in between.

**Does not work yet:**

- **A device is in one space at a time.**
- **When somebody enters, all others build their connections anew**, because they get a new neighbour. Packets can be lost for a few seconds. The same happens after a [new rule](10-managed-connections.md#when-the-admin-changes-something). In a space without default rights, only those hear of it who share a rule.
- **Many devices make long lists.** With default rights, each device knows all others, and the relay's list has one line for each pair: 200 devices are 19,900 lines.

**Unproven:**

- The whole way on a real server, with the installed agent and the app.
- More than a few dozen devices in one space with default rights.

## 6. Where is the code?

In reading order:

1. [`space.rs`](../../crates/control-domain/src/space.rs): the key as text, and the code that a device makes from it.
2. [`0003_spaces_with_a_key.sql`](../../db/migrations/0003_spaces_with_a_key.sql): what the database remembers, and what it never allows.
3. [`devices.rs`](../../crates/storage/src/devices.rs): **the heart.** Read `register`, then `look_at_key` and `enter`.
4. [`snapshot.rs`](../../crates/storage/src/snapshot.rs): `with_defaults` adds what members may do.
5. [`server.rs`](../../apps/control/src/server.rs): `key` and `delete`. [`admin.rs`](../../apps/control/src/admin.rs): `Asked` decides whether a key is told plainly or covered.
6. [`spaces.rs`](../../apps/control/tests/spaces.rs): the whole of it, as tests.

The messages are described in the contracts for [devices](../../contracts/device-sync/README.md#the-space-key) and for the [admin](../../contracts/admin-api/README.md#the-space-key).

## 7. Words to know

| Word | Meaning |
|---|---|
| **Space** | A network of its own on a server: devices, addresses, rules, and a key |
| **Space key** | One word that says where the server is, which space is meant, and contains a secret |
| **Secret** | What must not get into the wrong hands. Here 16 random bytes |
| **Public key, private key** | Two numbers that belong together. One may be known to all, the other never leaves the device. Whoever has the private one can prove it without showing it |
| **HMAC** | A code made from a text and a secret. Whoever knows the secret can check it. Whoever does not can neither make one nor learn the secret from it |
| **Checksum** | A few digits calculated from all others, to find mistakes. No protection against somebody who makes a wrong key on purpose |
| **Snapshot** | What the server tells one device: who is there, and what is allowed |
| **Migration** | A step that brings an existing database into the form that a new program expects |
