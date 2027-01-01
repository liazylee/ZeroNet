# 0015: A service that is always there, and an app to look at it

**Status:** accepted, 2026-12-31. **Feature:** `apps/agent`, `apps/cli`, `apps/desktop`, `crates/telemetry`, `packaging`

## Question
The agent got its join line on its command line, from the installer. To join, leave or change a network, somebody had to run an installer again as administrator. The agent should start with the computer, without a window. An app that is opened separately should show how it is, join a space by its key, and start the service if it does not run. On Linux, commands do the same.

## Compared

| Who holds the connection | For | Against |
|---|---|---|
| **A service that runs without a space too, and takes commands** | The connection does not depend on a window or a login. The app needs no special rights | The agent now reads something from other programs, so there is something to attack |
| The app connects | One program | No connection before the login, and administrator rights for a window |
| The app writes a file, and the service follows it | No conversation | No answer: what was wrong with the key? |

| Who may give commands | For | Against |
|---|---|---|
| **Whoever sits at the computer** (Windows, macOS); only root on Linux | Like choosing a Wi-Fi: no password for each step | A program of that person can move the computer into another space |
| Administrators only | Nothing changes without a password | A password to join, leave or pause |

| What draws the window | For | Against |
|---|---|---|
| **The web view of the system** (`wry`: WebView2, WKWebView) | Chinese and all other scripts, small, looks like the admin's page, one program for both systems | An old Windows 10 may lack WebView2 |
| egui | No web view | Brings no Chinese font, and looks foreign on both systems |
| A native app for each system | Fits best | The same thing written twice, in two more languages |
| Electron | Known to many | Over 100 MB for one window |

## Decision
The options in bold.

- **`meshnet-agent service <folder>`** runs until it is stopped. The folder has the device's two keys in `node`, as before, and `spaces.json` with the key of each space that somebody has joined, and which one is in use. Only administrators and the system can read it.
- **One space at a time, and the old one stays until the new one lets us in.** Whoever pastes a key over remote desktop must not lose the connection because the new admin is asleep. Spaces from before stay in the list, one click away.
- **Two doors.** The status document stays where it was, for reading only. Commands have a place of their own, described in [the contract](../../contracts/local-ipc/README.md#commands).
- **The service checks who asks**, not the app. Windows: the pipe itself admits administrators, the system, and people logged in at the computer. Unix: the system says which user is at the other end.
- **A pause lasts until somebody resumes, or the service starts again.** After a restart of the computer it always connects. A computer that is silently offline for weeks is worse. On Windows, "Shut down" only puts services to sleep, so a pause may survive that. The texts say so.
- **The card goes only with a pause, with leaving, and at the end.** While the device is refused or cut off, the card stays and swallows what programs send, or that would leave unencrypted by the ordinary way.
- **A new version changes the engine in place** if only peers and rules differ, with `Engine::apply`, as the config file's watcher does. So a new member interrupts nobody. If that fails, the session ends as before, and no old right survives.
- **A refusal does not end the service.** Every minute it registers again, because the admin may change their mind. A new address then means a new card, not the end of the program.
- **Windows: a real service** in place of the scheduled task. People logged in may start it, not stop it. So the app can start it without a question from Windows. Whoever starts a service can give it arguments: it ignores them, and takes its folder only from its own registration. It says "running" only when both places answer. It keeps a log file with a limit.
- **The pipe for commands lets people logged in read and write, and nothing else** (`0x12019B`). Ordinary "write" includes making another end of the pipe, and then a program could answer in the place of the service and collect keys.
- **Windows firewall: the service lets in everything from the virtual network to our own virtual address**, when it makes the card, and takes that back with the card. Windows does not take a packet for that address on another card. The agent has already refused what no rule allows. Before, only ping came through, and an admin's rule for remote desktop did nothing until somebody opened a port by hand on that computer.
- **Installers that are opened with a double click**: `MeshNet-Setup.exe` (Inno Setup) and `MeshNet.pkg`. On Linux the script, with a key as its only argument.
- **Whoever has the old version keeps their place.** Each installer stops the old task, daemon or unit, reads its join line and name, writes them into `spaces.json` (`meshnet-agent adopt`), leaves `node` where it is, starts the service, and asks it. Only then does it delete the old one. If something fails before that, it starts the old one again.
- **The keys of a device stay** when it leaves a space or the program is removed.

## What this does not solve
- The programs are not signed by a known publisher. Windows and macOS warn before they start a downloaded installer.
- **Whoever runs a space decides what its members may reach on your computer.** Join only spaces of people you trust. Taken together with the two decisions above: any program of a person who is logged in can put a Windows computer into a space whose admin then reaches everything that listens there, also after a restart. Before, that needed an administrator. Such a program could already do the same for as long as it runs, by connecting outwards.
- Leaving does not tell the server. The admin still sees the device until they remove it.
