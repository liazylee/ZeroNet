# 11: The admin's web page

> **An earlier version works on a real server.** On 2026-12-31 a network was made on this page through an SSH tunnel, and a Windows, a Linux and a macOS device joined it and reached each other directly. What is new since then has been tried only on one computer: the page on a public domain, staying signed in, and [spaces with a key](12-spaces.md). Nobody outside this project has reviewed it.

## 1. What problem does this solve?

You could already run a network with [`meshnet-admin`](10-managed-connections.md), a command on the server. It asks for numbers, fingerprints typed by hand, and a login on the server for each small change. And one server had one network, made when it was set up. For a second one, say for friends, you needed a second server.

Now you open a page in your browser, at `https://mesh.example.org` or whatever your domain is:

1. **New space**: a name, and who may enter. A *space* is what this page calls a network.
2. **Copy its key** and paste it into MeshNet on each of your devices. That is all, see [page 12](12-spaces.md).
3. Or let each device ask, compare its **fingerprint**, and approve it. That is what this page shows.

## 2. How does it work?

```text
                                                the server
   your browser                    +----------------------------------------+
  +--------------+                 |                                        |
  | https://mesh | == Cloudflare =>| nginx --> a socket (a file) --> page   |
  +--------------+                 |   |                              |     |
  +--------------+                 |   |                        control     |
  | localhost:8071 = ssh tunnel ==>|------ 127.0.0.1:8071 -----> server     |
  +--------------+                 |   |                              |     |
                                   |   +--- 127.0.0.1:8070 -----> devices   |
   devices ===== Cloudflare ======>|                                  |     |
                                   |        control.db   networks/lab.db    |
                                   |            |                           |
                                   |   a list of pairs, in a file           |
                                   |            v                           |
   devices =======================>| relay looks at it each second          |
                                   +----------------------------------------+
```

There are two ways to the same page. The domain is for every day. The tunnel still works when the domain does not, and it is the one that nobody else can look into.

### Follow one click

You press **approve** beside `laptop`, with the check mark for ping.

1. The page sends the fingerprint that it showed you, **signed** with your admin token. The server checks the signature and compares the fingerprint.
2. The server gives the laptop an address, and writes that to the space's own database.
3. The page adds two rules for each other member: the laptop may ping it, and it may ping the laptop. (If the space lets all members ping each other anyway, there is no check mark, and no rule.)
4. The server writes a new list for the relay: `<laptop>:<desk>`. Within a second the relay lets the two meet. Nobody else is interrupted.
5. The laptop asks every five seconds whether there is news. It gets its [snapshot](06-control-server.md) and connects.

There is no other way in: the page can do exactly what the [interface](../../contracts/admin-api/README.md) allows, and nothing else on the server knows that the page exists.

### How does the server know which space a device means?

