# 11: The admin's web page, and several networks

> **Works on a real server.** On 2026-12-31 a network was made on this page, and a Windows, a Linux and a macOS device joined it through a public domain and reached each other directly. The page is new, and nobody outside this project has reviewed it.

## 1. What problem does this solve?

You could already run a network with [`meshnet-admin`](10-managed-connections.md), a command on the server. It asks for numbers, fingerprints typed by hand, and a login on the server for each small change. And one server had one network, made when it was set up. For a second one, say for friends, you needed a second server.

Now you open a page in your browser:

1. **New network**: a name and a block of addresses.
2. **Add a device**: copy one command and send it to whoever sits at that device.
3. **Same fingerprint, approve.** The device is in, and can ping the others.

## 2. How does it work?

```text
   your computer                              the server
  +--------------+                 +--------------------------------+
  | browser      |                 | control server                 |
  |   |          |   ssh tunnel    |   127.0.0.1:8071  page, admin  |
  | localhost:8071 ===============>|                                |
  +--------------+                 |   127.0.0.1:8070  devices      |<--- nginx <--- devices
                                   |      |           |             |
                                   |   control.db  networks/lab.db  |
                                   |      |                         |
                                   |   a list of pairs, in a file   |
                                   |      v                         |
                                   | relay looks at it each second  |<--- devices
                                   +--------------------------------+
```

### Follow one click

You press **approve** beside `laptop`, with the check mark for ping.

1. The page sends the fingerprint that it showed you, **signed** with your admin token. The server checks the signature and compares the fingerprint.
2. The server gives the laptop an address, and writes that to the network's own database.
3. The page adds two rules for each other member: the laptop may ping it, and it may ping the laptop.
4. The server writes a new list for the relay: `<laptop>:<desk>`. Within a second the relay lets the two meet. Nobody else is interrupted.
5. The laptop asks every five seconds whether there is news. It gets its [snapshot](06-control-server.md) and connects.

There is no other way in: the page can do exactly what the [interface](../../contracts/admin-api/README.md) allows, and nothing else on the server knows that the page exists.

### How does the server know which network a device means?

