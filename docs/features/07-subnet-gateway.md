# 07: The subnet gateway, reaching machines that cannot run MeshNet

> **Works in the Linux lab, between simulated routers.** The gateway must be a Linux computer. The visiting device was a Linux computer too: on **Windows** the decisions pass their in-memory tests, but the route has never been installed there. Nothing has run on a real site.

## 1. What problem does this solve?

At a factory stands a camera. It has a small web page, and you want to open that page from home. You cannot install a program on a camera, and nobody wants to touch the settings of a machine that works.

But beside it stands a computer that *can* run the [agent](05-agent.md). This computer becomes the **gateway**: it takes your packets out of the encrypted tunnel, passes them to the camera, and brings the answers back.

The easy way to build this would open the whole factory network to everybody who has the tunnel. So the real task is: **this laptop, this one camera, this one port, and nothing else.**

## 2. How does it work?

```text
  laptop, at home                gateway, at the factory            camera
  10.77.0.2                      10.77.0.10   192.168.10.10         192.168.10.50
      |                              |              |                    |
      |    encrypted tunnel          |              |   ordinary cable   |
      +==============================+   the kernel +--------------------+
                                     |   passes it on
                                engine: may
                              THIS laptop use
                              THIS port THERE?
```

`192.168.10.0/24` means "all addresses that begin with `192.168.10.`" ([explained here](03-addresses-and-access.md#first-what-does-19216810024-mean)).

### One click, step by step

The gateway's config says that it **publishes** `192.168.10.0/24`. The laptop's config says that the gateway does. A rule on both says: `laptop` may use `tcp/443` on `192.168.10.50`.

1. **The laptop learns the way.** When its agent starts, it tells the system: "packets for `192.168.10.0/24` go into the virtual card". Before that, it looks whether this computer is in such a network itself. More about that below.
2. **You open `https://192.168.10.50`.** The packet lands in the virtual card. The engine asks: whose address is this? The gateway's. May we? Yes. So it is encrypted for the gateway.
3. **The gateway decrypts it.** That proves that `laptop` sent it. Now the question that matters: may `laptop` use TCP port 443 on `192.168.10.50`? The gateway looks in **its own** copy of the rules.
4. **The kernel passes it on.** The engine hands the packet to the system, and the system sends it out through the card that leads to the camera. On the way it writes its own address, `192.168.10.10`, in place of the laptop's.
5. **The camera answers.** It sees a neighbour asking, and answers the neighbour. It has never heard of `10.77.0.2` and needs no route to it. That is why nothing on the camera must be changed.
6. **Back again.** The kernel remembers whose question this was and writes the laptop's address back. The engine sees the answer to a conversation that it allowed, and encrypts it. The laptop accepts it, because an answer from `192.168.10.50` may come from this gateway, and from nobody else.

Step 4 has a price: the camera's own log shows only the gateway. Who it really was, only the gateway knows.

### Two doors, one lock

Two parts could stop a packet: our engine and the kernel's packet filter. Two places that decide would sooner or later disagree. So **only the engine decides who may do what**. The kernel gets a handful of fixed rules that say *where* a forwarded packet can go at all: from the tunnel to the published network, and back as an answer. They would still hold if the engine had a mistake.

This has a pleasant result. The kernel remembers open connections for days. If you take a rule away in the middle of a download, the kernel still knows the connection. But no packet reaches the kernel any more, so its memory opens nothing.

### What changes on the gateway computer

Exactly three things, and all are put back at the end:

- **One table of rules** of our own, named `meshnet`. No other table is touched.
- **Forwarding** for the card to the factory network. A computer normally throws away packets that are not for itself. There is one big switch to change that, for all cards at once. We do not use it, since the computer would then connect *all* its networks.
- **A note** about how it was before. Linux keeps a free number for each card, called `tag`, for whoever needs one. We write it there. So the note is always about exactly this card, and disappears with it. If another program already uses that number, we change nothing at all and say so. If one starts to use it while we run, we put everything back within five seconds and leave its number alone.

Switching on even one card has a side effect: the camera could now use the gateway as a router. It would get into the gateway's other networks. And even out by the card it came in by, it would get further than before: as "the gateway" past a router that blocks the camera, or to a neighbour that the switch keeps apart from it. One of our rules forbids what we had made possible.

There is one exception. If the card to the published network is a **bridge**, for example to virtual machines, some systems show our rules even what the bridge passes on between its own ports, and that must go on. Our rule does not tell this apart from real routing. It could, by the hardware number a packet is addressed to; we have not built that. So **on a bridge, a machine of the published network can use the gateway as a router to another place on the same bridge**, and out through a router that is there. Its way to other cards is closed as everywhere. If that matters to you, do not publish a network whose card is a bridge.

The order matters. First the note, then the rules, then forwarding; and at the end in the opposite order. If the agent is killed at any moment, it cannot clean up, but what is left is enough for the next start. That one puts everything back and says so. Until then the rules stay too, so what is left open is guarded.

And if the next agent starts while the last one is still tidying up? Both would work on the same settings. So an agent keeps its virtual card until everything is back. The system gives a card to only one program at a time, and the next agent waits for it.

### When both networks have the same addresses

Millions of home networks use `192.168.1.0/24`. If the factory does too, `192.168.1.50` could be the camera or your own printer.

**Your own network always goes first.** So does a route of yours that throws such packets away (`blackhole`, `unreachable`, `prohibit`), if its block is smaller, or the same with a metric of 5000 or less. The metric is the number that decides between two routes for the same addresses, and 5000 is that of ours. With a higher one, yours is a safety net for the time when ours is gone, and disturbs nobody. In any table other than `main` it always counts as going first. For the table `default`, which the kernel asks last, that is wrong: such a route there keeps ours away for no reason. Put it in `main` instead. The route is not installed, the log says why, and everything else keeps working. Every five seconds the agent looks again: when you leave that network, the way to the factory opens, and when you come back, it closes. If another program has deleted the route, it is put back.

There is no trick to reach both. Somebody must change the addresses of one network.

### A gateway that also runs Docker

A container can be **published** too, in Docker's sense: `docker run -p 8080:80` makes port 8080 of the computer lead to port 80 in the container. Docker does that by writing another destination on the packet. So a packet that the laptop sends to `10.77.0.10` port 8080, which the engine has allowed as "the gateway, port 8080", is suddenly one that must be forwarded, to a network that we do not publish.

What works on a computer that publishes a network, and what does not:

| | |
|---|---|
| The container at the gateway's **virtual** address, `10.77.0.10:8080` | Works, if a rule allows this port of the gateway |
| The container at the gateway's address **in the published network**, `192.168.10.10:8080` | Closed |
| A container that begins a conversation with a device in the mesh | Closed |

An ordinary device has none of these limits, because it has none of our kernel rules. So they also begin **the moment you add `publishes` to the config of a computer** whose containers used the mesh until then. If a container must begin conversations, run it on another device, or give it the network of the computer itself (`--network host`).

### The tunnel must not run inside itself

The gateway's own address, `192.168.10.10`, lies in the network it publishes. Suppose the path finder tried to reach the gateway there. The encrypted packets would follow the new route into the virtual card, be encrypted again, and go round in a circle. So the path finder is told to leave these addresses alone, **before** the route exists, and until it is gone. For the same reason a config is refused if the relay or the STUN server has an address in a network behind somebody else.

## 3. What did we choose, and what did we reject?

The kernel forwards instead of a TCP/IP stack of our own; rules go in through the program `nft`: compared in [decision 0007](../../records/decisions/0007-subnet-gateway.md). Choices made while building:

- **We never touch another firewall's rules.** Docker and ufw drop every forwarded packet they do not know, and no rule of ours can overrule that. The agent notices it and prints the exact command. You decide.
- **Published networks may not overlap**, not even within one device. So an address behind a gateway always has exactly one owner, and a rule can only mean one machine.
- **A gateway publishes only a network it is plugged into**, or a part of one. If it leaves that network, forwarding stops within five seconds. Otherwise packets for `192.168.10.50` would go to whatever network it is in then.
- **The list can change while running**, on both sides. A conversation that is allowed before and after does not notice, unless its network moved to another gateway.
- **The last word about forwarding is not ours.** If Docker switches it on for the whole computer while we run, Docker needs it. Then we leave it on when we stop.

### Two traps we fell into

**A lie about the sender.** Hiding the laptop behind the gateway's address was one rule: "whatever comes from a virtual address gets my address". On a computer that forwards anyway, a second machine at the factory could simply *write* a virtual address on its packet, and the gateway sent it on under its own good name. We fixed that, and overlooked that programs on the gateway itself believed the lie as well. Now the first rule of all says: a virtual address that does not come out of the tunnel, or from this computer itself, is dropped.

**A note in the wrong place.** The note used to be a file, named after the number of the computer's network surroundings. Files stay when the thing they describe is gone. A failed start left one behind that blocked every later start. A new agent took one over that the old agent then deleted. And Linux gives such numbers out again, so a note could describe somebody else's cards. Three bugs, one cause. Now the note is where the change is.

## 4. Try it yourself

### The demo

On Linux with Docker, in the repository folder. After the first build it takes about half a minute.

```sh
tests/network-lab/run.sh gateway
```

It builds four small internets side by side and removes them afterwards. In each, the gateway stands behind the router of a site, together with a camera and a printer that have no MeshNet and only know their own network. Every machine has its own cards, routes and rules, as if it were a separate computer. The programs that talk are the ordinary `ping` and small Python programs.

Real output of the first situation, without the gateway's log at the end:

```text
=== One service on one machine, and nothing else
--- 1. The laptop asks the camera, which is in another network and knows only its own
all routes of the camera:
    192.168.10.0/24 dev gw7eth proto kernel scope link src 192.168.10.50 
the laptop is told:  hello 1, says the camera to 192.168.10.10
ping to the camera:  2 packets transmitted, 2 received, 0% packet loss, time 200ms
a file of 3000000 bytes from the camera arrived intact
and the encrypted packets, whose way must not lead into the tunnel, go like this:
    [    3.75s] gateway: path is direct 198.51.100.2:41000 (5 direct probes in a row answered), round trip 0.4 ms
--- 2. The laptop and a guest gave themselves permission for everything. The gateway did not
    laptop to 192.168.10.51 port 8000: TimeoutError: timed out
    laptop to 192.168.10.50 port 22: TimeoutError: timed out
    laptop to 172.30.0.2 port 8000: TimeoutError: timed out
    guest to 192.168.10.50 port 8000: TimeoutError: timed out
packets seen by the camera for port 22: 0, for port 8000: 7
packets seen by the printer: 0, by the machine in the second network: 0 (besides one ping from the gateway to each)
the gateway counted:
    [   10.05s] out: 2455 passed, 0 refused by the rules; in: 1295 passed, 6 refused by the rules; dropped: 2 IPv6, not supported, 2 arrived but not meant for us
--- 3. The camera tries to start a conversation, and to use the gateway as a router
    camera to 10.77.0.2 port 8000: TimeoutError: timed out
    camera to 172.30.0.2 port 8000: TimeoutError: timed out
and it pretends to be the laptop, towards a program on the gateway that hears:
    I am the camera, from 192.168.10.50
    I am this computer, from 10.77.0.10
nor can it reach a neighbour like that, past whatever may keep the two apart:
    camera to 192.168.10.51 port 8000: TimeoutError: timed out
dropped by the rules of the gateway:
    iifname != { "lo", "meshnet0" } ip saddr 10.77.0.0/24 counter packets 1 bytes 43 drop
    iifname "meshnet0" counter packets 0 bytes 0 drop
    oifname "meshnet0" counter packets 2 bytes 120 drop
    iifname "gw7eth" counter packets 4 bytes 240 drop
connections begun by the camera that reached the laptop's card: 0
--- 4. Two devices, both from their own port 40000, 200 questions each at the same time
    question of the laptop 200, says the camera to 192.168.10.10
    question of the tablet 200, says the camera to 192.168.10.10
how the gateway told them apart (port towards the camera, last column):
    10.77.0.2 port 40000 -> port 23745
    10.77.0.3 port 40000 -> port 40000
--- 5. Access is taken away in the middle of a download
bytes before the edit: 327680, just after it: 524288, 1.5 s later: 524288
the kernel of the gateway still knows the connection, but nothing gets as far as that:
    tcp      6 299 ESTABLISHED src=10.77.0.2 dst=192.168.10.50 sport=58704 dport=8001 src=192.168.10.50 dst=192.16
ping, all the while: 24 packets transmitted, 24 received, 0% packet loss, time 4612ms
--- 6. Everybody is asked to stop
while running, the gateway has:
    > table ip meshnet {
    > 	chain prerouting {
    > 		type filter hook prerouting priority raw; policy accept;
    > 		iifname != { "lo", "meshnet0" } ip saddr 10.77.0.0/24 counter drop
    > 	}
    > 
    > 	chain forward {
    > 		type filter hook forward priority filter - 5; policy accept;
    > 		iifname "meshnet0" oifname "gw7eth" ip saddr 10.77.0.0/24 ip daddr 192.168.10.0/24 counter accept
    > 		iifname "meshnet0" ct status dnat ct original ip daddr 10.77.0.10 counter accept
    > 		oifname "meshnet0" ct state established,related counter accept
    > 		iifname "meshnet0" counter drop
    > 		oifname "meshnet0" counter drop
    > 		iifname "gw7eth" meta iifkind "bridge" oifname "gw7eth" counter accept
    > 		iifname "gw7eth" counter drop
    > 	}
    > 
    > 	chain postrouting {
    > 		type nat hook postrouting priority srcnat; policy accept;
    > 		oifname "gw7eth" ip saddr 10.77.0.0/24 ip daddr 192.168.10.0/24 counter masquerade
    > 	}
    > }
    < /proc/sys/net/ipv4/conf/gw7eth/forwarding:0
    > /proc/sys/net/ipv4/conf/gw7eth/forwarding:1
    < /proc/sys/net/ipv4/conf/all/tag:0
    > /proc/sys/net/ipv4/conf/all/tag:1296975617
    < /proc/sys/net/ipv4/conf/gw7eth/tag:0
    > /proc/sys/net/ipv4/conf/gw7eth/tag:1296975616
afterwards: rules, forwarding and routes of gateway and laptop are exactly as before
```

What to look for:

- **1: "says the camera to 192.168.10.10".** The camera repeats who asked. It believes it was the gateway.
- **2: refused by whom?** Laptop and guest have configs that allow them everything. Their packets do arrive at the gateway. A recording at the camera, the printer and the second network shows that none of them got any further.
- **3: what is dropped.** `oifname "meshnet0" ... packets 2` are the camera's attempts to reach the laptop. `iifname "gw7eth" ... packets 4` are its attempts to use the gateway as a router, two into the second network and two to the printer. The first line is the lie "I am the laptop": the program on the gateway never heard it. It did hear the camera under its true name, so the way there works.
- **4: the same port twice.** For the camera both devices are the same neighbour. The kernel gives one of them another port number, and remembers. Each program checks that all 200 answers are its own.
- **5: ESTABLISHED.** The kernel still believes in the connection. It has nothing to do any more.
- **6** is everything that MeshNet changes on the gateway: `>` is new, `<` is how it was. The two `tag` numbers are the notes.

The other three situations, shortened:

```text
=== The laptop is at home, where the addresses are the same
--- 1. At home, the laptop is in a 192.168.10.0/24 too
    [    0.00s] 192.168.10.0/24: not reachable through gateway, because this computer is itself in 192.168.10.0/24. Its own network goes first
    who is there 1, says the home to 192.168.10.2
--- 2. It leaves that network
    192.168.10.0/24 dev meshnet0 proto static metric 5000 
    who is there 1, says the camera to 192.168.10.10
somebody deletes the route:
    [   10.01s] 192.168.10.0/24: another program had deleted the route. It is back
    who is there 1, says the camera to 192.168.10.10
--- 3. It comes back
    who is there now 1, says the home to 192.168.10.2

=== The gateway is killed
--- 2. Started again, and then asked to stop
    [    0.06s] the last run was killed. What it had changed is put back
    hello again 1, says the camera to 192.168.10.10
rules, forwarding and routes are exactly as before the first start
--- 4. Its terminal is closed (SIGHUP)
it stopped, and everything is as before
    started with nohup 1, says the camera to 192.168.10.10

=== Other programs change rules on the gateway
--- 1. A firewall like the one of Docker starts: it drops what it does not know
    laptop to 192.168.10.50 port 8000: TimeoutError: timed out
the gateway says:
    [    5.06s] Docker (table ip filter, chain FORWARD) drops everything we forward. To let it through, run as root:
        iptables -I DOCKER-USER -i meshnet0 -j ACCEPT
        iptables -I DOCKER-USER -o meshnet0 -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
exactly these commands are run:
    and now 1, says the camera to 192.168.10.10
Docker also gives port 8080 to a container. (Here that is the machine in the second network.)
    to the virtual address 1, says the other to 10.77.0.2
but not at the address in the published network, and the container begins nothing in the mesh:
    laptop to 192.168.10.10 port 8080: TimeoutError: timed out
    other to 10.77.0.2 port 8000: TimeoutError: timed out
```

The demo copies the commands out of the log and runs them, so the advice itself is tested.

Bad moments are rare, so there is a second demo that looks for them, in about a minute:

```sh
tests/network-lab/run.sh gateway restarts
```

```text
=== Killed at any moment
80 kills; 45 of them left changes behind; after the next start and stop everything was as before
RESULT: PASS

=== Killed at any moment, on a computer that forwards anyway
80 kills; 44 of them left changes behind; after the next start and stop everything was as before
RESULT: PASS

=== Restarted in a hurry
60 restarts, each new agent complete; 60 of them had to wait for the old one
RESULT: PASS

=== Ctrl-C held down
40 stops with Ctrl-C held down, everything as before
RESULT: PASS
done in 45 s
```

Each time, rules, forwarding, notes and routes are compared with those from before. When we let the agent give its card away too early, on purpose, the fourth restart already failed.

### The tests

```sh
cargo test -p meshnet-gateway
cargo test -p meshnet-engine --test gateway --test gateway_random
cargo test -p meshnet-agent
```

On Linux expect 25 passes (6 and 19), then 15 (13 and 2), then 35. On Windows it is 36 for the last: two are only about Windows, one only about Linux.

## 5. Your own gateway

**Untested outside the lab.** Read [the agent's page](05-agent.md#5-two-machines-by-hand) first: keys, relay and the rest of the config are as described there.

**On the gateway**, a Linux computer that is plugged into the network of the machine, one more line under `[device]`:

```toml
[device]
name = "gateway"
id = 10
address = "10.77.0.10"
publishes = ["192.168.10.0/24"]
# ... and the rest as before
```

**On every device that visits**, the same line under that device's `[[peers]]`:

```toml
[[peers]]
name = "gateway"
id = 10
address = "10.77.0.10"
publishes = ["192.168.10.0/24"]
# ... and its two keys
```

**The rule**, on both. For one machine write its address, for several a block such as `192.168.10.48/29`:

```toml
[[rules]]
source = "laptop"
destination = "192.168.10.50"
service = "tcp/443"
```

Publish as little as you need: `publishes = ["192.168.10.50/32"]` is allowed, and clashes with fewer networks elsewhere.

While the agent runs, `meshnet status` shows for each network whether [the way is open](09-status-and-diagnose.md), on the gateway and on the visitor. The table below is about the log.

`meshnet-agent check` finds mistakes. Run on a computer that is not in that network, it says:

```text
warning: 192.168.10.0/24 would not be published: this computer is not in that network right now
```

| If you see | Then |
|---|---|
| `published, on the card eth0` on the gateway, and `the way there is through gateway` on the laptop | Both sides are ready. If it still does not work, it is the rule or the machine |
| `NOT published` | The gateway is not plugged into this network, or you publish more than it |
| `not reachable through ..., because this computer is itself in ...` | Both networks have the same addresses |
| `not reachable through ..., because a route of this computer throws away what goes to ...` | Somebody, or another VPN, has blocked these addresses. `ip route show table all` lists the route. `meshnet status` and `diagnose` name the wrong reason here: "this computer is itself in ..." |
| `cannot forward into the published networks: nft failed: ... syntax error` | Your `nft` is older than 0.9.1 (`nft --version`). Nothing is published then |
| `ufw ... drops everything we forward` | Run the command below that line. ufw remembers it |
| `Docker ... drops everything we forward` | The same, but after each restart of the computer |
| `the program nft is missing` | `sudo apt install nftables` |
| `cannot tell whether other firewalls block us` | The rest of the line says why. If your `nft` was built without JSON, everything else works, but you do not hear about ufw or Docker |
| No answer, and "refused by the rules" grows in the gateway's log | The gateway's own copy of the rules does not allow it |

## 6. What works, what doesn't, what is unproven

**Works:**

| Claim | How it was tested |
|---|---|
| A permitted service on a machine without MeshNet can be used; the machine needs no setting | Linux lab: conversation, 3 MB file with checksum, ping |
| Another port, another machine, another network, another device: refused by the gateway | Linux lab, with recordings at each machine; in memory with 20,000 random packets |
| Machines on the LAN cannot start a conversation, use the gateway as a router, or pass for a device | Linux lab, recordings and counters; the first also in memory with a modified gateway |
| Whatever moves, shrinks or is lost, nothing arrives that both configs do not allow at that moment | In memory, both systems: random configs, networks that move between two gateways, lost packets |
| An answer from the LAN counts only if its own gateway sends it | In memory, both systems, with a modified device |
| Taking a rule away stops an open connection at once, others go on | Linux lab, and in memory on both systems |
| Two devices with the same port number get their own answers | Linux lab, 200 questions each |
| Own network first, also when it appears or disappears later | Linux lab; in memory on both systems |
| After stop, a closed terminal, or a kill and a new start, rules, forwarding and routes are as before | Linux lab, compared line by line: 160 kills at random moments of the start, 60 restarts in a hurry, 40 times Ctrl-C held down. Once by hand 240 restarts |
| A start that fails, because `nft` is missing or the kernel cannot translate addresses, leaves nothing behind | In memory on both systems; once by hand in the lab |
| Rules or routes deleted by somebody else come back within 5 seconds | Linux lab; routes also in memory, in random order with reloads and changing networks |
| The same with an `nft` that cannot list rules. If it cannot set them either, nothing is forwarded any more | In memory; the first once by hand in the lab |
| A container of the gateway can be reached at the virtual address, and only there | Linux lab, with a chain like Docker's |
| ufw and Docker are recognised, and the printed command helps | Once by hand with the real ufw 0.36.2 and the real Docker 29.1.3 in the lab, not repeated by the demo. The demo builds a chain like Docker's |

**Good to know, for your safety:**

- **A rule for the whole network includes the gateway itself.** Its address `192.168.10.10` is one of them, so its own services open too. We tried it. Name single machines.
- **The gateway sees the traffic.** Encryption ends there. Between gateway and camera it is an ordinary network, like before.
- **The machine cannot tell visitors apart.** Its own log shows the gateway for everybody.
- **Only a gateway drops lies about virtual addresses.** On an [ordinary device](05-agent.md#6-what-works-what-doesnt-what-is-unproven) a neighbour in the same local network can still tell them.
- **Machines at the site can reach programs on the gateway at its virtual address**, under their own true address. That is how Linux works. The gateway's own firewall must stop it if you do not want that.
- **IPv4 only.** IPv6 forwarding is not touched.

**Does not work yet:**

- **Containers of a gateway are cut off from the mesh**, except at its virtual address. [More above](#a-gateway-that-also-runs-docker).
- **Two kinds of route are misread**, because our library does not tell them apart from others. A network behind a router that your system knows by its IPv6 address (`via inet6`) counts as one you are plugged into. So a gateway would publish it, although it is somebody else's network. And a `throw` route, which only means "look in the next table", counts as a network of your own, so the way through a gateway stays closed.
- **UDP answers larger than 1252 bytes do not arrive.** They are cut into pieces, and only the first piece says which port it belongs to, so the engine refuses the others. We tried 1252 (arrives) and 1253 (does not). Video over UDP usually is larger; choose TCP on such a camera. TCP is not affected.
- **"No such machine" arrives as silence.** Network error messages are not let through, so your program waits until it gives up. If only the *port* is closed, you hear "connection refused" at once.
- **A firewall that refuses by a rule instead of by default is not recognised**, nor are rules made with the old `iptables-legacy`. Forwarding then fails without a hint. We expect this with firewalld, but have not tried it.
- **`nft` must be 0.9.1 or newer**, from 2019. We tried our rules with 0.9.3, 0.9.8 and 1.0.9. The versions 0.9.0 and 0.8.2 refuse them as a whole, so nothing is forwarded, and the log says why.
- **Only Linux can be a gateway.** On Windows the program refuses to start with `publishes` under `[device]`.
- **One gateway per network**, and no way to reach two sites with the same addresses.
- **Changes are noticed at the next look, up to 5 seconds later.** Only a network with *exactly* the same block wins at once.
- **One gap in cleaning up.** If another program overwrites our note on a card, and the agent is killed within the next five seconds, nobody knows any more how that card was. It then goes on forwarding until the next reboot.
- **It works only with config files**, so `publishes` must be written on every device by hand. The [control server](06-control-server.md#a-camera-that-cannot-run-meshnet) can hold and hand out the same since the end of 2026, but an agent that [joins through it](10-managed-connections.md) leaves these networks out.

**Unproven:** a real site with real machines; the route on Windows; Wi-Fi as the gateway's card; many visitors at once; kernels other than 5.15 and 7.0, which the lab has had. One measurement in the lab, with a release build, gave about 800 Mbit/s to the camera and 700 back. That is one fast computer talking to itself, not a promise.

## 7. Where is the code?

In reading order:

1. [`ruleset.rs`](../../crates/gateway/src/ruleset.rs): the kernel's rules, as you saw them above. Start with the test at the end.
2. [`gateway.rs`](../../crates/gateway/src/gateway.rs): **the order of things.** `publish` and `withdraw`: note, rules, forwarding, and back.
3. [`foreign.rs`](../../crates/gateway/src/foreign.rs): recognising Docker, ufw and others.
4. [`lans.rs`](../../apps/agent/src/lans.rs): what the agent does with it every five seconds; the visiting side is here too.
5. [`engine.rs`](../../crates/engine/src/engine.rs): `judge_outgoing`, `judge_incoming`, and `apply` for networks that move.
6. [`publish.rs`](../../crates/engine/src/publish.rs): what can be wrong with `publishes`.
7. [`tests/gateway.rs`](../../crates/engine/tests/gateway.rs) and [`tests/gateway_random.rs`](../../crates/engine/tests/gateway_random.rs): the attacks, in memory. [`lab/demo.sh`](../../crates/gateway/lab/demo.sh): the demo.

## 8. Words to know

| Word | Meaning |
|---|---|
| **Gateway** | The computer that passes packets between the tunnel and a real network |
| **Publish** | Tell the others "this network is behind me". It shows the way and permits nothing |
| **LAN** | The network in one building, such as `192.168.10.0/24` |
| **Forwarding** | Passing on packets that are not meant for this computer |
| **Router** | A device whose job is forwarding |
| **Masquerade, NAT** | Writing the own address on somebody else's packet, and remembering whose it was |
| **Kernel** | The core of the operating system. It moves the packets |
| **nft, nftables** | The Linux program for packet rules, and the part of the kernel that follows them |
| **Table, chain** | A named group of such rules; and a list of them for one moment in a packet's journey |
| **conntrack** | The kernel's memory of open connections |
| **Clash** | Two networks that use the same addresses |
| **ufw, Docker** | A popular firewall program; and a program that runs others in closed boxes and sets firewall rules for them |
