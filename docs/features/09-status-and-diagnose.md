# 09: Asking the running agent

> **Works in the Linux lab, for an ordinary user without any rights.** On Windows a normal user has asked a real agent, which an administrator had started, with `status` and `peers`. `diagnose` was tried there only with test pipes.

## 1. What problem does this solve?

The [agent](05-agent.md) works in the background. When something does not work, you want to ask it: are you running? Can you reach the server? Whose fault is it? Until now you could only read its log, in the terminal where it was started, and guess.

The new program `meshnet` asks from any other terminal:

- `meshnet status`: is it running, and what does it do?
- `meshnet peers`: how is each device reached, how fast, and is it still there?
- `meshnet diagnose`: what is wrong, **and what to do about it**.

One problem you would hardly find yourself, so the agent now looks for it all the time: **two networks with the same addresses**. If the Wi-Fi of a hotel happens to use the addresses of your virtual network, one of the two cannot be reached, and without a warning nothing would say why.

## 2. How does it work?

```text
      THE AGENT (root)                                    ANY USER

   +--------------------+
   |  one loop          |   once a second     +----------+
   |  carries traffic   | ------------------> | document |
   +--------------------+   puts it down      +----------+
                            and goes on            |
                                                   v
                                             server task ----> meshnet status
                                             hands out   ----> meshnet peers
                                             copies      ----> a script of yours
```

### One question, step by step

You type `meshnet status`.

1. **Knock.** The program opens the file `/run/meshnet/agent.sock`. It is not a real file but a **socket**: a door to another program on the same computer. On Windows it is a **named pipe**, which works in much the same way. Nothing of this goes over a network.
2. **Listen.** You say nothing. The agent does not even look whether you do. It hands you one document and closes the door.
3. **Read.** The document is plain text in the format JSON. `meshnet` turns it into words. `meshnet status --json` shows it as it came.

If nobody opens the door, the agent is not running, and that is an answer too. An agent that runs as a [service](13-service-and-commands.md) has a second door, which always opens. Through it, `meshnet` learns what the service waits for while nothing passes.

### Why the agent never listens to you

The agent runs as root and holds your secret keys. Everything it reads from others is a chance to attack it. So it reads nothing here. A program that talks to it is not refused, and not even heard.

Commands such as `meshnet join` need a check of who is asking. They have a [door of their own](13-service-and-commands.md), and this one stays as it is.

### Why a crowd cannot disturb it

One loop carries all your traffic, and it must never wait for anybody. Imagine a shop with one person. If every customer may ask questions, nobody gets served. So once a second this person writes down how things are and puts the page on the counter. Somebody else hands out copies.

- A thousand questions cost the loop as much as none.
- A client that does not take its copy blocks one of 32 places, for two seconds. Then it is thrown out.
- If the door cannot be built at all, the agent says so in its log and works without it.

The price: the answer is up to one second old.

### Is the other side still there?

This is harder than it looks. The path can be "relay" and in perfect order, although the server behind it has been switched off. The relay does not tell us.

So we use what the path finder does anyway: it asks every peer for a sign of life, at least every five seconds. `LAST ANSWER` is the age of the last one. After 20 seconds of silence several were lost in a row, and `meshnet` says `no answer`.

### Two networks with the same addresses

Your computer decides by its routing table where a packet goes. If two entries fit, **the smaller block of addresses wins**. For a virtual network `10.77.0.0/24` that gives three cases:

| Another network here is | Example | What happens | We call it |
|---|---|---|---|
| the same | hotel Wi-Fi `10.77.0.0/24` | One of the two cannot be reached. The system decides which | problem |
| a part of ours | `10.77.0.64/26` | It wins. Devices with those addresses cannot be reached | problem |
| larger than ours | company network `10.0.0.0/8` | We win. A few computers of the company are hidden | only a note |

The agent looks before it says `ready`, and then every five seconds, because laptops travel. It says each clash once, and once when it is over. It does not stop: only you know which network you need more.

An entry for "everything else" (the default route) is not a clash. Every computer has one, and other VPNs do too.

