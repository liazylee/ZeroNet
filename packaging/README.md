# Installers

| System | File | Made with | Tried with |
|---|---|---|---|
| Windows 10 and 11, x64 | `MeshNet-Setup.exe` | [`windows/build.ps1`](windows/build.ps1) | [`windows/test.ps1`](windows/test.ps1) |
| macOS 13 or later, Apple Silicon | `MeshNet.pkg` | [`macos/build.sh`](macos/build.sh), on a Mac | [`macos/test.sh`](macos/test.sh), on a Mac |
| Linux, x64 and ARM64, any distribution with systemd, OpenRC or procd | `meshnet-linux-x64.tar.gz`, `meshnet-linux-arm64.tar.gz` | [`linux/build.sh`](linux/build.sh) | [`linux/test.sh`](linux/test.sh), and [virtual machines](../tests/platform/linux/README.md) |

Each script says at its top what it needs. The result is in `target/packages`. All of them keep the keys and spaces of a computer, take over the place of an old version, and go back to it if the new one does not answer. How people install, upgrade and remove it is in the [manual](../docs/guide/2-使用手册.md) (Chinese), what is unproven in the [limits](../docs/dev/limits.md).

**Windows**, in PowerShell, with [Inno Setup 6](https://jrsoftware.org/isinfo.php) and `wintun.dll` for amd64 from [wintun.net](https://www.wintun.net):

```powershell
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --release --locked -p meshnet-agent -p meshnet-cli -p meshnet-desktop
packaging\windows\build.ps1 -Programs target\release -Wintun C:\path\to\wintun.dll
packaging\windows\test.ps1 -App target\release\meshnet-app.exe
```

**macOS:**

```sh
export MACOSX_DEPLOYMENT_TARGET=13.0
cargo build --release --locked -p meshnet-agent -p meshnet-cli -p meshnet-desktop
packaging/macos/build.sh target/release
packaging/macos/test.sh
```

Neither test needs special rights or touches an installed MeshNet. They play the parts that would: `meshnet-agent` on Windows, `launchd` on macOS. With all rights, [another trial](../tests/install/README.md) does it for real on computers that are thrown away. [GitHub](../.github/workflows/installers.yml) runs all of them, and those for Linux, when somebody starts it by hand, and keeps the installers of each run.

**Linux:** the programs bring their own C library (musl), so the age and size of the system do not matter:

```sh
sudo apt-get install musl-tools && rustup target add x86_64-unknown-linux-musl
cargo build --release --locked --target x86_64-unknown-linux-musl -p meshnet-agent -p meshnet-cli
packaging/linux/build.sh target/x86_64-unknown-linux-musl/release
packaging/linux/test.sh
```

There is one package for each CPU, and none for a distribution. On an ARM64 computer the same lines with `aarch64` make that one. On x64 it goes like this, without a C library for ARM:

```sh
sudo apt-get install gcc-aarch64-linux-gnu && rustup target add aarch64-unknown-linux-musl
export CC_aarch64_unknown_linux_musl=aarch64-linux-gnu-gcc CFLAGS_aarch64_unknown_linux_musl=-U_FORTIFY_SOURCE
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
cargo build --release --locked --target aarch64-unknown-linux-musl -p meshnet-agent -p meshnet-cli
packaging/linux/build.sh target/aarch64-unknown-linux-musl/release
```

`install.sh` looks at what runs on the computer, not at the distribution's name:

| | systemd | OpenRC (Alpine) | procd (OpenWrt) |
|---|---|---|---|
| Programs | `/usr/local/bin` | `/usr/local/bin` | `/usr/bin` |
| Service | `/etc/systemd/system/meshnet-agent.service` | `/etc/init.d/meshnet-agent` | `/etc/init.d/meshnet-agent` |
| Keys and spaces | `/var/lib/meshnet-agent` | `/var/lib/meshnet-agent` | `/etc/meshnet-agent`, since `/var` is empty after a start |
| Log | `journalctl -u meshnet-agent` | `/var/log/meshnet-agent.log` | `logread -e meshnet-agent` |
| Besides | | loads `tun` at each start | installs `kmod-tun` if there is no `/dev/net/tun`, adds the firewall zone `meshnet` |

**Size:** `[profile.release]` in [`Cargo.toml`](../Cargo.toml) builds for size. The Linux archive went from 4.4 to 2.7 MB and the agent from 10.4 to 4.7 MB. In five rounds of `apps/agent/lab/demo.sh speed` it was not slower: about 1.4 Gbit/s by relay with both, 950 instead of 900 Mbit/s direct. Not taken: `panic = "abort"` (0.25 MB less, but one failed task would end the service) and `.xz` (1.9 MB, but small systems may not have it). Crash reports have no function names any more, only the place of the panic.

What each part of a computer gets:

| | Windows | macOS |
|---|---|---|
| App | `C:\Program Files\MeshNet\meshnet-app.exe`, "MeshNet" in the start menu | `/Applications/MeshNet.app` |
| Service and command | the same folder, which is added to `PATH` | `/Library/Application Support/MeshNet`, and the link `/usr/local/bin/meshnet` |
| Runs as | service `MeshNet` | LaunchDaemon `net.meshnet.agent` |
| Keys and spaces | `C:\ProgramData\MeshNet` | `node` and `spaces.json` in `/Library/Application Support/MeshNet` |
| Log, for administrators | `C:\ProgramData\MeshNet\agent.log` | `/Library/Logs/MeshNet/agent.log` |
| What the installer said | `%TEMP%\Setup Log*.txt` if started with `/LOG` | `/var/log/install.log`, lines with `MeshNet` |

**The licences of the libraries** that are built into our programs stand in `third-party-licenses.txt` beside them. [`licenses.py`](licenses.py) writes it, from the sources that cargo has already downloaded. If a new library comes without its licence, the script stops and says so. Put the text into [`licenses/`](licenses/) then.

`ChineseSimplified.isl` is the translation of Inno Setup by Zhenghan Yang, unchanged from its [repository](https://github.com/jrsoftware/issrc/tree/is-6_7_3/Files/Languages/Unofficial). `wintun-license.txt` is the licence that comes with `wintun.dll`. It allows passing the file on beside a program that uses it only as intended.
