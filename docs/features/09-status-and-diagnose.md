# 09: Asking the running agent

> **Works in the Linux lab, for an ordinary user without any rights.** On Windows it was tried with real named pipes under a test name. A real agent on Windows, started as administrator and asked by a normal user, is **untested**.

## 1. What problem does this solve?

The [agent](05-agent.md) works in the background. When something does not work, you want to ask it: are you running? Can you reach the server? Whose fault is it? Until now you could only read its log, in the terminal where it was started, and guess.

The new program `meshnet` asks from any other terminal:

- `meshnet status`: is it running, and what does it do?
- `meshnet peers`: how is each device reached, how fast, and is it still there?
- `meshnet diagnose`: what is wrong, **and what to do about it**.

One problem you would hardly find yourself, so the agent now looks for it all the time: **two networks with the same addresses**. If the Wi-Fi of a hotel happens to use the addresses of your virtual network, one of the two cannot be reached, and nothing says why.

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

If nobody opens the door, the agent is not running, and that is an answer too.

### Why the agent never listens to you

The agent runs as root and holds your secret keys. Everything it reads from others is a chance to attack it. So it reads nothing here. A program that talks to it is not refused, and not even heard.

That is also why there is no `meshnet stop` yet. Commands need a check of who is asking. This comes when commands come.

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

The agent looks before it makes its virtual card, and then every 30 seconds, because laptops travel. It says each clash once, and once when it is over. It does not stop: only you know which network you need more.

An entry for "everything else" (the default route) is not a clash. Every computer has one, and other VPNs do too.

### What every user of the computer can see

The document is for everybody who can log in to this computer. It contains:

- the names and virtual addresses of all devices in your config;
- **the public internet addresses** of this device and of the peers that are reached directly, and those of the relay and the STUN server;
- how much was sent and received, per device, but not what;
- names and addresses of other networks of this computer, but only if they clash.

It contains **no keys**, neither secret nor public ones. If your config has a mistake, the document says only that there is one. What it is stands in the log, because the message may quote the file.

## 3. What did we choose, and what did we reject?

A socket or pipe that hands out one document: compared with a local web server and others in [decision 0009](../../records/decisions/0009-local-status.md). Smaller choices:

- **Facts in the document, advice in `meshnet`.** Advice gets better over time, and you can update `meshnet` without interrupting the agent.
- **"Refused by the rules" is a note, not a problem.** It mostly means that the rules did their work. A problem is something that you should repair.
- **`diagnose` knocks at the relay itself**, if the agent has no connection to it. So it can tell "nothing answers there" from "something answers, but does not let us in".
- **Names are cleaned before they are printed.** Names come from configs that others wrote. A terminal obeys invisible characters in a text: a name could clear your screen, or write a line that looks like ours. `meshnet` and the agent's log show such characters as `\u{1b}` instead.
- **On Windows the pipe has a protected name.** Any program may create ordinary pipe names. It could take ours before the agent starts, and tell you lies.

### A trap on Windows

For a pipe, "written" only means "job accepted". It is not enough to close the door on a client that does not read: Windows keeps a copy in the agent's memory and goes on delivering for as long as the client likes. So the agent has to cut the connection explicitly. We noticed how easily this hides when we removed that line on purpose. The test still passed, because it only asked whether something was missing at the end. Of 9,600,000 bytes, one was. The test now asks for more.

## 4. Try it yourself

### The demo

From PowerShell, in the repository folder. After the first build it takes a minute.

```powershell
wsl -d MeshNetLab -u root -- bash apps/cli/lab/demo.sh
```

It builds three small internets side by side, each with a laptop, a server and a relay between them, and removes them afterwards. All questions are asked by the user `nobody`, who has no rights at all.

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
    server  10.77.0.3  relay  0.8 ms      0 s ago      0 s old  0 B   0 B
--- 2. Direct UDP works
ping says: rtt min/avg/max/mdev = 0.613/0.810/1.317/0.157 ms
nobody@laptop$ meshnet peers
    NAME    ADDRESS    PATH                   ROUND TRIP  LAST ANSWER  SESSION  SENT     RECEIVED
    server  10.77.0.3  direct 10.2.0.2:41000  0.5 ms      0 s ago      6 s old  51.4 kB  51.4 kB
packets and bytes sent, according to the agent and to the kernel: 50 51400
--- 3. The direct path is cut
after 2.1 s:
nobody@laptop$ meshnet peers
    NAME    ADDRESS    PATH   ROUND TRIP  LAST ANSWER  SESSION  SENT     RECEIVED
    server  10.77.0.3  relay  0.8 ms      2 s ago      8 s old  51.4 kB  51.4 kB