The networks behind a [gateway](07-subnet-gateway.md) can clash with yours as well. There the agent does more than warn: your own network goes first, and the way through the gateway is closed until you leave. `meshnet status` shows for each of these networks whether the way is open, and if not, why.

### Why there is no relay

"Not connected" can mean that a cable is unplugged, or that somebody is attacking you. The advice is quite different, so the agent keeps the reason of its last attempt, and `diagnose` tells you where to look. One detail is left out on purpose. If the relay shows a wrong certificate, you do not see that certificate's fingerprint. In an attack it is the attacker's, and people would copy it into their config, just to make it work.

### What every user of the computer can see

The document is for everybody who can log in to this computer. It contains:

- the names and virtual addresses of all devices in your config;
- **the public internet addresses** of this device and of the peers that are reached directly, and those of the relay and the STUN server;
- how much was sent and received, per device, but not what;
- the networks behind gateways, and which gateway leads there;
- names and addresses of other networks of this computer, but only if they clash.

It contains **no keys**, neither secret nor public ones. If your config has a mistake, the document says only that there is one. What it is stands in the log, because the message may quote the file.

## 3. What did we choose, and what did we reject?

A socket or pipe that hands out one document: compared with a local web server and others in [decision 0009](../../records/decisions/0009-local-status.md). Smaller choices:

- **Facts in the document, advice in `meshnet`.** Advice gets better over time, and you can update `meshnet` without interrupting the agent.
- **"Refused by the rules" is a note, not a problem.** It mostly means that the rules did their work. A problem is something that you should repair.
- **One look for two questions.** The agent reads the list of this computer's networks once, for the gateways and for the clashes. So you get one message for each clash, not one from each part.
- **Words of others are cleaned before they are printed.** A terminal obeys invisible characters in a text: a name could clear your screen, or write a line that looks like ours. Names with such characters are refused when the config is read. In everything else that comes from outside, such as the words of a failed connection, `meshnet` and the agent's log show them as `\u{1b}`.
- **A suggested command can be copied as it is.** It repeats the `--socket` that you gave, or it would ask another agent. It names `meshnet-agent` by its whole path if that lies beside `meshnet`, as after `cargo build`, because `sudo` does not look in your folders. What a shell would misread is quoted.
- **On Windows the pipe has a protected name.** Any program may create ordinary pipe names. It could take ours before the agent starts, and tell you lies.

### A trap on Windows

For a pipe, "written" only means "job accepted". It is not enough to close the door on a client that does not read: Windows keeps a copy in the agent's memory and goes on delivering for as long as the client likes. So the agent has to cut the connection explicitly. We noticed how easily this hides when we removed that line on purpose. The test still passed, because it only asked whether something was missing at the end. Of 9,600,000 bytes, one was. The test now asks for more.

## 4. Try it yourself

### The demo

On Linux with Docker, in the repository folder. After the first build it takes about half a minute.

```sh
tests/network-lab/run.sh cli
```

It builds four small internets side by side, each with a laptop, a server and a relay between them, and removes them afterwards. All questions are asked by the user `nobody`, who has no rights at all.

Real output of the first part:

