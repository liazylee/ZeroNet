# 13: A service that is always there, and commands for it

> **Works on Linux, also with a real network card**, in a computer made for the test. On Windows and macOS the same tests run without a card. **The Windows service, its installation and the firewall rule have never run**: they need an administrator, and this was built without one.

## 1. What problem does this solve?

Until now the [agent](10-managed-connections.md) got its join line when it was installed. To join another network, or only to correct a name, somebody had to run an installer again as administrator. While it waited for an approval, `meshnet status` said "not running". And if somebody else joined, nothing was interrupted, but one new rule restarted every session of both devices.

Now one program is always there, also before you have joined anything. You tell it what you want:

```sh
sudo meshnet join mesh.example.org/AQEBAQ...
```

It answers in words, remembers several spaces, and says at any time what it waits for. A *space* is what the older pages call a network: one server key, one block of addresses, its own members.

## 2. How does it work?

```text
   meshnet join ...      the app                 meshnet status
          |                 |                          |
          v                 v                          v
   +---------------------------------+     +-----------------------+
   | place for commands              |     | place for questions   |
   | one line in, one answer out     |     | one document out      |
   | the system says who is asking   |     | nobody is listened to |
   +---------------------------------+     +-----------------------+
          |                                            ^
          v                                            |
   spaces.json  <---  desk: what should be, how it is  |
                        |                    |         |
                        v                    v         |
                 the space in use     the one that wants to
                 engine, card  -------------------------+
                                      take its place: only asks
```

### From one key to a ping

You run `sudo meshnet join <key>` on a computer that is in no space.

1. **The door.** `meshnet` opens `/run/meshnet/control.sock` and writes one line: `{"do":"join","key":"..."}`. The system tells the service which user is at the other end. On Linux only root may change something. Everybody may look.
2. **The note.** The service checks the key and writes it into `spaces.json`, which only root can read. Then it answers. If it cannot be written down, nothing happens at all, because it would be forgotten after the next start.
3. **The question.** A second part of the program reads what should be, and asks the control server to let this device in. The key contains a secret. The service does not send it. It sends a code that it calculates from the secret and its own keys, and that is worth nothing for anybody else ([decision 0014](../../records/decisions/0014-spaces-with-a-key.md)).
4. **The answer.** If the space is open for whoever has the key, the device is in at once. Otherwise it waits, and shows its fingerprint for the admin.
5. **A look around.** Does another network here have the same addresses? Then the card would do harm, so it is not made. The service says what is in the way, and looks again every five seconds.
6. **The card, the engine, the ping**, as on [the page before](10-managed-connections.md).

`meshnet join` looks every 0.3 seconds how it goes, for 20 seconds at most. The service does not depend on that: it goes on when you close the terminal.

### Another space, without falling between two chairs

Imagine you sit at home and paste a new key into your office computer, over remote desktop, through the old space. If the old one ended first, you would be locked out until the new admin wakes up.

So the old space **stays until the new server has said yes** and the new network would work on this computer. Until then there are two parts: one carries traffic, the other only asks. Then the change takes about a second. The old space stays in the list, and `meshnet use <name>` goes back. The same command with the space in use calls the new one off.

### What the service says about itself

| Phase | What it means | The card |
|---|---|---|
| `no_space` | Waits for a key | None |
| `connecting` | Asks the server. If that fails, it says why and goes on | None yet |
| `waiting` | The admin has to approve this device | None yet, or as before |
| `connected` | Packets can pass | There |
| `paused` | Until `resume`, or a restart of the computer | None |
| `cut_off` | The server was silent until the lease ended | **Stays** |
| `refused` | The admin has rejected or removed this device. It asks again each minute | **Stays** |
| `failed` | Something here is in the way, such as a network with the same addresses | None, or as before |

Why does the card stay when nothing may pass? Because without it your programs would send their packets for the virtual network by the ordinary way, unencrypted. So the card takes them and throws them away.

**Nothing of this ends the program.** What a person or a server must repair, the service only reports, and tries again.

