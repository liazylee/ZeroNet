# The installers on a real computer

Three scripts that install, upgrade and remove MeshNet with all rights, and look from outside at what a person would rely on. **They destroy the MeshNet of the computer, with its keys**, make a user, and on Windows switch the firewall on. So they refuse to run unless `MESHNET_DISPOSABLE_COMPUTER` is `yes`. Set it only where nobody needs the computer afterwards.

[GitHub runs them](../../.github/workflows/installers.yml) on computers that it throws away, when somebody starts it by hand (Actions > installers > Run workflow). Do so before installers are given to people. The page of such a run has their words (`logs-...`) and the installers that were tried.

| File | What it is |
|---|---|
| `windows.ps1` | The trial on Windows, with Windows PowerShell 5.1 as administrator |
| `windows-user.ps1` | Its part for an ordinary user who is logged in |
| `window.mjs` | Reads the window of the app, and presses its buttons. Only on Windows |
| `macos.sh` | The trial on macOS, as the user at the screen, with `sudo` that asks nothing |
| `linux.sh` | The trial of the archive for Linux, with systemd (other systems: [`tests/platform/linux`](../platform/linux/README.md)), as an ordinary user with such a `sudo`. Not from an older version |
| `common.sh` | What the last two share |
| `server.mjs` | A control server with two spaces, a relay and other devices, on the same computer |

One of those devices is a [member without scruples](../../apps/agent/examples/visitor.rs). It has no network card and ignores the rules of the space, so what it does not reach was kept out by this computer.

Each line begins with `ok`, `WRONG` or `note`. One that is wrong does not end the trial, unless nothing after it would make sense, but it decides the result. The workflow shows how to build what they need: the programs, the installers, the package of version 0.1.0, and an installer whose `meshnet-agent` does not start.

**What they cannot show:** a restart of the computer, sleep, a download through a browser with its warnings, the pages of the installers, a password dialog that somebody answers, and Windows 10 and 11 themselves: GitHub's computers have Windows Server.