```text
=== Relay, direct, a cut, a refusal, and a server that disappears
--- 1. Direct UDP is blocked
nobody@laptop$ meshnet status
    laptop is 10.77.0.2 in 10.77.0.0/24, on card meshnet0
    running for 1 s, release 0.1.0
    
    relay    connected to 10.1.0.1:8080 for 0 s
    udp      0.0.0.0:41000, seen from outside as 10.1.0.2:41000
    peers    1: 0 direct, 1 over the relay, 0 not reachable
    out      0 packets passed, 0 refused by the rules
    in       0 packets passed, 0 refused by the rules
nobody@laptop$ meshnet peers
    NAME    ADDRESS    PATH   ROUND TRIP  LAST ANSWER  SESSION  SENT  RECEIVED
    server  10.77.0.3  relay  1.2 ms      0 s ago      1 s old  0 B   0 B
--- 2. Direct UDP works
50 pings from outside the program: 0 of 50 lost, median 0.64 ms, longest 1.48 ms
nobody@laptop$ meshnet peers
    NAME    ADDRESS    PATH                   ROUND TRIP  LAST ANSWER  SESSION  SENT    RECEIVED
    server  10.77.0.3  direct 10.2.0.2:41000  0.3 ms      0 s ago      6 s old  4.2 kB  4.2 kB
packets and bytes sent, according to the agent and to the kernel: 50 4200
--- 3. The direct path is cut
after 2.1 s:
nobody@laptop$ meshnet peers
    NAME    ADDRESS    PATH   ROUND TRIP  LAST ANSWER  SESSION  SENT    RECEIVED
    server  10.77.0.3  relay  1.1 ms      2 s ago      8 s old  4.2 kB  4.2 kB
--- 4. The server gave itself permission to ping the laptop
nobody@laptop$ meshnet diagnose
    good     agent      running for 10 s
    good     addresses  no other network here uses 10.77.0.0/24
    good     relay      connected to 10.1.0.1:8080 for 10 s
    good     outside    the internet sees this device as 10.1.0.2:41000
    good     server     reached over the relay in 1.1 ms (direct path silent for 2001 ms)
    note     rules      3 packets from peers refused by this device
                        to do: nothing, if somebody tried what is not allowed. If it should be, add a rule to the config of this device
    good     packets    the agent lost none
    
    no problem found
--- 5. What an ordinary user cannot do
    drwxr-xr-x root /run/st9-story
    srw-rw-rw- root /run/st9-story/agent.sock
    rm: cannot remove '/run/st9-story/agent.sock': Permission denied
    touch: cannot touch '/run/st9-story/other': Permission denied
    "stop" said to the agent: it sent its document, and runs on
--- 6. The server disappears (kill -9)
after 19.2 s:
nobody@laptop$ meshnet peers
    NAME    ADDRESS    PATH       ROUND TRIP  LAST ANSWER  SESSION   SENT    RECEIVED
    server  10.77.0.3  no answer  -           20 s ago     31 s old  4.2 kB  4.5 kB
nobody@laptop$ meshnet diagnose
    good     agent      running for 31 s
    good     addresses  no other network here uses 10.77.0.0/24
    good     relay      connected to 10.1.0.1:8080 for 31 s
    good     outside    the internet sees this device as 10.1.0.2:41000
    PROBLEM  server     last answered 20 s ago
                        to do: look at that computer: is it on, does it have internet, does its agent run? There, too, meshnet diagnose helps
    note     rules      3 packets from peers refused by this device
                        to do: nothing, if somebody tried what is not allowed. If it should be, add a rule to the config of this device
    good     packets    the agent lost none
    
    1 problem found
RESULT: PASS
```

What to look for:

- **1 to 3: the path changes**, and `peers` shows it, with the time that the detour costs. When the direct path was cut, `server` had not answered for two seconds; that silence is what made the agent change over.
- **2: do the numbers agree?** We do not take the agent's word for it. The Linux kernel counted the same 50 packets and 4,200 bytes on their way into the virtual card.
- **4: a note.** The server's config says it may ping the laptop. The laptop's config does not. Three pings, three refusals.
- **5: everybody may read, nobody may change.** The socket has the mode `rw` for all, because Linux counts knocking as writing. What somebody really writes goes nowhere.
- **6: the server is gone.** The relay still works. Only the missing sign of life gives it away.

The second part is about bad behaviour:

```text
=== Two agents, many clients, and kill -9
--- 1. A second agent is told to answer at the same place
[    0.00s] `meshnet status` will not work: another program already answers at /run/st9-crowd/agent.sock
The first still answers there, and the second carries traffic without answering.
--- 2. One client that never reads, and 100 at once, again and again
clients: waves=189 asked=18900 complete=18900
ping without them: 0 of 1000 lost, median 0.71 ms, longest 6.63 ms
ping meanwhile:    0 of 1000 lost, median 0.66 ms, longest 1.49 ms
open files of the agent before: 14, after: 14
--- 3. The first agent is killed with kill -9 and started again
    MeshNet is not running (nobody answers at /run/st9-crowd/agent.sock). What to do: meshnet diagnose --socket /run/st9-crowd/agent.sock
    the abandoned socket was replaced, and the new agent answers
    stopped properly, it takes its socket with it
RESULT: PASS
```