--- 4. The server gave itself permission to ping the laptop
nobody@laptop$ meshnet diagnose
    good     agent      running for 10 s
    good     addresses  no other network here uses 10.77.0.0/24
    good     relay      connected to 10.1.0.1:8080 for 9 s
    good     outside    the internet sees this device as 10.1.0.2:41000
    good     server     reached over the relay in 0.8 ms (direct path silent for 2001 ms)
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
after 20.0 s:
nobody@laptop$ meshnet peers
    NAME    ADDRESS    PATH       ROUND TRIP  LAST ANSWER  SESSION   SENT     RECEIVED
    server  10.77.0.3  no answer  -           20 s ago     30 s old  51.4 kB  51.7 kB
nobody@laptop$ meshnet diagnose
    good     agent      running for 30 s
    good     addresses  no other network here uses 10.77.0.0/24
    good     relay      connected to 10.1.0.1:8080 for 30 s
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
- **2: do the numbers agree?** We do not take the agent's word for it. The Linux kernel counted the same 50 packets and 51,400 bytes on their way into the virtual card.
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
clients: waves=137 asked=13700 complete=13700
ping without them: 0% packet loss, rtt min/avg/max/mdev = 0.410/0.767/1.673/0.173 ms
ping meanwhile:    0% packet loss, rtt min/avg/max/mdev = 0.436/0.798/1.650/0.207 ms
open files of the agent before: 14, after: 14
--- 3. The first agent is killed with kill -9 and started again
    the agent is not running (nobody answers at /run/st9-crowd/agent.sock)
    the abandoned socket was replaced, and the new agent answers
    stopped properly, it takes its socket with it
RESULT: PASS
```

One client never read, while in six seconds 13,700 others came, 100 at a time. All got the complete document. The ping beside them lost nothing. Here it hardly became slower; in another run its average rose from 0.65 to 1.03 ms. If you see a ping time of many thousand ms, WSL has just corrected its clock: `ping` measures with the time of day.

The third part is about addresses:

```text
=== Address clashes, and a relay that stops
--- 1. A company network contains our addresses, already before the start
[    0.00s] address clash: 10.77.0.0/16 on card st9eth contains the addresses of the virtual network. MeshNet works, but computers of that other network with the same addresses are hidden. What to do: nothing, if you do not need those computers. Otherwise choose a virtual network outside of it and change it in the config of every device
[    0.00s] ready: laptop is 10.77.0.2 in 10.77.0.0/24, peers: 1, rules: 1; card meshnet0, udp 0.0.0.0:41000
--- 2. While running, the laptop joins a network inside our addresses
after 27.5 s: [   30.01s] address clash: 10.77.0.64/26 on card st9wifi lies inside the virtual network. Devices with those addresses cannot be reached through MeshNet. What to do: leave that network, or choose another virtual network and change it in the config of every device
the kernel says: 10.77.0.66 dev st9wifi src 10.77.0.65 uid 0 
    PROBLEM  addresses  10.77.0.64/26 on card st9wifi lies inside the virtual network. Devices with those addresses cannot be reached through MeshNet
                        to do: leave that network, or choose another virtual network and change it in the config of every device
--- 3. It leaves again, and the relay stops
after 29.4 s: [   60.01s] address clash with 10.77.0.64/26 is over
    PROBLEM  relay      not connected to 10.1.0.1:8080 for 29 s, and nothing answers there
                        to do: check that this computer has internet, that the relay is running, and that the relay's firewall lets this TCP port in
RESULT: PASS
done after 60 s
```

`uid 0` is the user who asked the kernel. The kernel confirms what the agent says: packets for `10.77.0.66` would now go to the Wi-Fi, not to us.

There is a slower extra. For five minutes nobody sends anything, and `diagnose` is asked again and again. It must never see a problem where there is none:

```powershell
wsl -d MeshNetLab -u root -- bash apps/cli/lab/demo.sh idle
```

```text
=== Nobody sends anything
asked 566 times in five minutes: never a problem
times without a session: 1, the longest for 21 s
RESULT: PASS
done after 303 s
```

Without traffic the encrypted session ends after three minutes, and the agent makes a new one within one more. That is normal, so `diagnose` complains only after 75 seconds without one.

### On your own computer

`meshnet` needs no rights and changes nothing, so this is safe on Windows too:

```powershell
$env:Path += ";$HOME\.cargo\bin"
cargo run -q -p meshnet-cli -- diagnose
```

No agent is running there, so you get:

```text
PROBLEM  agent  not running: nobody answers at \\.\pipe\ProtectedPrefix\Administrators\MeshNet\agent
                to do: start it in a terminal opened with "Run as administrator": meshnet-agent run <config>. If it runs already, its log says why it does not answer, or it was started with another --socket

