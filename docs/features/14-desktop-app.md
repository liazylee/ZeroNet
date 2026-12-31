# 14: The app, and installers that you open with a double click

> **Works, and is installed for real only on test computers.** The window runs on Windows 11 and macOS 26, and on Windows it joined and left real spaces together with the real service. After each change, GitHub installs, upgrades and removes everything [with administrator rights](../../tests/install/README.md) on Windows Server 2022 and 2025 and on macOS 15 and 26. **Nobody has done that on Windows 10 or 11 yet.** The installers are not signed by a known publisher, so Windows and macOS warn before they start.

## 1. What problem does this solve?

MeshNet was a command. To join a network you opened PowerShell as administrator and ran a script with a long line in quotes. To find out whether it works, you ran another command, and it answered with words such as `lease` and `session`.

Now you open an installer, paste a key into a window, and press "Join". The window says in Chinese or English how this computer is: connected, waiting for the admin, paused. It names the other devices and says whether they are there and how fast they answer. If something is wrong, it says what that means and what you can do.

And you can close it. **The connection does not need the window.** A [service](05-agent.md) in the background holds it, from the start of the computer, before anybody has logged in.

## 2. How does it work?

```text
      you
       |
  +----v-----------------+     one line of JSON,      +----------------------+
  | the app              |     once a second          | the service          |
  |  +----------------+  |                            |                      |
  |  | page           |  |  {"do":"look"}             |  keys, spaces, card, |
  |  | HTML, CSS, JS  +--+--------------------------->|  connections         |====> other
  |  +----------------+  |  {"do":"join","key":...}   |                      |      devices
  |  no rights,          |<---------------------------+  all rights,         |
  |  no network          |     how things are         |  no window           |
  +----------------------+                            +----------------------+
     runs when you open it                               runs always
```