One client never read, while in six seconds 18,900 others came, 100 at a time. All got the complete document. The ping beside them lost nothing and did not become slower. The demo has a small ping of its own, because the program `ping` measures with the time of day, and that [jumped in our first lab](../README.md#the-test-lab).

The third part is about networks with the same addresses, and about the relay:

```text
=== Address clashes, and a relay that stops or is somebody else
--- 1. A company network contains our addresses, already before the start
[    0.00s] address clash: 10.77.0.0/16 on card st9eth contains the addresses of the virtual network. MeshNet works, but computers of that other network with the same addresses are hidden. What to do: nothing, if you do not need those computers. Otherwise choose a virtual network outside of it and change it in the config of every device
[    0.00s] ready: laptop is 10.77.0.2 in 10.77.0.0/24, peers: 1, rules: 1; card meshnet0, udp 0.0.0.0:41000
--- 2. While running, the laptop joins a network inside our addresses
after 2.7 s: [    5.00s] address clash: 10.77.0.64/26 on card st9wifi lies inside the virtual network. Devices with those addresses cannot be reached through MeshNet. What to do: leave that network, or choose another virtual network and change it in the config of every device
the kernel says: 10.77.0.66 dev st9wifi src 10.77.0.65 uid 0 
    PROBLEM  addresses  10.77.0.64/26 on card st9wifi lies inside the virtual network. Devices with those addresses cannot be reached through MeshNet
                        to do: leave that network, or choose another virtual network and change it in the config of every device
it leaves again, and after 4.4 s: [   10.00s] address clash with 10.77.0.64/26 on card st9wifi is over
--- 3. The relay stops
    PROBLEM  relay      not connected to 10.1.0.1:8080 for 15 s: cannot connect: Connection refused (os error 111)
                        to do: check that this computer has internet, that the relay is running, and that the relay's firewall lets this TCP port in
--- 4. Somebody else answers in its place
    PROBLEM  relay      not connected to 10.1.0.1:8080 for 24 s: it shows a certificate that is not in `tls`. Either it was given a new one, or something on the way pretends to be it. Compare with the line that the server itself prints when it starts
                        to do: ask whoever runs the relay whether its certificate has changed. If it has not, somebody on the way pretends to be the relay, and it is right not to connect
RESULT: PASS
```

- **2:** `uid 0` is the user who asked the kernel. The kernel confirms what the agent says: packets for `10.77.0.66` would now go to the Wi-Fi, not to us.
- **3 and 4:** both times there is no relay, but the advice differs. In 4 the stranger's program has the right name and address, only not the right certificate. The demo also checks that its fingerprint is nowhere in the document.

In the fourth part the server is a [gateway](07-subnet-gateway.md):

```text
=== A gateway, and what can keep its network from being reached
--- 1. The server is a gateway to 192.168.9.0/24
laptop: network  192.168.9.0/24 reached through server
server: network  192.168.9.0/24 published by this device
the kernel of the laptop says: 192.168.9.50 dev meshnet0 src 10.77.0.2 uid 0 
--- 2. The laptop joins a network with the same addresses
after 2.0 s, laptop: network  192.168.9.0/24 not reached through server, because this computer is itself in 192.168.9.0/24
note     192.168.9.0/24  not reached through server, because this computer is itself in 192.168.9.0/24
                         to do: nothing, if this computer is at that site itself. Otherwise two places use the same addresses. Leave this one, or change the addresses of one of them
--- 3. Another firewall on the gateway drops what it does not know
after 5.0 s, server: network  192.168.9.0/24 NOT published by this device: another firewall (table ip st9other, chain forward) drops everything we forward. The agent's log has the commands that let it through
--- 4. The cable of the gateway is pulled
after 4.8 s, server: network  192.168.9.0/24 NOT published by this device: this computer is not in that network right now
RESULT: PASS
done after 34 s
```

The laptop and the gateway each know their own half. When something at the site is broken, it is the gateway that can tell you.

There is a slower extra. For five minutes nobody sends anything, and `diagnose` is asked again and again. It must never see a problem where there is none:

```sh
tests/network-lab/run.sh cli idle
```

```text
=== Nobody sends anything
asked 552 times in five minutes: never a problem
times without a session: 1, the longest for 15 s
RESULT: PASS
done after 302 s
```

Without traffic the encrypted session ends after three minutes, and the agent makes a new one within one more. That is normal, so `diagnose` complains only after 75 seconds without one.

### On your own computer

`meshnet` needs no rights and changes nothing, so this is safe on your own computer:

```sh
cargo run -q -p meshnet-cli -- diagnose
```

No agent is running there. This is the answer on Linux:

```text
PROBLEM  agent  not running: nobody answers at /run/meshnet/agent.sock
                to do: if MeshNet is installed here, start it: sudo systemctl start meshnet-agent. If it stops again, its log says why

1 problem found
```

With `--socket <place>` you mean an agent that somebody has started by hand, so the advice is `sudo meshnet-agent run <config> --socket <place>`, with the whole path of the program if it lies beside `meshnet`.

### For scripts

| Exit code | Meaning |
|---|---|
| 0 | Good. For `status` and `peers`: the agent has answered |
| 1 | `diagnose` found a problem, or the answer could not be used, or it could not be written, such as to a full disk |
| 2 | Wrong usage |
| 3 | Nobody answers: the agent is not running |
| 4 | A [service](13-service-and-commands.md) runs, but nothing passes, such as while it waits for the admin |

A reader that leaves early, as in `meshnet peers | head -1`, changes nothing about the code. Neither does an error message that nobody can read.

`--json` prints the agent's own document, and nothing if there is none; [the contract](../../contracts/local-ipc/README.md) explains every field. `--socket <place>` asks an agent that was started with the same option. You need that only for several agents that share one file system, as in our demos.

### The tests

On Linux, Windows or macOS:

```sh
cargo test -p meshnet-telemetry -p meshnet-cli -p meshnet-agent
```

Expect 154 passes on Linux, 157 on Windows and 149 on a Mac, all seen on 2026-12-31. Each system has tests of its own, such as those about socket files, or about the installation on Windows. This includes the tests of the [service](13-service-and-commands.md).

## 5. What works, what doesn't, what is unproven

**Works:**

| Claim | How it was tested |
|---|---|
| `peers` shows relay, direct, the change after a cut, and a peer that is gone | Linux lab, real agents; sent bytes compared with the kernel's counter |
| A user without rights can read it, and cannot remove, replace or change anything | Linux lab, as `nobody`; the demo fails if the folder is made writable for all |
| A silent client and 100 at once do not disturb a running ping | Linux lab: 18,900 questions in six seconds, no packet lost |
| A client that does not read is thrown out after two seconds | Tests with a document of 9.6 MB, on both systems |
| A second agent does not take the place of the first; both carry traffic | Linux lab, and tests on both systems |
| A socket left behind by `kill -9` is replaced; one in use, a link or any other file is not touched | Linux lab, and tests on Linux |
| It works at the usual place, `/run/meshnet`, for a user without rights | Linux lab, by hand, once; the demos use places of their own |
| A clash is reported within five seconds, once, and so is its end | Linux lab, confirmed by the kernel's routing table; also in memory on both systems |
| `diagnose` says why there is no relay, and never shows a stranger's fingerprint | Linux lab: a relay that stopped, and one with another certificate |
| `status` says whether the way to a network behind a gateway is open, on both sides, and if not, why | Linux lab: own network first, another firewall, a pulled cable; more cases in memory on both systems |
| No name, message or senseless answer can control the terminal or add a line | Tests on both systems, for `meshnet` with the real program |
| Senseless numbers and endless names in an answer do not make `meshnet` crash | A test on Linux, with the real program |
| The exit code is right even if nobody can read the answer or the error; an answer that cannot be written is reported | Tests on Linux, with the real program |
| A suggested command asks the same agent, also if its place has a space or a quote in it | A test on Linux that gives it to a real shell |
| No key is in the document | In memory on both systems, all keys of two devices searched |
| No false alarm on an idle connection | Linux lab, five minutes |

**Does not work yet:**

- **Commands are only for the service.** An agent that was started with `run` or `connect` cannot be told anything.
- **Counters begin at the start of the agent.** "3 packets refused" may have been an hour ago. Ask twice to see whether a number grows.
- **It does not say who was refused**, or which rule was missing. The numbers are for all peers together.
- **Only IPv4 networks are compared**, and only what is in this computer's routing tables. A clash on the server's side is seen only by the server.
- **On Windows, a crowd that never stops asking can delay you.** Pipes have no waiting line. Traffic is not affected.
- **With very many devices, one hostile user of this computer can keep others from asking.** With 700 devices the document is too large for the system's buffers, so clients that never read hold all 32 places. Then `meshnet` gives up after five seconds. Traffic is not affected.
- **A deleted socket is not noticed.** Only root can delete it at the usual place. If that happens, `meshnet` says that the agent is not running although it is. Restart the agent.
- **`--socket` belongs in a folder that nobody else can change.** Otherwise its owner could swap the new socket for a link, and the agent would open the file behind it to all users. The usual place is safe.

**Unproven:**

- **The clash check beside a real card on Windows**, and `meshnet diagnose` there. What did work, on 2026-12-31: `status` and `peers` at the real, protected pipe name, [asked by a normal user](../../records/acceptance/managed-trio.md) while the agent ran as administrator. A normal user cannot create that name: "Access is denied".
- **Antivirus programs** may not like the pipe.
- **Suggested commands on Windows.** The quotes follow the rules of its two shells, but nobody has typed such a command there.
- **macOS.** The agent runs there since the end of 2026, but nobody has asked it with `meshnet`.
- **An agent that joined with `meshnet-agent connect`.** It answers too, as tried once on Linux and Windows, except with `--probe`, while it waits for approval, and after its lease has ended. Then `meshnet` says that it is not running. No automatic test covers this. The service is tested, and answers always.
- **Several hundred devices.** The document then becomes larger than the system's buffers. Tested only with one made-up large document.
- **Computers with very many routes.** Reading them took less than a millisecond here.

To see that the tests notice something, we removed twelve checks from a copy of the code, one at a time. Among them: cleaning names, messages and the relay's reasons, refusing such names in a config, "only an answer to our own question is a sign of life", cutting off silent clients, and leaving other programs' sockets and files alone. Each time a test failed.

## 6. Where is the code?

In reading order:

1. [`document.rs`](../../crates/telemetry/src/document.rs): what the agent says. Every field, and why.
2. [`local.rs`](../../crates/telemetry/src/local.rs): **the heart.** Handing out copies without waiting for anybody, and asking for one.
3. [`unix.rs`](../../crates/telemetry/src/local/unix.rs) and [`windows.rs`](../../crates/telemetry/src/local/windows.rs): the two doors. Compare them.
4. [`text.rs`](../../crates/telemetry/src/text.rs): names that are safe to print.
5. [`status.rs`](../../apps/agent/src/status.rs): the agent fills in the document. What it knows about networks comes from [`lans.rs`](../../apps/agent/src/lans.rs) and [`clashes.rs`](../../apps/agent/src/clashes.rs).
6. [`diagnose.rs`](../../apps/cli/src/diagnose.rs): what the facts mean. Its tests at the end read like a list of troubles.
7. [`lab/demo.sh`](../../apps/cli/lab/demo.sh): the demo.

## 7. Words to know

| Word | Meaning |
|---|---|
| **Socket (Unix socket)** | A door between two programs on one computer. It looks like a file, so file permissions decide who may use it |
| **Named pipe** | The same idea on Windows, with names instead of files |
| **JSON** | A simple text format that people and programs can read |
| **Document** | Here: everything the agent says about itself, at one moment |
| **Exit code** | A number a program leaves behind when it ends, so that scripts know how it went |
| **Routing table** | The system's list "packets for these addresses go that way" |
| **Address clash** | Two networks that use the same addresses |
| **`10.77.0.0/24`** | A block of addresses. The larger the number after the slash, the smaller the block |
| **Control character** | An invisible character that a terminal obeys instead of showing |
| **root, administrator** | The user who may do everything |
| **`nobody`** | A user on Linux who may do almost nothing |