### A new member interrupts nobody

Each answer of the server names a version. If only members and rules are different, the new version goes **into the running engine**. It compares: conversations that both versions allow go on, and what was taken away stops with the next packet. A new member or a new rule costs the others nothing.

Three things keep this strict:

- **The new lease counts only when the new rules are in force.** Otherwise the old rules could live on under the new permission.
- **If the engine cannot take the new version, it is thrown away**, and a new one is built. If that fails too, nothing passes. An old right never survives because a new version was difficult.
- **No version is ever followed by an older one.** For as long as it runs, the service remembers the newest version of each space, also while it is in another one or paused. Otherwise an old copy of the server could bring back a right that was taken away. After a start of the service it knows nothing older, and believes the first answer.

### On Windows

Windows starts `meshnet-agent.exe` as the service `MeshNet`, before anybody logs in.

- **Who may do what.** Whoever is logged in at the computer may give commands and start the service, but not stop it. The pipe for commands lets them read and write and nothing else. Windows' own "write" also contains the right to make another end of the same pipe. A program with that right could answer in the place of the service, and collect keys.
- **Start arguments are ignored.** Everybody who may start a service can give it arguments. Ours takes its folder only from its registration.
- **The firewall.** While there is a card, one rule lets in what comes from the virtual network to this device's own address there. The space's rules have already refused the rest. The rule goes with the card.
- **The installer** copies the programs and leaves the rest to `meshnet-agent`: `stop` before the files are replaced, `install` afterwards, `start` if something went wrong in between, and later `uninstall [--forget]`. `install` refuses a program outside of `Program Files`, where others could replace it, and a data folder that others could have filled. If others can only read there, as after "Continue" in Explorer, it takes that back and goes on.
- **A pause may survive "Shut down".** With its fast start, which most computers use, Windows does not end services then, but puts them to sleep and wakes them up at the next start. "Restart" ends them. So a restart ends the pause, and shutting down and switching on again may not. We have not tried it.
- **The log** is `C:\ProgramData\MeshNet\agent.log`. At 1 MB it becomes `agent.old.log`, and the one before that is deleted.

### Whoever had the old version

The old installation had a join line, a name and two keys. The keys stay where they are, so it remains the same device. The line and the name go into `spaces.json` (`meshnet-agent adopt`). The order matters: stop the old one, start the new one, **ask it**, and only then delete the old one. If anything fails before that, the old one runs again. On Linux that is also so if the installation is cut off: at once after Ctrl-C, and after a power cut as soon as the installer runs again.

## 3. What did we choose, and what did we reject?

[Decision 0015](../../records/decisions/0015-service-and-app.md) compares who holds the connection, who may give commands, and more. Smaller choices:

| Question | Chosen | Rejected |
|---|---|---|
| When is a command answered? | When it is written down | When the device is in: that can take days, and one more thing would hang |
| A command from somebody who may only look | Refused before it reaches the part that carries it out | Each command checks for itself, and one day one forgets it |
| A damaged `spaces.json` | A phase that says so. The file stays | Begin with an empty one: the keys in it would be lost |
| A key of the space in use is pasted again | Only the key is replaced, and it asks at once | Leave and join: that would interrupt the connection |
| Joining during a pause | The device joins, and the pause stays | The pause ends: "nothing passes until `resume`" would be a lie |
| A mistake in a command | Always the same words | The parser's own words: they quote what they do not understand, and that can be a key |

## 4. Try it yourself

This changes no setting of your system and writes only into `/tmp`. With `--probe` the service has no network card, and sends and answers pings by itself. You need Linux or macOS, Rust and Python 3.10. Everything goes into one terminal, in the repository.

**A server with one space, open for whoever has the key:**

