# 06: The control server, one place that knows who is in the network

> **Works in the Linux lab, and on a real server** for [three devices that joined through it](10-managed-connections.md). On Windows its automatic tests ran too, and [one of them fails](../README.md#what-is-open).

## 1. What problem does this solve?

With three devices you can copy config files by hand. With thirty you cannot. Every new device means editing a file on every other device. And if a laptop is stolen, you must reach each device that trusted it, quickly.

Somebody has to hold the list: who belongs to the network, which address each device has, who may use what. That is the control server. You change the list in one place, and every device that is online knows within a moment.

It does **not** carry your data. That still goes directly from device to device, or through the relay. The control server only tells devices about each other.

## 2. How does it work?

```text
   you, the admin                                       control.db
   (with a token)                                    who is in the network
        |                                            who may do what
        | approve, allow, remove                     what was changed, and when
        v                                                  |
   +---------------------- control server ----------------------+
        ^                                          |
        | "I am laptop, may I join?"               | a signed letter for each device:
        | "anything new since version 4?"          | your address, your peers, your rules
        |                                          v
      laptop                                laptop, desk, ...
```

### How a laptop gets in

1. **The laptop has two keys of its own**, as before ([decision 0004](../../records/decisions/0004-device-identity.md)). The secret halves never leave it.
2. **It introduces itself.** It gets one line from you, `https://...#7a68...,sha256:c573...`. The part after `#` is the public key of the server and the fingerprint of its certificate, so that nobody else can play the server. It sends its name and its public keys. The server puts it on a waiting list and answers `pending`. The laptop now knows nothing about the network but its own number, which tells roughly how many devices asked before it.
3. **You compare.** The laptop shows a **fingerprint** on its own screen: `e5f4-9b12-b8ed-5f12-8674`. Your list shows one too. If they are the same, it is really this laptop that waits, and not a stranger who chose the same name. You cannot skip this: the server wants the fingerprint in your approval.
4. **It becomes a member.** The server picks a free address, `10.77.0.2`. The address, the entry in the log and the new version number are written together, or not at all.
5. **You allow something**: laptop may use `tcp/443` on `desk`. Only now do the two devices hear of each other. A third device hears nothing.

### Why the line has two keys in it

The laptop's first words already say who it is, and yours contain the admin token. So both must know who listens **before** they speak. That is the work of TLS, as [for the relay](08-relay-tls.md): the server makes a certificate at its first start, and whoever has the line accepts exactly that one. No domain and no certificate authority are needed.

The other key signs the snapshots. A proxy or a certificate authority can stand between device and server, and still nobody but the server itself can say who is in the network.

If somebody copies the line and loses its end, what is left is `https://...#7a68...`. It no longer says how to recognise the server, so the laptop refuses it. If a public authority shall confirm the certificate, the line says so: `https://...#7a68...,public-ca`.

### How a device hears of a change

Asking every second would be wasteful. Asking every minute would be slow. So a device asks once, "anything newer than version 4?", and the server **does not answer until there is**. If nothing happens for 25 seconds, it says "nothing new", and the device asks again. This is called a **long poll**. A lost connection is no problem: the device asks again, with the version it has.

When something changes, the server still waits **half a second** before it answers. Changes often come in groups: you add five rules, or a program adds five hundred. The device then gets one answer with all of them. So a change is heard after about half a second, not at once. Without this pause, each of the five hundred cost every device an answer and a new question. After 256 questions the server told it to be quiet, and the removal of a stolen laptop at the end of the list was heard only a minute later. A reviewer found that.

The answer is a **snapshot**: everything this device needs, and nothing else. Always the whole, never "add this, delete that". So a device that was away for a week needs one answer, like everybody else.

### Why the answer is signed

The server signs each snapshot with its own key. The device accepts it only if

- the signature fits to every single byte,
- it is meant for this device,
- it answers **this** question (the device puts a random number in each question, and the answer must repeat it),
- and its version is not older than the one in use.

The third point looks odd. Is a signature not enough? Think of somebody on the way who keeps genuine answers from last week, when the stolen laptop was still a member. The signatures are right for ever. Without the number, handing out one old answer each day would keep the laptop in the network for a long time.

### Why every question is signed too

There is no login. The device signs **each request** with its path key: what it asks, when, and a random number. So there is no password to steal, and a removed device is out at once.

A recorded request would still have a good signature. So the server accepts only requests from about now, and remembers each random number until its time has passed. What about a restart, when that memory is lost? The server then refuses every time that it could have accepted before the restart. The device is told a time that works, and asks again.

That also helps small devices that start with a wrong clock. They learn the server's time and use it for signing. They never set their clock by it.

And if somebody sets the server's clock back by five minutes? Then a number that was forgotten long ago would count as new, and the recorded request would work again. We tried it, and it did. Now the server looks at its clock once, when it starts. After that it only counts how much time has passed, which nobody can set back. (While the computer sleeps, this count can stand still. Then the server is behind, and tells the devices a time that works, as after a restart.)

### A camera that cannot run MeshNet

At the factory stands a camera, and beside it the desk. The camera cannot run MeshNet, but the desk can lead others there: it is a [gateway](07-subnet-gateway.md). You tell the server two things.

1. **Where it is:** "behind desk is `192.168.10.0/24`". This **publishes** the network. It is only a signpost. Nobody may go there yet.
2. **Who may go there:** "laptop may use `tcp/443` on `192.168.10.50`, behind desk".

```text
          the desk is told                         the laptop is told

  you lead to 192.168.10.0/24              behind desk is 192.168.10.50,
  let the laptop through to                you may use tcp/443 there
  192.168.10.50, tcp/443, nothing else
```

The laptop does not hear that there are 255 more addresses. It has no use for that, and there is a second advantage. Suppose the laptop's own home uses `192.168.10.128/25`. A route to the whole factory network would clash with that. A route to one camera does not.

**The rule does not open the desk itself.** That sounds obvious, but this is where a small mistake would do the most harm. Imagine the rule said "device 2", with a note beside it: "only the machine .50". A program that overlooks the note reads: "the laptop may use device 2". So we write the two in different ways. A device is a number, `2`. Machines behind it are something else, `{"gateway": 2, "prefix": "192.168.10.50/32"}`. Whoever does not know that cannot misread it, only fail.

**If you withdraw the network, its rules go too.** They could also wait until the network comes back. But perhaps somebody else publishes the same addresses next year, in another building. Then old rights would open a stranger's machine. The server's answer and its log show you every rule that went, so you can add them again. If you remove the gateway itself, look into the log: it has these rules too. (All other rules of a removed device are only counted there.)

**The server alone must not decide this.** Whoever got hold of it could turn your laptop into a door to your home. So the contract says that somebody must allow it on the gateway itself as well. Keeping to that is the device's job. The agent cannot ask yet, so [it leaves such networks out](10-managed-connections.md).

### Taking a device out

The laptop is stolen. You remove it.

1. In one step, the server deletes its membership and its rules, writes the log and raises the version.
2. All waiting devices are woken. The laptop gets `removed`. The desk gets a snapshot without the laptop, and from then on refuses its packets. **The lock is on the desk's door, not on the laptop.**
3. Its address **rests** for a day, and then may be used again.

And a device that cannot reach the server at that moment? It does not know, and would still let the laptop in. For this, each snapshot has a **lease**: 24 hours, if you do not change it. Without news from the server for that long, a device must stop. Time in which it sleeps counts too. (Keeping to that is the device's job, and [the agent does](10-managed-connections.md#when-the-server-does-not-answer).) This is a compromise, and you decide:

| Lease | If the server fails | A removed device can still reach others that lost the server |
|---|---|---|
| 5 minutes | The whole network stops after 5 minutes | for 5 minutes at most |
| 24 hours | You have a day to repair it | for a day at most |

That is also why the address rests: until the last lease has ended, somebody may still know it as the laptop's.

### If the power goes

Whatever the server has confirmed is on the disk. The most important rules are not only in our program but in the database itself: one address has one owner, only members have an address, rules exist only between members, the log can only grow. A mistake in our code ends in an error message, not in a wrong network.

## 3. What did we choose, and what did we reject?

SQLite instead of a database server, signed requests instead of logins, one open question instead of asking all the time: compared in [decision 0006](../../records/decisions/0006-control-server.md). How to recognise the server: [decision 0010](../../records/decisions/0010-control-server-tls.md). Networks behind gateways: [decision 0011](../../records/decisions/0011-gateways-in-the-control-server.md). Choices made while building:

- **TLS is what happens if you say nothing.** `--listen-without-encryption` switches it off, and the name says what you get. Use it if a proxy on the same computer does the TLS, or to look at what travels.
- **One connection, one request.** Anybody who finds the server can connect to it. So each connection must have an end: 5 seconds for the TLS handshake, 5 for the head of the request, 5 for the rest. Only a question of a member may stay open longer. If a connection could carry many requests, a client that never reads the answers could keep its place for ever.

- **Only members compete for names and keys.** The first plan was that no two registrations could have the same tunnel key. But public keys are public: a stranger could register yours before you, and lock you out.
- **An approval works from every state.** You can take back a mistake. A device that returns gets a new address and none of its old rules.
- **Unknown fields are errors.** A later version may say "only until Friday". An older program that skips what it does not know would allow more than you meant.
- **A published network is never changed.** The rules about it were checked against it as it was. So withdraw it and publish the new one.
- **A bad relay address does not stop the server.** If you move the relay to an address that a rule leads through a gateway, no device can use that rule. We first wanted the server to refuse to start then. But think of a power failure at night: the server stays off, a day later the leases end, and with them the network. Now it starts and says what is wrong.
- **Asking twice is harmless.** If an answer gets lost, repeat the request. It changes nothing and returns what there is.

### Two traps we fell into

A waiting request does two things: it looks into the database, and then it sleeps until somebody says "something changed". What if the change comes exactly **between** looking and sleeping? Then nobody wakes it, and the device sleeps through the news.

Our code took care of that with the right order and a comment. When we turned the order around, to see whether a test would notice, none did: the gap is a tiny part of a second wide. So we did not write a cleverer test. The server now sleeps "until the version is something else than the 4 that I saw". That is true at once if the change came already, whatever the order.

The other one came with TLS. Suddenly every request of our example device took 44 milliseconds instead of 4. A device first sends the end of the TLS handshake and then its request, both very short. The system likes to collect short pieces: it held the request back until the server had confirmed the first piece. And the server's system waits 40 milliseconds before it confirms, in case there is something to send along. One setting, `TCP_NODELAY`, switches the collecting off. We noticed only because the measurement with 300 devices failed.

## 4. Try it yourself

### The demo

On Linux with Docker, in the repository folder. After the first build it takes about ten seconds.

```sh
tests/network-lab/run.sh control
```

It runs the real server, uses `curl` as the admin, and a [small example program](../../apps/control/examples/device.rs) as the devices. Real output:

```text
--- 1. A new network
the admin token: meshnet-admin-779a4d67... (78 characters, shown once)
settings changed: every device will be told
ready: network home with 10.77.0.0/24, version 2, on https://127.0.0.1:8070
devices join with https://127.0.0.1:8070#b4f275539ac3bdd33c7da763287f02c1611d4af1b88a1b3648f85129df7239d3,sha256:9452a2723339a2b455fbb78b5545b9b4e7f9415155b1534f47a2797a601ee246
--- 2. Two devices ask to join
device 1 is pending
  laptop shows on its own screen: b088-b4c4-a8a3-bee9-8ba2
  laptop heard: refused, pending: this device is pending, not approved
device 2 is pending
  desk shows on its own screen: 5925-2809-1b63-0fc4-9b79
  desk heard: refused, pending: this device is pending, not approved
the admin sees:
  1  laptop  pending  b088-b4c4-a8a3-bee9-8ba2
  2  desk    pending  5925-2809-1b63-0fc4-9b79
--- 3. The admin compares the fingerprints and approves
a wrong fingerprint: 409 wrong_fingerprint
laptop: 200, address 10.77.0.2
desk: 200, address 10.77.0.3
--- 4. One rule. Both devices are already waiting for news
the admin gets: {"id":1,"source":1,"destination":2,"service":"tcp/443"}
both know after 540 ms:
  laptop heard: version 6: I am laptop 10.77.0.2; peers: [desk 10.77.0.3]; rules: [laptop -> desk tcp/443]
  desk heard: version 6: I am desk 10.77.0.3; peers: [laptop 10.77.0.2]; rules: [laptop -> desk tcp/443]
  guest heard: version 6: I am guest 10.77.0.4; peers: []; rules: []
everybody is also told how to find and recognise the relay:
  203.0.113.1:8080, tls: ['sha256:80fdbee8fdaafb5ed877aeb72720910ce411e50d63af59e355f82a2b07492b20']
--- 5. Requests that are not genuine
a genuine request:              200 a snapshot
the same one again:             401 repeated
a genuine one, page changed:    401 signature
a stranger's:                   403 not_registered
the admin's page, wrong token:  401 not_admin
--- 6. OpenSSL, which shares no code with us, checks the signature on the snapshot of desk
  as received:            Signature Verified Successfully
  one digit of 443 changed: Signature Verification Failure
--- 7. kill -9 in the middle of many changes, three times
  round 1: 150 rules confirmed, 0 of them lost; 1 written but not confirmed in time; file check: ok
  round 2: 300 rules confirmed, 0 of them lost; 2 written but not confirmed in time; file check: ok
  round 3: 452 rules confirmed, 0 of them lost; 2 written but not confirmed in time; file check: ok
  both devices found the server again and have version 460
--- 8. The laptop is stolen. The admin removes it while both devices wait for news
both know after 540 ms:
  laptop heard: refused, removed: this device is removed, not approved
  desk heard: version 461: I am desk 10.77.0.3; peers: []; rules: []
the next device gets 10.77.0.5, not 10.77.0.2, which rests for a day
--- 9. A camera that cannot run MeshNet. The desk stands beside it and becomes the gateway
a rule before the network is published: 409 not_published
the admin gets: {"id":1,"gateway":2,"prefix":"192.168.10.0/24"}
a part of it behind somebody else:      409 overlap
the admin gets: {"id":456,"source":3,"destination":{"gateway":2,"prefix":"192.168.10.50/32"},"service":"tcp/443"}
  desk heard: version 464: I am desk 10.77.0.3, gateway to 192.168.10.0/24; peers: [guest 10.77.0.4]; rules: [guest -> 192.168.10.50/32 behind desk tcp/443]
  guest heard: version 464: I am guest 10.77.0.4; peers: [desk 10.77.0.3]; rules: [guest -> 192.168.10.50/32 behind desk tcp/443]
  (the guest is not told that there is more than this one machine)
the desk no longer leads there:
the admin gets: {"id":1,"gateway":2,"prefix":"192.168.10.0/24","rules":[{"id":456,"source":3,"destination":{"gateway":2,"prefix":"192.168.10.50/32"},"service":"tcp/443"}]}
  desk heard: version 465: I am desk 10.77.0.3; peers: []; rules: []
  guest heard: version 465: I am guest 10.77.0.4; peers: []; rules: []
--- 10. A recorded request, and a clock that goes wrong for a while
a request is recorded on the way:             200 a snapshot
the clock is 300 s ahead, the same again:     401 repeated
somebody sets it back, the same again:        401 repeated
--- 11. The log
   465  admin     network withdrawn: 192.168.10.0/24 behind desk (device 2), rules: 1; rule 456: guest (device 3) -> 192.168.10.50/32 behind desk (device 2) tcp/443
   464  admin     rule added: rule 456: guest (device 3) -> 192.168.10.50/32 behind desk (device 2) tcp/443
   463  admin     network published: 192.168.10.0/24 behind desk (device 2)
   462  admin     device approved: new-laptop (device 4), fingerprint cc8f-1cd1-4c76-36cf-57b4, address 10.77.0.5
  ...
     1  console   network created: home with 10.77.0.0/24
     2  console   settings changed: lease 86400 s, STUN 203.0.113.1:3478, relay 203.0.113.1:8080
     2  device 1  asked to join: laptop (device 1), fingerprint b088-b4c4-a8a3-bee9-8ba2
     2  device 2  asked to join: desk (device 2), fingerprint 5925-2809-1b63-0fc4-9b79
     3  admin     device approved: laptop (device 1), fingerprint b088-b4c4-a8a3-bee9-8ba2, address 10.77.0.2
     4  admin     device approved: desk (device 2), fingerprint 5925-2809-1b63-0fc4-9b79, address 10.77.0.3
     4  device 3  asked to join: guest (device 3), fingerprint 8afa-06e7-7462-8f88-1f54
  DELETE FROM audit: the audit log is append-only
  UPDATE audit SET actor = 'nobody': the audit log is append-only
--- 12. What could somebody on the way read?
  with-tls,    2295148 bytes: the admin token 0 times, virtual addresses 0 times, secret keys 0 times
  without-tls,  19932 bytes: the admin token 1 times, virtual addresses 5 times, secret keys 0 times
--- 13. Somebody on the way plays the server
The certificate says "meshnet", and an authority that the admin's computer trusts signed it.
desk says: it shows a certificate that is not in `tls`. Either it was given a new one, or something ...
the admin's curl: (90) SSL: public key does not match pinned public key
the attacker: 1 connections accepted, 1 refused, 0 bytes read, the admin token 0 times, virtual addresses 0 times
the same if curl is given the certificate only, and not its key:
the attacker: 1 connections accepted, 0 refused, 1407 bytes read, the admin token 1 times, virtual addresses 3 times
the same with the fingerprint of the attacker in the join line:
the attacker: 2 connections accepted, 0 refused, 1622 bytes read, the admin token 0 times, virtual addresses 2 times
RESULT: PASS
```

What to look for:

- **3: a wrong fingerprint** is refused, although the admin's token is right.
- **4: the guest** is a member too, but shares no rule. It does not learn that the other two exist. The line about the relay is the example from `control.toml`; no relay runs in this demo.
- **5: the same request again** is refused, although not a byte is wrong with it.
- **6: a second opinion.** OpenSSL shares no code with us. It accepts the snapshot, and refuses it with one digit changed.
- **7: `kill -9`** ends a program without any warning. Six programs were adding rules at that moment. Python then reads the database file directly. A rule that is "written but not confirmed" is normal: the server was killed after writing and before answering.
- **8: the next device** gets `.5`. The laptop's `.2` rests.
- **9: the camera.** The desk is told that it leads to `192.168.10.0/24`. The guest hears of one address only; the demo searches its snapshot for the rest. At the end the network is withdrawn, and the answer shows the rule that went with it. There is no camera in this demo, and no packet: it is about who is told what.
- **10: the clock.** The server alone is shown a clock that runs five minutes ahead and is then set back.
- **12: the same search twice.** With TLS it finds nothing. For the second recording the server runs with `--listen-without-encryption`, and one question of the admin is enough to give the token away. No secret key ever travels.
- **13: the attacker** is a program that shares no code with ours. First only the fingerprint stops it for the desk, and the pinned key for `curl`: that connection was accepted and then dropped, before a single byte was sent. In the second attempt `curl` has only the certificate, believes the other authority too, and gives the token away. In the third the desk was given the wrong fingerprint, and the attacker reads what it asks and gets. So copy the line from the server itself, over a way you trust. Even then the attacker cannot change a snapshot, because the server's own key signs it.

A second run takes less than a minute. There a [device written in Python](../../apps/control/lab/stranger.py), from the contract alone, meets the server; the disk gets full; a thousand strangers connect and say nothing; and four admins and twelve devices do everything at once while the server is killed again and again:

```sh
tests/network-lab/run.sh control stress
```

```text
--- Does a device that knows only the contract get along with the server?
  ok  a stranger gets no snapshot
  ok  a rule is added
  ok  laptop and desk know each other, the guest nobody: [1, 1, 0]
  ok  no rule about a network that nobody published
  ok  the desk becomes a gateway
  ok  a rule for one camera there; the answer has the form of the request
  ok  asked again, it is the same rule
  ok  the desk knows what it leads to
  ok  the guest knows the camera
  ok  but not the size of the network, and the laptop nothing of it
  ok  withdrawn, with the rule about it
  ok  and both have heard
--- The disk is full
  ok  after 16 rules the server says that it cannot save more
  ok  devices still get their snapshot
  ok  with space again it goes on, without a restart
  ok  0 confirmed rules lost, 0 too many
  ok  the file is sound
--- A thousand strangers connect and say nothing
  ok  with all places taken, a member is sent away
  ok  after 5.1 s the strangers are gone, and it gets in
  ok  the server can still write to its database
--- Four admins, twelve devices, and kill -9 now and then, for half a minute
  the admins got: {200: 1936, 409: 397, 201: 648, 204: 240, 400: 31, 404: 2, 'no answer': 218}
  ok  the server never failed
  ok  complaints of the devices: []
  ok  10 members, all inside the network
  ok  none of the 20 resting addresses is in use
  ok  2 published networks, none overlaps another, and 5 rules about machines in them
  ok  gateways were given such rules 164 times, always with their network
  ok  1109 log entries, no version missing
  ok  of 20 addresses given back, 0 were given out again before the lease ended
  ok  the file is sound
RESULT: PASS
```

### By hand

Nothing here needs special rights, and the server can only be reached from your own computer. Build it first:

```sh
cargo build -p meshnet-control --bins --examples
```

**Terminal 1, the admin.** Create a network. The token is shown only once, so keep it in a variable:

```sh
token=$(./target/debug/meshnet-control init /tmp/mn-control home 10.77.0.0/24)
```

**Terminal 2, the server.** It runs until Ctrl-C:

```sh
./target/debug/meshnet-control run /tmp/mn-control
```

```text
ready: network home with 10.77.0.0/24, version 1, on https://127.0.0.1:8070
devices join with https://127.0.0.1:8070#6870eade41eabe90cf34c7e2726bfcb56aaea2a69d50ff9b379d151dccfe5a6f,sha256:427165c638d268606993d6a93aa1d5ab37b0add177df4bc6976fc5d201ca612d
```

**Terminal 3, two devices.** Put your own line in place of `JOIN`, in quotes:

```sh
join='JOIN'
./target/debug/examples/device /tmp/mn-laptop register "$join" laptop
./target/debug/examples/device /tmp/mn-laptop fingerprint
./target/debug/examples/device /tmp/mn-desk register "$join" desk
./target/debug/examples/device /tmp/mn-desk fingerprint
```

```text
device 1 is pending
6b12-9649-a554-f5df-e4cf
device 2 is pending
386d-25ec-bdcb-c73c-a15c
```

**Terminal 1 again.** Tell curl once where the server is, how to recognise it, and who you are. Only you can read that file. Then see who waits, and compare:

```sh
openssl x509 -in /tmp/mn-control/tls.crt -pubkey -noout > /tmp/mn-admin.pub
(umask 077; cat > /tmp/mn-admin.curl) <<END
silent
show-error
cacert = "/tmp/mn-control/tls.crt"
pinnedpubkey = "/tmp/mn-admin.pub"
connect-to = "::127.0.0.1:8070"
header = "authorization: Bearer $token"
END
api=https://meshnet/v1/admin
admin() { curl -K /tmp/mn-admin.curl "$@" | python3 -m json.tool; }
admin $api/devices | grep -E '"(id|name|state|fingerprint)"'
```

```text
            "id": 1,
            "name": "laptop",
            "state": "pending",
            "fingerprint": "6b12-9649-a554-f5df-e4cf",
            "id": 2,
            "name": "desk",
            "state": "pending",
            "fingerprint": "386d-25ec-bdcb-c73c-a15c",
```

(The certificate says `meshnet` wherever the server runs, so that is the name in the address. To work from another computer, copy `tls.crt` there. It is public. [Why the key is in there twice](../../contracts/admin-api/README.md#is-it-the-right-server).)

Approve both, with the fingerprints that **your** devices showed, and allow something:

```sh
admin $api/devices/1/approve -d '{"fingerprint": "6b12-9649-a554-f5df-e4cf"}'
admin $api/devices/2/approve -d '{"fingerprint": "386d-25ec-bdcb-c73c-a15c"}'
admin $api/rules -d '{"source": 1, "destination": 2, "service": "tcp/443"}'
```

**Terminal 3.** Let the desk follow the network:

```sh
./target/debug/examples/device /tmp/mn-desk watch "$join"
```

**Terminal 1.** Remove the laptop, and look at terminal 3 while you press Enter:

```sh
admin -X DELETE $api/devices/1
admin $api/audit | grep -E '"(version|actor|action|detail)"'
```

Terminal 3 shows:

```text
[  0.11s] version 4: I am desk 10.77.0.3; peers: [laptop 10.77.0.2]; rules: [laptop -> desk tcp/443]
[  2.52s] version 5: I am desk 10.77.0.3; peers: []; rules: []
```

**A camera behind the desk.** The laptop is gone, so let another device in first. In terminal 3, stop `watch` with Ctrl-C, then:

```sh
./target/debug/examples/device /tmp/mn-phone register "$join" phone
./target/debug/examples/device /tmp/mn-phone fingerprint
```

**Terminal 1.** Approve it with **its** fingerprint, publish the network, and allow one machine:

```sh
admin $api/devices/3/approve -d '{"fingerprint": "PUT IT HERE"}'
admin $api/published -d '{"gateway": 2, "prefix": "192.168.10.0/24"}'
admin $api/rules -d '{"source": 3, "destination": {"gateway": 2, "prefix": "192.168.10.50"}, "service": "tcp/443"}'
```

**Terminal 3.** See what each of them is told. Stop each with Ctrl-C:

```sh
./target/debug/examples/device /tmp/mn-phone watch "$join"
./target/debug/examples/device /tmp/mn-desk watch "$join"
```

```text
[  0.76s] version 8: I am phone 10.77.0.4; peers: [desk 10.77.0.3]; rules: [phone -> 192.168.10.50/32 behind desk tcp/443]
[  0.34s] version 8: I am desk 10.77.0.3, gateway to 192.168.10.0/24; peers: [phone 10.77.0.4]; rules: [phone -> 192.168.10.50/32 behind desk tcp/443]
```

Stop all programs with Ctrl-C and clean up:

```sh
rm -r /tmp/mn-control /tmp/mn-laptop /tmp/mn-desk /tmp/mn-phone /tmp/mn-admin.curl /tmp/mn-admin.pub
```

### For other computers

Write the address of one network card into `control.toml`, or `0.0.0.0:8070` for all of them, and start the server again:

```text
ready: network home with 10.77.0.0/24, version 5, on https://0.0.0.0:8070
devices join with https://<address of this computer>:8070#6870eade...,sha256:427165c6...
```

The server cannot know which of its addresses the devices can reach, so you fill that in. **We have only tried this on one computer and between simulated networks.** Read [what is not safe](#5-what-works-what-doesnt-what-is-unproven) before you do it on the internet.

`tls.key` and `tls.crt` lie in the server's folder. If one of them is missing, the server does not start, because a new pair would lock out every device. If both are missing, for example in a backup made before there was TLS, it makes a new pair, and every device needs the new line.

**With a public authority**, copy its `privkey.pem` to `tls.key` and its `fullchain.pem` to `tls.crt`, after every renewal too; the server notices within seconds and disconnects nobody. The fingerprint changes each time, so the server prints a second line for devices, with a gap for the name:

```text
https://<name in the certificate>:8070#6870eade...,public-ca
```

**Behind a proxy** on the same computer that has such a certificate, start the server with `--listen-without-encryption` on `127.0.0.1`. It prints that line too. Put the proxy's port in. Never give a device the line with `http://`: it is only right on this computer. **We have tried neither with a real certificate.**

### The other commands

| Command | Use |
|---|---|
| `meshnet-control new-admin-token <folder>` | The token was lost or seen by somebody. The old one stops working at once, also while the server runs |
| `meshnet-control restored <folder>` | You put a backup back. Shows a new admin token. See below |

Each token is shown once. If it cannot be written, for example into a file on a full disk, the command ends with an error and says how to get another one.

Settings are in `control.toml` in the server's folder: address, lease, STUN server and relay. They count from the next start. The line about the relay is the one that the relay [prints itself](08-relay-tls.md). The server reads it exactly as an agent would. So a mistake shows when the server starts, and not on every device:

```text
error: /tmp/mn-control/control.toml: the relay needs a `tls` entry. Copy it from the line that the relay prints when it starts: tls = ["sha256:..."]. Or write tls = "public-ca" if it has a certificate from a public authority, or tls = "none" to go without protection
```

Everything the admin and the devices can ask is described in [the admin contract](../../contracts/admin-api/README.md) and [the device contract](../../contracts/device-sync/README.md).

**Backup:** stop the server and copy the whole folder. The copy contains the server's secret key, so protect it.

**Put a backup into an empty folder, never over an old one.** A server that was killed, or lost its power, leaves its last changes in a second file, `control.db-wal`. SQLite cannot know which database they belong to. It would add them to your backup, and you would have the state that you wanted to get rid of, or a mixture of both. A backup of a killed server contains this file too, and there it is needed. So no program can decide for you whether it belongs there. (`init` can: a new network needs nothing old, so it deletes the file.)

Whoever you removed since the backup **is a member again**. The devices notice that the version went back and refuse it, until you run `restored`. That command does five things:

- It reads the whole database. If something is damaged, or missing in the log, or if there are more or fewer members or published networks than the log says, it refuses and changes nothing.
- It says **which state this is**: the version, and time and kind of the last entry in the log. It must be the last change before you made the backup. Is it a later one, or an older one? Then something was mixed in. Begin again with an empty folder.
- Devices accept the older state from now on.
- There is a **new admin token**, shown once. All earlier ones stop working. Perhaps you had replaced a stolen one after the backup, and the backup would bring it back.
- It lists the members, and the networks that are published again. Remove what should not be there while no device can reach the server yet.

A device that joined after the backup is unknown now, and must join again. Its number and its address are given to the next ones who ask.

If you forget it, the first device that names its newer version gives it away. The server then says so loudly, once for each device, and lists the device under `devices_ahead` in the status:

```text
WARNING: desk (device 2) has version 9 of this network, but this database is only at 4.
Somebody has probably put an older backup back. Then devices that were removed since are
members again, and the others refuse to go back. Stop the server now, and run:
  meshnet-control restored <folder>
```

(A member that lies can cause this warning too, but nothing more.) One case stays unseen: no device asks while the server is behind, and then you make exactly as many new changes as were lost. The numbers are equal again, although the content is not. A device that has the old version of that number notices nothing until the next change, or until it renews its lease.

### The tests

On Linux or Windows:

```sh
cargo test -p meshnet-control-domain -p meshnet-storage -p meshnet-control
```

Expect 97 passes: 18 for what travels, 25 for the database, 54 for the server. On Windows it is three fewer, about files that only Linux has, and [one of them fails](../README.md#what-is-open). One more is skipped: it is a measurement. In a release build in the lab, 300 devices were waiting when a rule was added. All 300 had their new snapshot 517 to 527 milliseconds later, through TLS, in five rounds. Of that, 500 are the pause in which the server gathers changes. Server and devices ran on the same computer, so this says nothing about a real network.

## 5. What works, what doesn't, what is unproven

**Works**, tested on Linux. Whatever is not from the lab was also tested on Windows, with one failure: there, a client that never reads its answer was not seen to lose its place. Where a server is needed it is the real one, with real connections, all on one computer:

| Claim | How it was tested |
|---|---|
| Two approvals at the same time never give one address twice | 24 requests at once for 5 addresses; and four threads, each with its own connection to the database |
| A full network leaves nothing half done | Everything stored compared before and after |
| Without a log entry nothing changes, and a change that breaks in the middle is undone | Each of the 12 kinds of change, with a log that cannot be written; a removal whose last step fails |
| A device that is not approved, rejected or removed gets no snapshot, also if it was waiting | Real waiting requests |
| With TLS, neither the admin token nor a virtual address can be read on the way | Linux lab: a recording of a whole story, searched by a program that finds both without TLS |
| Somebody with another certificate hears nothing, neither from a device nor from `curl` | In memory with our own client; in the lab with an attacker and a client that share no code with ours |
| Neither side falls back to an open connection, and a join line that lost its end is refused | Tests; the line was cut at every single place |
| A replaced certificate is used without a restart, and open questions are still answered | The real program |
| Not even an authority that the admin's computer trusts can help an attacker | In the lab, with such an authority: refused with the recipe of the contract. With the certificate alone, `curl` gave the token away |
| Endless requests do not fill the memory | 850 strangers sent 390 kB each at the same time: the server used 21 MB at most, and 360 MB before there was a limit |
| Whoever never reads an answer loses the place after the longest time that a connection may take, and a question may take all of its time | A server with one place and pages made for this |
| Whoever is silent or slow is thrown out, and a member that goes away leaves its place | Clients that stop at five different places, and one that sends a letter now and then. In the lab 1,000 silent strangers, while the server may have no more than 1,024 files open: a member got in after 5 seconds |
| A forged, changed, repeated or old request is refused, also after a restart, and when the clock is set back | One by one; the restart with `kill -9`; the clock in the demo, with a server that is shown a false one |
| A snapshot that is changed, for another device, for another question or older is refused | One by one, and with OpenSSL as a second opinion |
| `kill -9` loses nothing that was confirmed | Six times during several hundred changes, and in both demos |
| A full disk loses nothing that was confirmed either, and the server goes on when there is space again | Linux lab, a disk of 700 kB |
| After hundreds of quick changes a removal is still heard in time | 400 rules, then a removal: a handful of snapshots, heard in less than 2 seconds |
| An old backup is noticed, and brings no old admin token back | A real copy of the database, put back after a removal and a new token |
| A new network takes nothing from an old one | A server killed with changes in `control.db-wal`, only `control.db` deleted, then `init` |
| A backup mixed with a later state is refused, or `restored` shows the later time | Three mixtures: with all later changes, with only the latest one, and with only the latest sixty |
| The next server waits until the last change of the one before is finished | A change that outlasts its server |
| Whoever stops reading what the server prints holds nobody up, for example with Ctrl-S in its terminal | Its outputs lead into a pipe that is full; it still answers, and still ends |
| `init` can be interrupted at any moment | Killed 40 times; then there is a complete network, or `init` can be repeated |
| The contract is enough to write a device | A device in Python that shares no code with ours: twelve of them, four admins, and `kill -9` now and then, for half a minute |
| A device hears nothing about devices it shares no rule with | Four devices, three rules |
| A rule for one camera opens the camera, and not its neighbour, another port, or the gateway | Two engines built from two snapshots, also with a laptop that gives itself more rights |
| Two published networks never overlap, and a rule never leads outside the network of its gateway | The database refuses each of 39 wrong entries. In the lab four admins publish, withdraw and remove at the same time, with `kill -9` now and then |
| Nothing comes back when the same network is published again | After a withdrawal, and after the gateway was removed |
| A visitor is not told how large the network is | The signed snapshot searched, also by the device in Python |
| A database from before the gateways keeps its rules and their numbers | With rules, with none left, and with none ever |
| The server starts although the relay is where a rule leads through a gateway, and says so | The real program |
| An address rests until the last lease has ended, also if the lease was made shorter meanwhile | With a pretended clock |
| A snapshot is enough to run a device | Two [engines](04-engine.md) built from two snapshots pass a packet, and stop when the rule is gone |
| What the admin writes about the relay reaches the device unchanged | Each of the three ways to write `tls`: the config made from a snapshot equals the one from a file |

We also removed or changed 123 single checks in the code, one at a time, and ran the tests again. Each time at least one test failed. 19 of them are about TLS and the limits, 50 about networks behind gateways. For two the test had to be made stricter first.

**What is not safe:**

- **You must trust the server completely.** Whoever controls it can invent a device and approve it. Only a door to the network around a device needs somebody at that device too, and only once the agent keeps to that.
- **A rule for a whole published network includes the gateway's own address in it**, and so its services. Name single machines.
- **Anybody who can reach it can fill the waiting list.** It has 100 places. New devices must then wait until you reject some.
- **Strangers can still take all places**, for up to 15 seconds at a time, again and again. There are 900, because each connection needs an open file and Linux gives a program 1024 of them by default. Devices then keep what they have until their lease ends, but hear of no change. There is no limit for each address, because a whole office can be behind one.
- **One member can take a quarter of the places**, with 250 questions at once. A few stolen devices together could keep everybody else out, the admin too. Then restart the server where only you can reach it, and remove them.
- **A new certificate must be told to every device by hand.** It is rarely needed: whoever could read `tls.key` could read `control.db` beside it, and then only a new network helps.
- **The server's secret key lies unencrypted in `control.db`.** On Linux only its owner can read the file. On **Windows it gets the permissions of the folder**.
- **There is one admin.** Whoever has the token can do everything, and the log only says "admin".
- **The log is protected against our mistakes, not against someone who can write to the file.**
- **The server's own clock should be right.** The rest of an address is measured with it. If it is set back and the server is then **restarted**, a request recorded in the minutes between could be accepted once more. Whoever recorded it would get the snapshot of that device: names, addresses and public keys, but no secret.

**Does not work yet:**

- **Whether the lease is kept is up to the device.** Our agent keeps to it; the server cannot check.
- **The relay still has its own list** of who may talk to whom, given on its command line. [`meshnet-admin`](10-managed-connections.md#one-server-on-the-internet) writes it from the rules.
- **You cannot see whether a published network works.** The gateway may be off, unplugged, or not willing.
- **To move a network to another gateway takes several requests**: withdraw, publish, and each rule again. Visitors can notice the time in between.
- **A network cannot be renamed or deleted** through the server, and its addresses cannot be changed later. One server can have [several networks](11-admin-page.md).
- **You cannot see who is online**, or whether a device has applied its snapshot.
- **After a restored backup**, device numbers and addresses given out since then are unknown to the server, and it gives them to the next devices at once. Others may know them as somebody else's until their lease ends.
- **One token for everything.** The [web page](11-admin-page.md) needs it too. There are no separate persons.

**Unproven:** macOS (the server has only run there inside the agent's tests); a power failure (`kill -9` is not one; we only checked that the database is told to wait for the disk each time); more than 300 devices (more than 900 cannot wait at the same time); running for days; a certificate from a real authority in the server itself. With nginx in front of it, and there such a certificate, [it has worked](10-managed-connections.md). No security expert has reviewed this.

## 6. Where is the code?

In reading order:

1. [`request.rs`](../../crates/control-domain/src/request.rs) and [`snapshot.rs`](../../crates/control-domain/src/snapshot.rs): what travels, and what makes it trustworthy.
2. [`0001_control_server.sql`](../../db/migrations/0001_control_server.sql): **the heart.** The rules that hold in any case. [`0002_networks_behind_gateways.sql`](../../db/migrations/0002_networks_behind_gateways.sql) adds those for gateways.
3. [`devices.rs`](../../crates/storage/src/devices.rs): registering, approving, removing. [`published.rs`](../../crates/storage/src/published.rs): networks behind gateways. And `change` in [`lib.rs`](../../crates/storage/src/lib.rs): all or nothing.
4. [`guard.rs`](../../apps/control/src/guard.rs): is this request fresh?
5. [`device.rs`](../../apps/control/src/device.rs): the question that stays open. Then [`admin.rs`](../../apps/control/src/admin.rs).
6. [`join.rs`](../../crates/control-domain/src/join.rs): the line for devices. And [`connections.rs`](../../apps/control/src/connections.rs): how long anybody may take. TLS itself is in [`crates/tls`](08-relay-tls.md#6-where-is-the-code).
7. [`program.rs`](../../apps/control/tests/program.rs): the server killed in the middle of its work. [`engines.rs`](../../apps/control/tests/engines.rs): two devices made from two snapshots. [`tls.rs`](../../apps/control/tests/tls.rs): strangers, impostors and slow clients.
8. [`lab/demo.sh`](../../apps/control/lab/demo.sh): the demo.

## 7. Words to know

| Word | Meaning |
|---|---|
| **Control server** | Knows who is in the network and who may do what. Carries no data |
| **Register** | A device introduces itself. That alone gives it nothing |
| **Join line** | Where the server is and how to recognise it, in one line for each device |
| **Member** | An approved device. It has an address |
| **Fingerprint** | A short form of a device's public keys, for people to compare |
| **Signature** | Proof that the owner of a key made exactly this text |
| **Nonce** | A random number used once, so that no two requests are the same |
| **Replay** | Sending somebody's genuine message a second time |
| **Snapshot** | Everything one device needs to know, at one version |
| **Version** | Rises by one with each change that devices must know |
| **Generation** | Changes when a backup was put back, so that devices accept the lower version |
| **Lease** | How long a snapshot may be used without hearing from the server again |
| **Long poll** | A question that stays open until there is an answer |
| **Token** | A long random text. Whoever has it is the admin |
| **Audit log** | Who changed what, and when |
| **Gateway** | A member that leads others to machines without MeshNet |
| **Publish** | Say which network is behind a gateway. A signpost, not a permission |
| **Prefix** | A block of addresses, such as `192.168.10.0/24`. [Explained here](03-addresses-and-access.md#first-what-does-19216810024-mean) |
| **Transaction** | Several changes that the database makes together, or not at all |
| **SQLite** | A database that is one file, and part of our program |