It does not ask, and the device does not say. The [join line](06-control-server.md#why-the-line-has-two-keys-in-it) has always contained a key of the server. Now each network has **its own**. A device signs every request for that key. The server tries the keys of its networks one after the other, and one of them fits.

So nothing changed for devices. Agents that were installed before do not notice, and the same device can hold a place in two networks without either of them knowing. It can only be connected to one at a time.

### What keeps two networks apart?

Each is a file of its own, with its own devices, rules, log and version. A mistake in a query cannot mix them, because no query sees both. They may even use the same addresses.

### Why the tunnel?

The page needs the admin token, and whoever has that rules every network. So we did not put it on the internet. The server opens it at `127.0.0.1` only: programs on the server itself can reach it, and nobody else. It refuses to start with another address.

`ssh -L 8071:127.0.0.1:8071 server` makes a door on your own computer that leads there, encrypted, for whoever can log in to the server. For you it looks as if the page ran on your computer.

### What if another website tries something?

You have the page open, and in the next tab a bad website sends requests to `localhost:8071`. With a **cookie** the browser would add your login by itself, and the server would obey. Here nothing is added: only our page can sign, and only until you close or reload it.

And a device that calls itself `<script>`? Names can only have lowercase letters, digits and hyphens. If something else came through, the page writes everything as text, and the browser is told to run nothing but the page's own files.

### Why does the page never send the token?

The server restarts, or the tunnel drops, and in that moment another program takes the port. The open page does not notice. It asks for news every three seconds, and in our first version it sent the token along each time. An independent test caught it.

Our first repair was half of one. The page asked "show me that you know the token" before each request, and sent the token if the answer was right. The tester put a program **in between**. It passed the question on to the real server, handed the right answer back, and got the token.

So now the token does not travel at all. Page and server both know it. The page calculates a code from the token and the request: this page, this body, this time, this random number. The server does the same and compares. Its answer carries a code too. Whoever is in between can read what is said, but not ask for anything, change a word, or learn the token. What remains is to hold a request back: the server accepts it up to a minute later, for example an approval that you have taken back by then. This is the same idea as [the requests of a device](06-control-server.md#why-every-question-is-signed-too), only with one secret that both know in place of two keys.

It has a price: the page keeps the token nowhere, so **after a reload you must type it again**. What a browser stores for an address can be read by whoever has this address the next time.

## 3. What did we choose, and what did we reject?

| Question | Chosen | Rejected |
|---|---|---|
| Several networks | A database for each, in one program | One more column in every table: whoever forgets it once, mixes two networks |
| Reaching the page | An SSH tunnel to a local port | The public domain: one mistake there, and the admin's door is on the internet |
| Who is it? | Requests signed with the admin token, which stays in the page | Sending the token along. A password and a cookie |
| How the page is built | Four files that the browser takes as they are | A framework with a build step and hundreds of packages |
| Comparing fingerprints | A button that says what you confirm | A field to type it: people would copy it from the line above |

[Decision 0013](../../records/decisions/0013-admin-page-and-networks.md) has the reasons.

### A trap we fell into

Three devices wait. You approve the first one, its card disappears, and **the second one moves up under your mouse**. Whoever clicks twice, out of habit, approves two devices and has looked at one. No test of ours had clicked twice. A tester who had not written the page did, and got a stranger's laptop into the network with the second click.

Now the page ignores buttons for one second after something on it has moved.

## 4. Try it yourself

This changes no setting of your system. You need three programs from this repository and a browser. All commands start in the repository, in `bash`.

**Terminal 1, the server:**

```sh
cargo build -p meshnet-agent -p meshnet-control -p meshnet-relay
mkdir /tmp/mn && ./target/debug/meshnet-control init /tmp/mn/control home 10.77.0.0/24
tls=$(./target/debug/meshnet-relay new-certificate /tmp/mn/relay)
cat >> /tmp/mn/control/control.toml <<EOF
relay_pairs = "pairs"
stun_server = "127.0.0.1:23478"
relay = { address = "127.0.0.1:28080", name = "meshnet-relay", $tls }
EOF
./target/debug/meshnet-control run /tmp/mn/control
```

`init` prints the admin token, `meshnet-admin-...`. Then the server says `the admin's page is http://127.0.0.1:8071`.

**Terminal 2, the relay:**

```sh
./target/debug/meshnet-relay --tls /tmp/mn/relay --listen 127.0.0.1:28080 \
  --stun 127.0.0.1:23478 --name meshnet-relay --allow-from /tmp/mn/control/pairs
```

**In the browser**, open `http://localhost:8071` and sign in with the token. Make a network `lab`. Under "Add a device" copy the **join line**. It warns that this line works only on this computer, and that is all we need.

**Terminals 3 and 4, two devices.** Put your line in place of `JOIN`, with the quotes. `--probe` means no network card, so no special rights are needed:

```sh
./target/debug/meshnet-agent connect /tmp/mn/laptop 'JOIN' laptop --probe
```

```sh
./target/debug/meshnet-agent connect /tmp/mn/desk 'JOIN' desk --probe
```

Both appear on the page. Compare each fingerprint with the one in its terminal, and approve. A few seconds later both terminals say:

```text
[    1.03s] ping reply from 10.99.7.3
```

Now take something away on the page. Remove the rule from `laptop` to `desk`, and the laptop gets no more replies, while the desk still does. Remove the desk, and its terminal ends with `HTTP 403 Forbidden (removed)`. The network `home` in the other tab has noticed nothing of all this.

At the end stop everything with Ctrl-C and delete `/tmp/mn`.

**On a real server**, see the [operator's guide](../../ops/runbooks/three-nodes.md), in Chinese.

## 5. What works, what doesn't, what is unproven

**Works:**

| Claim | How it was tested |
|---|---|
| From "new network" to three devices that reach each other | [Trial](../../records/acceptance/managed-trio.md#第五次在管理页面上建网和授权), with Chrome on the real server: 23 seconds from opening the tunnel until all six directions answered, with a program doing the clicks. The devices were in probe mode |
| A rule made on the page opens one service for ordinary programs through real network cards, and removing it closes that again | Trial: a web page with `curl` from Windows to Linux, and `ssh` from Windows to the Mac |
| The relay follows changes without a restart, and gets the pairs of all networks | Tests over local connections, and trial |
| Two networks know nothing of each other, also with the same keys, numbers and addresses | Tests over local connections |
| Nothing is served without the token, and the page is not where devices are, nor the other way round | Tests for every page and both listeners. From outside, the trial got 404 for the admin's pages, and no connection on port 8071 |
| The server refuses an address for the page that others can reach | Test that starts the program |
| No other program gets the token out of an open page: not one that takes the port, one that stands between page and server, or one that shows its own page when you press F5. An answer that was changed on the way is not believed | A run in Chrome with false servers of five kinds |
| A recorded, changed or repeated request is refused, and the page's address does not accept the token itself | Test that starts the program |
| A double click decides about one device | A run in Chrome, with gaps of 60, 200 and 300 ms |
| A file of a network that is damaged, or a copy that somebody left there, costs only its own network, and the page says so. If a file is only busy, the server does not start, so that the next try can use it | Test that starts the program |
| Networks survive a restart, and `restored` treats all of them | Test that starts and kills the program |
| Agents and folders from before go on without a change | Trial: the server was upgraded while the three installed agents ran. None of 180 pings between them was lost |
| The page recovers when the server was away, in both languages | A run in Chrome |

The runs in Chrome are [three scripts](../../tests/e2e/README.md) with the real programs, on one computer. They are not a part of `cargo test`. Before the page was finished, somebody who had not built it tested it: 7,216 raw requests found no way past the token, but nine other things to repair or to write down, and a second look seven more.

**What is not safe:**

- **The token opens everything**, in all networks. There are no separate persons and no "read only".
- **A false page.** A program that takes port 8071 while the server or the tunnel is away can show a page of its own that looks like ours. If you open or reload the address *then* and type the token, it has it. A page that was open before does not fall for it. On the server, the relay is the program that strangers talk to, so systemd cuts it off from `127.0.0.1`: it can neither show a page there nor reach the other programs. We tried that on the server. If other people have accounts there, delete `admin_listen` and use `meshnet-admin`.
- **You can click "same fingerprint" without looking.** Then a stranger who has your join line, and calls itself like your laptop, is in.

**Does not work yet:**

- **A network cannot be deleted or renamed** on the page. To delete one, stop the server and delete `networks/<name>.db` with the files beside it that begin with the same name. The first one, `control.db`, must stay.
- **A device is in one network at a time.** To move it, run its installer again with the other line.
- **The page does not know whether two devices reach each other**, or how. "Online" means that the device asks the server. For the rest, ask on the device: `meshnet peers`.
- **Networks behind [gateways](07-subnet-gateway.md)** are shown in rules, but cannot be published here.
- **An old backup is not noticed.** The page has a warning for it, but it appears only for devices that name the version they have, and our agent does not. The agents themselves notice, refuse the old state, and say so in their logs.
- **Refusals are in English**, also on the Chinese page.
- **At most 32 networks**, because a stranger's request is compared with each of them.

**Unproven:**

- Other browsers than Chrome.
- Hundreds of devices or rules on one page.

## 6. Where is the code?

In reading order:

1. [`app.js`](../../apps/web-admin/app.js): the page. Start with `askWith` and `networkPage`.
2. [`seal.rs`](../../apps/control/src/seal.rs): the signatures, from the server's side. [`page.rs`](../../apps/control/src/page.rs): how it hands the page out, and what the browser is forbidden to do.
3. [`server.rs`](../../apps/control/src/server.rs): **the heart.** `Server` has many `Network`s. Read `add`.
4. [`device.rs`](../../apps/control/src/device.rs): `find` decides which network a device means.
5. [`relay_pairs.rs`](../../apps/control/src/relay_pairs.rs) writes the list, and [`relay/src/lib.rs`](../../apps/relay/src/lib.rs) follows it. Read `allow` and `admit`.
6. [`server.rs`](../../apps/control/tests/server.rs) of the tests: `networks_on_one_server_know_nothing_of_each_other`.

## 7. Words to know

| Word | Meaning |
|---|---|
| **Admin token** | A long random text. Whoever knows it is the admin |
| **SSH tunnel** | A door on your computer that leads through an encrypted login to a port on another one |
| **localhost, 127.0.0.1** | "This computer itself". Nobody else can connect to it |
| **Port** | A number that says which program on a computer is meant |
| **Cookie** | A note that the browser sends along by itself. The reason why other websites can act in your name, if a server relies on it |
| **Content security policy** | A list from the server that says what the browser may load and run on this page |
| **HMAC** | A signature with a secret that both sides know. Whoever sees it learns nothing about the secret, and cannot make another one |
| **Pair** | Two devices that share a rule. Only pairs may meet at the relay |