```sh
cargo build -p meshnet-agent -p meshnet-cli -p meshnet-control -p meshnet-relay
export MESHNET_CONTROL=./target/debug/meshnet-control
admin() { python3 ops/mesh_admin.py /tmp/mn-control "$@"; }
admin init home 10.77.0.0/24
tls=$(./target/debug/meshnet-relay new-certificate /tmp/mn-relay)
cat >> /tmp/mn-control/control.toml <<EOF
relay_pairs = "pairs"
stun_server = "127.0.0.1:23478"
relay = { address = "127.0.0.1:28080", name = "meshnet-relay", $tls }
EOF
./target/debug/meshnet-control run /tmp/mn-control > /tmp/mn-control.log 2>&1 &
sleep 2
./target/debug/meshnet-relay --tls /tmp/mn-relay --listen 127.0.0.1:28080 \
  --stun 127.0.0.1:23478 --name meshnet-relay --allow-from /tmp/mn-control/pairs > /dev/null &
admin set --admission key --members-may ping
```

**Two services**, each with places of its own, and a short name for asking each of them:

```sh
for name in laptop desk; do
  ./target/debug/meshnet-agent service /tmp/mn-$name --probe \
    --socket /tmp/mn-$name-status --commands /tmp/mn-$name-control > /tmp/mn-$name.log 2>&1 &
done
laptop() { ./target/debug/meshnet "$@" --commands /tmp/mn-laptop-control; }
desk() { ./target/debug/meshnet "$@" --commands /tmp/mn-desk-control; }
sleep 1
laptop status
```

```text
NOT connected for 1 s: in no space

space    this device is in no space
to do    meshnet join <key> --commands /tmp/mn-laptop-control. The admin's page shows the key
device   office-pc, fingerprint b173-7711-4a43-3dcf-b564
```

**Join.** The key is the only thing that somebody needs:

```sh
laptop join "$(admin key)" --name laptop
desk join "$(admin key)" --name desk
sleep 10
laptop peers
```

```text
This device is in the space home (127.0.0.1:8070), as laptop, with the address 10.77.0.2.
This device is in the space home (127.0.0.1:8070), as desk, with the address 10.77.0.3.
NAME  ADDRESS    PATH   ROUND TRIP  LAST ANSWER  SESSION  SENT   RECEIVED
desk  10.77.0.3  relay  1.0 ms      2 s ago      2 s old  240 B  240 B
```

**A second space**, whose admin wants to approve each device. Look at the last line of the answer:

```sh
admin add-network work 10.78.0.0/24
laptop join "$(admin --network work key)" --name laptop
laptop spaces
```

```text
The admin of 127.0.0.1:8070 has to approve this device. Tell them its fingerprint:
  b173-7711-4a43-3dcf-b564
It connects by itself after that. This shows how it is: meshnet status --commands /tmp/mn-laptop-control
Until then this device stays in the space home (127.0.0.1:8070).
NAME  ID                SERVER          STATE
home  bcfe76bd795e1a2a  127.0.0.1:8070  in use, connected
-     d0bfff7cd8d71ccd  127.0.0.1:8070  joining, waiting for the admin
```

Approve it with your own fingerprint, wait a few seconds, and go back:

```sh
admin --network work approve 1 b173-7711-4a43-3dcf-b564
sleep 7
laptop spaces
laptop use home
laptop pause
laptop status
```

```text
NAME  ID                SERVER          STATE
work  d0bfff7cd8d71ccd  127.0.0.1:8070  in use, connected
home  bcfe76bd795e1a2a  127.0.0.1:8070  -
This device is in the space home (127.0.0.1:8070), as laptop, with the address 10.77.0.2.
Paused. Nothing passes until: meshnet resume --commands /tmp/mn-laptop-control
A restart of this computer ends the pause too.
NOT connected for 0 s: paused

space    home (127.0.0.1:8070): paused. Nothing passes
to do    meshnet resume --commands /tmp/mn-laptop-control
device   laptop, fingerprint b173-7711-4a43-3dcf-b564
```

`/tmp/mn-laptop.log` has the same story from the inside. Look for the key in it: `Join(..)` is all that is said about it. At the end:

```sh
kill $(jobs -p)
wait
rm -r /tmp/mn-*
```

### On a real computer