1 problem found
```

### For scripts

| Exit code | Meaning |
|---|---|
| 0 | Good. For `status` and `peers`: the agent has answered |
| 1 | `diagnose` found a problem, or the answer could not be used |
| 2 | Wrong usage |
| 3 | The agent is not running |

`--json` prints the agent's own document; [the contract](../../contracts/local-ipc/README.md) explains every field. `--socket <place>` asks an agent that was started with the same option. You need that only for several agents that share one file system, as in our demos.

### The tests

On Windows, and then in the lab:

```powershell
cargo test -p meshnet-telemetry -p meshnet-cli -p meshnet-agent
wsl -d MeshNetLab -u root -- env CARGO_TARGET_DIR=/root/target-local-status /root/.cargo/bin/cargo test -p meshnet-telemetry -p meshnet-cli -p meshnet-agent
```

Expect 42 passes on Windows and 44 on Linux. One is only about Windows (the missing `wintun.dll`), three only about socket files on Linux.

## 5. What works, what doesn't, what is unproven

**Works:**

| Claim | How it was tested |
|---|---|
| `peers` shows relay, direct, the change after a cut, and a peer that is gone | Linux lab, real agents; sent bytes compared with the kernel's counter |
| A user without rights can read it, and cannot remove, replace or change anything | Linux lab, as `nobody`; the demo fails if the folder is made writable for all |
| A silent client and 100 at once do not disturb a running ping | Linux lab: 13,700 questions in six seconds, no packet lost |
| A client that does not read is thrown out after two seconds | Tests with a document of 9.6 MB, on both systems |
| A second agent does not take the place of the first; both carry traffic | Linux lab, and tests on both systems |
| A socket left behind by `kill -9` is replaced; one in use, a link or any other file is not touched | Linux lab, and tests on Linux |
| A clash is reported within 30 seconds, once, and so is its end | Linux lab, confirmed by the kernel's routing table; the comparison also in memory on both systems |
| No name can control the terminal or add a line | Tests with the real program on both systems |
| No key is in the document | In memory on both systems, all keys of two devices searched |
| No false alarm on an idle connection | Linux lab, five minutes |

**Does not work yet:**

- **No commands.** You cannot stop, restart or change the agent with `meshnet`. It only asks.
- **Counters begin at the start of the agent.** "3 packets refused" may have been an hour ago. Ask twice to see whether a number grows.
- **It does not say who was refused**, or which rule was missing. The numbers are for all peers together.
- **It does not compare clocks.** If a session does not come about, it only advises you to look at them.
- **Only IPv4 networks are compared** in the clash check, and only what is in this computer's routing tables. A clash on the server's side is seen only by the server.
- **On Windows, a crowd that never stops asking can delay you.** Pipes have no waiting line. Traffic is not affected.

**Unproven:**

- **A real agent on Windows.** We have no administrator session. So we could not try the real, protected pipe name, whether a normal user may read from an agent that an administrator started (Microsoft's documentation says yes), and the clash check beside a real card. We did see that a normal user cannot create the protected name: "Access is denied".
- **Antivirus programs** may not like the pipe.
- **Several hundred devices.** The document then becomes larger than the system's buffers. Tested only with one made-up large document.
- **Computers with very many routes.** Reading them took less than a millisecond here.

## 6. Where is the code?

In reading order:

1. [`document.rs`](../../crates/telemetry/src/document.rs): what the agent says. Every field, and why.
2. [`local.rs`](../../crates/telemetry/src/local.rs): **the heart.** Handing out copies without waiting for anybody, and asking for one.
3. [`unix.rs`](../../crates/telemetry/src/local/unix.rs) and [`windows.rs`](../../crates/telemetry/src/local/windows.rs): the two doors. Compare them.
4. [`text.rs`](../../crates/telemetry/src/text.rs): names that are safe to print.
5. [`status.rs`](../../apps/agent/src/status.rs) and [`clashes.rs`](../../apps/agent/src/clashes.rs): the agent's side.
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