It does not ask, and the device does not say. The [join line](06-control-server.md#why-the-line-has-two-keys-in-it) has always contained a key of the server. Now each space has **its own**. A device signs every request for that key. The server tries the keys of its spaces one after the other, and one of them fits.

So nothing changed for devices. Agents that were installed before do not notice, and the same device can hold a place in two spaces without either of them knowing. It can only be connected to one at a time.

### What keeps two spaces apart?

Each is a file of its own, with its own devices, rules, log and version. A mistake in a query cannot mix them, because no query sees both. They may even use the same addresses.

### How can this page be on the internet?

The page needs the admin token, and whoever has that rules every space. At first we did not dare to put it on a public domain, because we thought of a page that *sends* the token: then Cloudflare, which stands in front of the domain, would read it.

But [the page never sends it](#why-does-the-page-never-send-the-token). It only signs. So whoever is in between can read along, but not ask for anything. What was missing were three smaller things:

- **Only the page, and nothing beside it.** The server has another address, for devices, where an old way of asking is still open: with the token itself. nginx passes on exactly the page's four files and the admin's questions, to an address that knows nothing else.
- **No free place for a false page.** If nginx passed on to a port such as 8071, any program on the server could take that port while the control server restarts, and show a page of its own **at your real address**. So nginx passes on to a *socket*: a file in a folder into which only the control server's account can write.
- **An end to nonsense.** Everybody can find the page now. nginx lets one visitor ask 200 times at once, and then ten times a second. Not because of guessing: a token has 256 bits, and nobody guesses that. It keeps the server free for you.

### What if another website tries something?

You have the page open, and in the next tab a bad website sends requests to your address. With a **cookie** the browser would add your login by itself, and the server would obey. Here nothing is added: only our page can sign.

And a device that calls itself `<script>`? Names can only have lowercase letters, digits and hyphens. If something else came through, the page writes everything as text, and the browser is told to run nothing but the page's own files.

### Why does the page never send the token?

The server restarts, or the tunnel drops, and in that moment another program takes the port. The open page does not notice. It asks for news every three seconds, and in our first version it sent the token along each time. An independent test caught it.

Our first repair was half of one. The page asked "show me that you know the token" before each request, and sent the token if the answer was right. The tester put a program **in between**. It passed the question on to the real server, handed the right answer back, and got the token.

So now the token does not travel at all. Page and server both know it. The page calculates a code from the token and the request: this page, this body, this time, this random number. The server does the same and compares. Its answer carries a code too. Whoever is in between can read what is said, but not ask for anything, change a word, or learn the token. What remains is to hold a request back: the server accepts it up to a minute later, for example an approval that you have taken back by then. This is the same idea as [the requests of a device](06-control-server.md#why-every-question-is-signed-too), only with one secret that both know in place of two keys.

### Staying signed in

The token is long, and typing it each morning is no fun. If you want, the browser keeps something in its place: a **key made from the token**, marked as one that can be used and never read. Not even our own page can get it out again, and no other address can use it. The token itself is forgotten as before.

- **Only at an address with HTTPS.** At `localhost` there is no such offer: the next program that takes the port would be at the same address, and could use the key.
- **Only signing out deletes it.** The server restarts, and for ten seconds nginx answers "502" in its place. Cloudflare says "too often", or wants to see whether you are a robot. None of them knows the token, so their answers have no signature, and the page takes them for what they are: no answer. It tries again. Only a "401" makes it ask for the token, because then the token may be wrong. The browser keeps the key even then.

### What else goes through other hands?

The [key of a space](12-spaces.md) is a secret too, and the page must show it to you. If the server just sent it, Cloudflare could read there what we hide everywhere else. So it comes **covered**: mixed with a stream of numbers that only somebody with the token can calculate, another one each time. The page uncovers it.

## 3. What did we choose, and what did we reject?

| Question | Chosen | Rejected |
|---|---|---|
| Several spaces | A database for each, in one program | One more column in every table: whoever forgets it once, mixes two of them |
| Reaching the page | The public domain, and the SSH tunnel as before | The tunnel alone: a command to type each time |
| Who is it? | Requests signed with the admin token, and a browser that may keep the key for it | Sending the token along. A password and a cookie. A login by Cloudflare, who could then always let itself in |
| From nginx to the server | A socket, in a folder that only the server's account can change | A port that any program there can take |
| How the page is built | Four files that the browser takes as they are | A framework with a build step and hundreds of packages |
| Comparing fingerprints | A button that says what you confirm | A field to type it: people would copy it from the line above |

[Decision 0013](../../records/decisions/0013-admin-page-and-networks.md) has the reasons for the page, and [0016](../../records/decisions/0016-admin-page-on-a-domain.md) those for the domain.

### A trap in nginx

nginx should pass on two pages for devices, and nothing else of that address, where the token opens the admin's pages. The configuration said so: `location = /v1/device/register`, exactly this path. A test asked for `/v1/admin/rules/..%2F..%2Fdevice%2Fregister`. nginx tidies a path before it compares: `..` means one step back, and `%2F` is a slash. So this one **is** `/v1/device/register`, and it fits. But then nginx passes on what was *sent*, untidied, and for the control server that is an admin's page.

One still needs the token there, so this alone lets nobody in. But a door that should not exist was there, in the configuration that we had published. Now it writes the path out a second time, for passing on. A [check](../../deploy/single-vps/lab/check.sh) tries 27 such spellings.

### A trap we fell into

Three devices wait. You approve the first one, its card disappears, and **the second one moves up under your mouse**. Whoever clicks twice, out of habit, approves two devices and has looked at one. No test of ours had clicked twice. A tester who had not written the page did, and got a stranger's laptop into the network with the second click.

Now the page ignores buttons for one second after something on it has moved. The same for a question such as "Remove laptop?" that has just opened.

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

**In the browser**, open `http://localhost:8071` and sign in with the token. There is one space, `home`. It is as closed as a space can be: each device needs your approval, and members may do nothing with each other.

**Terminals 3 and 4, two devices.** The server also said `devices join with https://127.0.0.1:8070#...`. Put that line in place of `JOIN`, with the quotes. `--probe` means no network card, so no special rights are needed:

```sh
./target/debug/meshnet-agent connect /tmp/mn/laptop 'JOIN' laptop --probe
```

```sh
./target/debug/meshnet-agent connect /tmp/mn/desk 'JOIN' desk --probe
```

Both appear on the page. Compare each fingerprint with the one in its terminal, and approve. A few seconds later both terminals say something like:

```text
[    5.79s] ping reply from 10.77.0.3
```

Now take something away on the page. Remove the rule from `laptop` to `desk`, and the laptop gets no more replies, while the desk still does. Then open **Settings of this space**, let members **ping** each other, and save. The replies are back, without a rule. Remove the desk, and its terminal ends with `HTTP 403 Forbidden (removed)`.

[The next page](12-spaces.md#4-try-it-yourself) goes on with a key, so that nobody has to approve.

At the end stop everything with Ctrl-C and delete `/tmp/mn`.

**The domain, on Linux.** This installs the server and nginx as on a real server, but in a network and in copies of the system's folders that disappear at the end. It needs root, nginx and Python 3:

```sh
sudo bash deploy/single-vps/lab/check.sh target/debug
```

It prints 43 lines that begin with `ok`, such as:

```text
ok: 27 spellings with 7 methods lead nowhere
ok: one click with 200 requests passes, and a flood does not
ok: behind Cloudflare each visitor counts alone
ok: no other account can answer in its place
```

**On a real server**, see the [operator's guide](../../ops/runbooks/three-nodes.md), in Chinese.

## 5. What works, what doesn't, what is unproven

**Works:**

| Claim | How it was tested |
|---|---|
| From "new network" to three devices that reach each other | [Trial](../../records/acceptance/managed-trio.md#第五次在管理页面上建网和授权) with the first version, with Chrome on the real server: 23 seconds from opening the tunnel until all six directions answered, with a program doing the clicks. The devices were in probe mode |
| A rule made on the page opens one service for ordinary programs through real network cards, and removing it closes that again | Trial with the first version: a web page with `curl` from Windows to Linux, and `ssh` from Windows to the Mac |
| The relay follows changes without a restart, and gets the pairs of all spaces | Tests over local connections, and trial |
| Two spaces know nothing of each other, also with the same keys, numbers and addresses | Tests over local connections |
| Nothing is served without the token, and the page is not where devices are, nor the other way round | Tests for every page and all listeners |
| Through nginx one reaches the page, the two pages for devices and the installers, and nothing else, in 27 spellings of a path with 7 methods. The limit counts each visitor alone, also behind Cloudflare, and a visitor cannot pretend to be somebody else | [`check.sh`](../../deploy/single-vps/lab/check.sh) with a real nginx 1.24 on one computer. Cloudflare itself was not there: its addresses and its header were imitated |
| No other account on the server can answer while the control server is off | The same check, as three other accounts |
| The server refuses an address for the page that others can reach, and a folder for the socket that others can write into | Tests that start the program |
| No other program gets the token out of an open page: not one that takes the port, one that stands between page and server, or one that shows its own page when you press F5. An answer that was changed on the way is not believed | A run in Chrome with false servers of five kinds |
| With "stay signed in", a reload and another tab are signed in, no script can read the key, 502, 503, 403, 429 and a restart sign nobody out, and signing out counts for all tabs | A run in Chrome behind our own proxy with TLS. That proxy noted all that went through: no token, no key of a space |
| A click that makes 12 rules arrives as a whole, although the proxy refuses every fourth request | The same run |
| A recorded, changed or repeated request is refused, and the page's address does not accept the token itself | Test that starts the program |
| A double click decides about one device, and does not answer a question that it has just opened | A run in Chrome, with gaps of 60 to 500 ms |
| A file of a space that is damaged, or a copy that somebody left there, costs only its own space, and the page says so. If a file is only busy, the server does not start, so that the next try can use it | Test that starts the program |
| Spaces survive a restart, and `restored` treats all of them | Test that starts and kills the program |
| The page recovers when the server was away, in both languages | A run in Chrome |

The runs in Chrome are [four scripts](../../tests/e2e/README.md) with the real programs, on one computer. They are not a part of `cargo test`. Before the first version was finished, somebody who had not built it tested it: 7,216 raw requests found no way past the token, but nine other things to repair or to write down, and a second look seven more. **The new parts have not had such a test yet.**

**What is not safe:**

- **The token opens everything**, in all spaces. There are no separate persons and no "read only".
- **Whoever can change the page on its way can take the token when you type it.** Cloudflare can, and so can somebody who takes over your account there, or the server. Through the SSH tunnel only the server can. If you stay signed in, you at least type it once and not each day.
- **A stolen browser.** The key cannot be read by a script, but a program on your computer that reads the browser's files can probably take it. If a computer that is signed in is lost, make a new token on the server: `meshnet-control new-admin-token`. The old key is worth nothing after that.
- **A false page at the tunnel.** A program that takes port 8071 while the server or the tunnel is away can show a page of its own there that looks like ours. If you open that address *then* and type the token, it has it.
- **You can click "same fingerprint" without looking.** Then a stranger who has your key or join line, and calls itself like your laptop, is in.
- **The limit counts addresses.** Somebody with many of them, as is common with IPv6, gets past it. Then the server is slow, and no more.

**Does not work yet:**

- **A space cannot be renamed.** The first one, which knows the admin, cannot be deleted either.
- **The page does not know whether two devices reach each other**, or how. "Online" means that the device asks the server. For the rest, ask on the device: `meshnet peers`.
- **Networks behind [gateways](07-subnet-gateway.md)** are shown in rules, but cannot be published here.
- **An old backup is not noticed.** The page has a warning for it, but it appears only for devices that name the version they have, and our agent does not. The agents themselves notice, refuse the old state, and say so in their logs.
- **Rare refusals are in English**, also on the Chinese page. Those that people meet, such as a name that is taken, are translated.
- **At most 32 spaces**, because a stranger's request is compared with each of them.

**Unproven:**

- The page behind the real Cloudflare, and on a phone. The narrow layout was looked at in Chrome.
- Other browsers than Chrome.
- Hundreds of devices or rules on one page.

## 6. Where is the code?

In reading order:

1. [`app.js`](../../apps/web-admin/app.js): the page. Start with `askWith`, then `kept` and `networkPage`.
2. [`seal.rs`](../../apps/control/src/seal.rs): the signatures and the covered answers, from the server's side. [`page.rs`](../../apps/control/src/page.rs): how it hands the page out, and what the browser is forbidden to do.
3. [`server.rs`](../../apps/control/src/server.rs): **the heart.** `Server` has many `Network`s. Read `add` and `delete`.
4. [`device.rs`](../../apps/control/src/device.rs): `find` decides which space a device means.
5. [`nginx.conf`](../../deploy/single-vps/nginx.conf): what the internet can reach. [`socket.rs`](../../apps/control/src/socket.rs) is the other end.
6. [`relay_pairs.rs`](../../apps/control/src/relay_pairs.rs) writes the list, and [`relay/src/lib.rs`](../../apps/relay/src/lib.rs) follows it. Read `allow` and `admit`.
7. [`server.rs`](../../apps/control/tests/server.rs) of the tests: `networks_on_one_server_know_nothing_of_each_other`.

## 7. Words to know

| Word | Meaning |
|---|---|
| **Space** | What people call a network here: its own devices, addresses and rules |
| **Admin token** | A long random text. Whoever knows it is the admin |
| **SSH tunnel** | A door on your computer that leads through an encrypted login to a port on another one |
| **localhost, 127.0.0.1** | "This computer itself". Nobody else can connect to it |
| **Port** | A number that says which program on a computer is meant |
| **Unix socket** | A file through which programs on one computer talk. Who may put it there is a question of the folder, unlike with a port |
| **Reverse proxy** | A program that answers for others, here nginx. It has the certificate, and passes on what may be passed on |
| **Cookie** | A note that the browser sends along by itself. The reason why other websites can act in your name, if a server relies on it |
| **Content security policy** | A list from the server that says what the browser may load and run on this page |
| **HMAC** | A signature with a secret that both sides know. Whoever sees it learns nothing about the secret, and cannot make another one |
| **Pair** | Two devices that share a rule. Only pairs may meet at the relay |