| | Linux | Windows and macOS |
|---|---|---|
| Install | `sudo ./meshnet/install.sh <key>`, from `meshnet-linux-x64.tar.gz` | Open the installer |
| Join, leave, pause | `sudo meshnet join <key>` | The app, or `meshnet join <key>` in a terminal. No administrator is needed |
| Look | `meshnet status`, `meshnet spaces`, `meshnet diagnose` | The same |

The [operator's guide](../../ops/runbooks/three-nodes.md), in Chinese, has the details.

### For scripts

| Exit code of `meshnet` | Meaning |
|---|---|
| 0 | Good. After `join`, `use` and `resume`: packets can pass |
| 1 | A problem. Also: the service has refused the command, or the admin this device |
| 2 | Wrong usage |
| 3 | Nobody answers: MeshNet is not running |
| 4 | It runs, but is not connected, such as while it waits for the admin |

`meshnet spaces --json` prints the whole state, in every phase. The [contract](../../contracts/local-ipc/README.md#commands) explains its fields.

### The tests

```sh
cargo test -p meshnet-telemetry -p meshnet-agent -p meshnet-cli
```

It takes about a minute and a half, because one test waits for a real minute. On Linux, run it as root once: two tests become an ordinary user, to see what that user cannot do, and one makes a real network card in a network of its own, which changes nothing for this computer. Without root they only say that they were left out. The installer has a test that needs no root and changes nothing:

```sh
packaging/linux/test.sh
```

## 5. What works, what doesn't, what is unproven

"Container" is a complete Linux with its own systemd, network and `/dev/net/tun`, but no way to other computers. The server ran in it too.

| Claim | How it was tested |
|---|---|
| `install.sh <key>` ends with the device in the space, or with the fingerprint to approve | Container, with a real card |
| The old installation keeps its place, its keys and its address. If the new program does not start, the old one runs again, with every file as before | Container, with the programs that were installed on our Linux device until now, and with a broken new one |
| The old space stays while the new server rejects, waits, cannot be reached, or offers something that does not work here | Tests on all three systems without a card. Waiting also in the container, with a card |
| An installation that is cut off at any step goes back, and a second one does not lose the way | `packaging/linux/test.sh`: Ctrl-C, `kill` and `kill -9` before and after each of up to 28 steps, with played programs. With the real ones in the container, a few times |
| Another address means another card; two spaces may have the same addresses | Container, and a test with a real card on Linux |
| The card stays after a removal and when the lease ends. The kernel still sends packets for the space into it | The same |
| A clash with another network is reported, and goes away by itself | The same |
| An older version is refused, also after a change of space, a pause, or leaving and joining again | A test on all three systems |
| A third device joins and leaves during a download, and the download does not notice | Container, two devices with real cards: 4.3 GB in 25 seconds, the longest silence 9 ms. Also a test on all three systems |
| A right that is taken away ends the download, and `ping` goes on | The same |
| After `kill -9` it is connected again within seven seconds | Container |
| Whoever has the key is in, with the real server; an old join line only asks | Tests on all three systems |
| No key and no secret in the log, in an answer or on the way to the server | Tests search everything that was said |
| An ordinary user on Linux may look and change nothing | A test with the real program as `nobody`, and by hand in the container |
| On Windows nobody but the service can make a second end of the pipe for commands, and the pipe has exactly the rights of the contract | Tests that read the rights back from Windows, and try it |
| The Windows installation does its steps in the right order, and goes back after each possible failure | Tests with a pretended computer. With real rights: an old version that is taken over, programs that do not start, and a service that cannot start, in the [trial](../../tests/install/README.md) on GitHub with Windows Server 2022 and 2025 |
| On Windows the service starts again 5 and 15 seconds after it was killed, a pause ends with its restart, and there is always one card and one firewall rule, or none | The same |
| From the virtual network, a program on Windows is reached if the space allows it and not otherwise. Without our firewall rule Windows itself keeps it out | The same, with a member that ignores the rules |
| On Windows an ordinary user gives commands and starts the service, but does not stop or change it, read its folder, or take its place while it is stopped. A login by the network and a service with an account of its own may not give commands | The same |
| `install.sh` with one key, twice, after `kill -9`, and removing it with and without the keys. It refuses a folder for programs in which everybody may write. An ordinary user only looks | The same trial with Ubuntu 24.04 and its own systemd |
| On macOS the card under the service, also with another address in another space. The person at the screen gives commands, another user only looks | The same trial with macOS 15 and 26 |

To see that the tests notice something, we removed 20 safeguards from a copy, one at a time: the look at who asks, the wait for the new server's yes, the end of an engine that cannot take a new version, the minute after a refusal, the rights of the pipe, and others. Each time a test failed.

**What is not safe:**

- **On Windows and macOS, any program of whoever is logged in can move the computer into another space**, whose admin decides what its members may reach here. Before, that needed an administrator. Join only spaces of people you trust.
- **The key stands in the command.** While `meshnet join` runs, up to 20 seconds, other users of the computer can see it in the list of processes, and your shell remembers it. The app has neither problem.
- **`spaces.json` has the keys in clear.** Only root, or administrators and the system, can read it. A backup of the disk contains it.
- **The service runs as root or as the system all the time.** On Linux systemd takes away most of what it does not need. Nobody else has reviewed this code.
- **Leaving does not tell the server.** The admin sees the device until they remove it.

**Does not work yet:**

- **One space at a time.**
- **A hostile user of this computer can keep others from giving commands.** 32 programs that connect and say nothing hold all places for two seconds, and can come again. `meshnet` then gives up after five seconds. Traffic is not affected.
- **Networks behind gateways** are left out in a space, as [before](10-managed-connections.md#5-what-works-what-doesnt-what-is-unproven).
- **A start without the server** waits for it, also if the last lease would still be good.
- **Another program can change the address of the card**, and the service does not put it back. `meshnet-agent run` does.

**Unproven:**

- **The service on Windows 10 and 11.** GitHub has only Windows Server.
- **A restart of a real computer**, sleep and wake.

## 6. Where is the code?

In reading order:

1. [`command.rs`](../../crates/telemetry/src/command.rs): the commands, the answer, and the phases.
2. [`commands.rs`](../../crates/telemetry/src/local/commands.rs): one line in, one answer out. `understand` decides who may.
3. [`service.rs`](../../apps/agent/src/service.rs): **the heart.** `Desk` keeps what should be. `Work` makes it so. Read `take_over` and `direct`.
4. [`spaces.rs`](../../apps/agent/src/service/spaces.rs): the list and its file. The rules for "the old one stays" are here, without any network.
5. [`managed.rs`](../../apps/agent/src/control/managed.rs): one membership. `stay` is the life of the card, `follow` the new versions.
6. [`install.rs`](../../apps/agent/src/windows/install.rs), [`host.rs`](../../apps/agent/src/windows/host.rs), [`security.rs`](../../apps/agent/src/windows/security.rs) and [`firewall.rs`](../../apps/agent/src/windows/firewall.rs): only for Windows.
7. [`install.sh`](../../packaging/linux/install.sh): the same steps for Linux.
8. [`phase.rs`](../../apps/cli/src/phase.rs): what each phase means for you, and what to do.
9. [`tests/service.rs`](../../apps/agent/tests/service.rs): the stories of this page, as tests.

## 7. Words to know

| Word | Meaning |
|---|---|
| **Service** | A program that the system starts by itself, before anybody logs in, and starts again if it ends |
| **Space** | A network that an admin runs: members, addresses and rules |
| **Space key** | One word that leads to a space and, if the admin wants it so, lets you in |
| **Phase** | What the service is doing or waiting for, in one word |
| **Lease** | How long the last answer of the server counts |
| **systemd** | The program that starts and watches services on most Linux systems |
| **Pipe, socket** | A door between two programs on one computer |
| **Security descriptor** | Windows' list of who may do what with a thing, such as a pipe or a folder |
| **To adopt** | To take over an installation from before, so that it stays the same device |