The app is a window with a small web page inside, drawn by the web view that Windows and macOS have anyway. It has no special rights and holds no connection. It only asks the service, through a [door on this computer](../../contracts/local-ipc/README.md#commands), and the service decides who may ask for what.

### Follow one key

You have a key from an admin, and MeshNet is installed.

1. You open MeshNet. The page asks the service: `{"do":"look"}`. There is no space yet, so it shows two fields: the key, and the name of this computer, which is filled in.
2. You paste the key and press "Join". The page sends `{"do":"join","key":"mesh.example.org/AQ...","name":"desk"}`. If you copied the whole command `meshnet join ...`, or a mail program broke the key in two, the page repairs that.
3. The service looks at the key. If its end is missing, the answer is `bad_key`, and the window says "This is not a complete key". Otherwise it writes the key down and answers at once.
4. A second later the page asks again. The service is `waiting`: this space wants an approval. The window shows the **fingerprint** in large digits. You read it to the admin, who sees the same on their page and approves.
5. The next answer says `connected`. The window shows your address and the other devices. You have pressed one button.

### Why does the window never hang?

A window freezes when the program waits for something in the same place where it draws. Here the question goes to a second thread. The page asks "how are things?", and goes on drawing. If the service needs nine seconds, the buttons still work, and after a while the window says "The service does not answer".

While nobody can see the window, because it is minimized, it asks nothing at all.

### What if the service does not run?

The app starts it. On Windows, everybody who is logged in may start this one service, so Windows asks nothing. On macOS only an administrator may, so the app lets macOS ask for the password, in the dialog of macOS. The app never sees it. That happens only if the service is not loaded, which after a normal start of the Mac it always is.

Then the window tries for 15 seconds before it says that something is wrong. If the service is not installed at all, it says that, and which installer to open.

### Two spaces

You join a second space while the first one is in use. The service keeps the old one until the new one has let you in, and the window shows both: "Connected" above, "Next: ..." below. Whoever does this over remote desktop does not lose the connection because an admin is asleep. One click goes back, now or in a month.

### What if a device has an evil name?

Names come from other people. Somebody calls their laptop `<img src=x onerror=...>`, which in a web page would run a program. Three things are in the way:

1. **The service and the server** only accept lowercase letters, digits and hyphens.
2. **The page never makes HTML from text.** Every name is put in as text, so you would see exactly these characters.
3. **The web view may run nothing but our own files.** It has a list of what is allowed, and there is no network on it. On Windows it also refuses to turn any text into HTML.

The page cannot open another page, a second window, a download or an address on the internet.

### What does an installer do?

Whoever has an old version keeps their place in the network:

```text
  new programs in place  ->  stop the old one  ->  read its line and name  ->  start the service
                                                                                    |
              put everything back, and start the old one  <-- no --  does it answer?
                                                                                    | yes
                                                                       delete the old one
```

The old one goes only after the new one has answered. The keys of this computer are never touched.

## 3. What did we choose, and what did we reject?

| Question | Chosen | Rejected |
|---|---|---|
| Who holds the connection | A service, and the app only looks | The app: no connection before the login, and a window with administrator rights |
| What draws the window | The web view of the system: about 2 MB, and all Chinese characters | Electron: over 100 MB. A native app for each system: everything twice |
| Where the words are | In the page, in both languages. The service sends kinds such as `bad_key` | Sentences from the service: they would be in one language |
| How the page is built | Files that the web view takes as they are, inside the program | A framework with a build step |
| Drawing it each second | The page changes only what is different, and buttons stay the same ones | Drawing everything anew: a click between two drawings is lost, and half a key too |
| Removing a space | A question, whose easy answer is "Cancel" | A button that does it at once |

[Decision 0015](../../records/decisions/0015-service-and-app.md) has the reasons for the large ones.

**The program is called `meshnet-app`, not `MeshNet`.** For Windows and macOS, `MeshNet` and `meshnet` are the same name in one folder. One would have overwritten the other. People see "MeshNet" everywhere: in the start menu, the title and the task manager.

## 4. Try it yourself

**The window with a service that is only played.** It goes through every state, on Windows or macOS. No window appears on your screen. It needs one to two minutes:

```sh
MESHNET_PICTURES="$PWD/target/pictures" cargo test -p meshnet-desktop --test window
```

On Windows, use `bash`. You should see nine lines that begin with `ok`:

```text
ok  joining, 10.0 s
...
    the window answered within 2 ms
ok  a service that is slow or gone, 24.7 s
```

On Windows, `target/pictures` then has a picture of each state in both languages. With `MESHNET_DARK=1` they are dark. macOS gives pictures only to programs that may record the screen.

**The app with a real service, without installing anything.** On Windows, in `bash`:

```sh
cargo build -p meshnet-agent -p meshnet-desktop
./target/debug/meshnet-agent service target/desk --probe \
  --socket '\\.\pipe\mn-status' --commands '\\.\pipe\mn-control'
```

`--probe` means no network card, so no special rights are needed. In a second terminal:

```sh
./target/debug/meshnet-app --commands '\\.\pipe\mn-control'
```

The window asks for a key. Take one from a [server on your own computer](12-spaces.md). On macOS and Linux a place is a path, such as `/tmp/mn-control`. Close the window: the service goes on. End it with Ctrl-C and delete `target/desk`.

**From a key to a ping, by a program:** [`desktop-app.mjs`](../../tests/e2e/README.md#the-app-with-the-real-service).

**The installers**, see [packaging](../../packaging/README.md).

## 5. What works, what doesn't, what is unproven

**Works:**

| Claim | How it was tested |
|---|---|
| Every phase in both languages, with what it means and the right buttons | Test in the real web view of Windows 11 and macOS 26.2, with a played service. On Windows we also looked at a picture of each |
| A key pasted into the window connects this computer, a second space waits beside the first, one click cancels or switches, pause, a removal by the admin, leaving | Test with the real app, service, server and relay on one Windows computer, in probe mode |
| The window finds the service when it starts later, and gets over a restart of it | The same tests |
| The window answers within 10 ms while the service needs 9 seconds | Test, on both systems |
| It asks about once a second, and not at all while minimized | Test, on both systems |
| Names and explanations from an attacker run nothing, and the page reaches no other page, window or network | Test, on both systems. A name as HTML becomes text; scripts that the test adds itself are refused |
| Half a key stays in its field while the window looks again, and a wrong one can be repaired | Test, on both systems |
| A second start brings the first window back, also if it was minimized | On Windows by hand, and in the installer's test. On macOS a second `open` started no second copy |
| The app says that the service is not installed | On a real Windows computer without it |
| Installing, upgrading with an open window, going back after a failure, and removing with and without the keys, on Windows | Test with the real installer and a played `meshnet-agent`, in a folder of its own and without administrator rights |
| `PATH` keeps every other entry exactly as it was, also names such as `%SystemRoot%`, empty entries and quotes, and one that cannot be read is left alone | The same test |
| The same steps on macOS, and that folders of somebody else and links are refused | Test with the real scripts and a played launchd, in another folder and without root |
| All of that with real rights: from version 0.1.0 to this one as the same device, two kinds of upgrades that fail and leave the old version running, removing with and without the keys | [trial](../../tests/install/README.md) on GitHub: Windows Server 2022 and 2025, macOS 15 and 26, each with a real card, service and server |
| The installed window says that this computer is connected. On Windows an ordinary user pauses and resumes with it, and it starts the service that was stopped. On macOS it lets the system ask for the password | The same, with pictures. Nobody typed the password |

**Not safe:**

- **The installers are not signed by a known publisher.** Windows says "unknown publisher", and macOS refuses at first. You cannot tell ours from a false one by that. Take them only from the page of your own server.
- **Any program that you run can do what the window does**: join a space, leave one, pause. It is a program of the person at the computer, and those may do that. [Decision 0015](../../records/decisions/0015-service-and-app.md#what-this-does-not-solve) says what follows from it.

**Does not work yet:**

- **No icon beside the clock.** Whoever wants to know how things are opens the window.
- **No update by itself**, and no hint that there is a new version.
- **Explanations from the service are in English**, also in the Chinese window. The window says first in its own words what the state means.
- **Networks behind [gateways](07-subnet-gateway.md)** are not shown. `meshnet status` does.
- **Windows on ARM and Macs with Intel** are not supported by the installers.
- **Windows 10 may lack the web view.** The app then says so, with an address where to find it.
- **On macOS, removing it takes a command**, see [packaging](../../packaging/README.md).

**Unproven:**

- **The installers on Windows 10 and 11**, and opened with a double click: their pages, the warnings, and the window that opens at the end.
- The password dialog of the app on macOS, after somebody has typed the password.
- **The "Copy" buttons.** A test would overwrite what you have copied yourself, so nobody has pressed them yet.
- Other versions of Windows and macOS than those above.
- Screen readers.

## 6. Where is the code?

In reading order:

1. [`app.js`](../../apps/desktop/page/app.js): the page. **Start with `stateScreen` and `explanation`**: they say what each phase looks like. Then `update`, which keeps buttons where they are.
2. [`words.js`](../../apps/desktop/page/words.js): every text in both languages.
3. [`page.rs`](../../apps/desktop/src/page.rs): everything the page can load and ask for. It fits on one screen.
4. [`window.rs`](../../apps/desktop/src/window.rs): the window around it, and what it forbids.
5. [`windows.rs`](../../apps/desktop/src/windows.rs) and [`macos.rs`](../../apps/desktop/src/macos.rs): starting the service on each system.
6. [`states.rs`](../../apps/desktop/tests/window/states.rs) of the tests: read `attacker`.
7. [`meshnet.iss`](../../packaging/windows/meshnet.iss) and [`postinstall`](../../packaging/macos/scripts/postinstall): the installers, with their way back.

## 7. Words to know

| Word | Meaning |
|---|---|
| **Service** | A program that the computer starts by itself and that has no window. On macOS it is called a daemon |
| **Web view** | The part of the system that draws web pages, for use inside other programs. WebView2 on Windows, WKWebView on macOS |
| **Content security policy** | The list that says what a page may load and run |
| **Named pipe, Unix socket** | A connection between two programs on the same computer |
| **PATH** | The list of folders where a terminal looks for a command |
| **Signed installer** | One with a certificate that says who made it, which that publisher pays for |
| **Fingerprint** | A short code that is different for every device. If both sides see the same one, nobody stands in between |
