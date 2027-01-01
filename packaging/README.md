# Installers

| System | File | Made with | Tried with |
|---|---|---|---|
| Windows 10 and 11, x64 | `MeshNet-Setup.exe` | [`windows/build.ps1`](windows/build.ps1) | [`windows/test.ps1`](windows/test.ps1) |
| macOS 13 or later, Apple Silicon | `MeshNet.pkg` | [`macos/build.sh`](macos/build.sh), on a Mac | [`macos/test.sh`](macos/test.sh), on a Mac |
| Linux, x64 | `meshnet-linux-x64.tar.gz` | [`linux/build.sh`](linux/build.sh) | [`linux/test.sh`](linux/test.sh) |

Each script says at its top what it needs. The result is in `target/packages`. All of them keep the keys and spaces of a computer, take over the place of an old version, and go back to it if the new one does not answer. [Feature 14](../docs/features/14-desktop-app.md) explains how, and what is unproven.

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

Neither test needs special rights or touches an installed MeshNet. They play the parts that would: `meshnet-agent` on Windows, `launchd` on macOS. With all rights, [another trial](../tests/install/README.md) does it for real on computers that are thrown away. [GitHub](../.github/workflows/installers.yml) runs all of them, and those for Linux, after each change, and keeps the installers of each run. The programs for Linux need the glibc of the computer on which they are built, or a newer one: those from GitHub need 2.39, as in Ubuntu 24.04 and Debian 13.

**Size:** `[profile.release]` in [`Cargo.toml`](../Cargo.toml) builds for size. The Linux archive went from 4.4 to 2.6 MB and the agent from 10.4 to 4.5 MB. In five rounds of `apps/agent/lab/demo.sh speed` it was not slower: about 1.4 Gbit/s by relay with both, 950 instead of 900 Mbit/s direct. Not taken: `panic = "abort"` (0.25 MB less, but one failed task would end the service) and `.xz` (1.9 MB, but small systems may not have it). Crash reports have no function names any more, only the place of the panic.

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

---

下面是给使用者的中文说明，可并入[三台设备组网](../ops/runbooks/three-nodes.md)的第 2 节和第 6 节。

## 安装和加入（Windows、macOS）

**两个安装程序还没有在 Windows 10、11 上运行过。** 每次修改后，GitHub 会在 Windows Server 2022、2025 和 macOS 15、26 的临时电脑上以管理员身份完整地安装、升级、卸载一遍，见[功能说明](../docs/features/14-desktop-app.md)第 5 节。

1. 从自己服务器的管理页面下载安装程序，双击打开。
   - **Windows**：`MeshNet-Setup.exe`。安装程序没有购买签名证书，Windows 会提示“未知发布者”。如果出现蓝色的 SmartScreen 提示，点“更多信息”，再点“仍要运行”。
   - **macOS**（Apple 芯片，13 或更高版本）：`MeshNet.pkg`。第一次会被拦下。打开“系统设置 → 隐私与安全性”，在下方找到 MeshNet，点“仍要打开”，再打开一次安装包。
2. 按提示安装，需要管理员密码。完成后 MeshNet 窗口会打开。以后在“开始”菜单或“应用程序”里找到它。
3. 把管理员给的**空间密钥**粘贴进去，点“加入”。电脑名称已经填好，可以改，只能用小写字母、数字和连字符。
4. 如果空间需要批准，窗口会显示**指纹**。把它告诉管理员，对方页面上显示的必须完全一致。批准后自动连接。

窗口可以关掉，连接不受影响。后台服务随电脑启动，不需要登录，也不需要打开窗口。

| 想做的事 | 在窗口里 |
|---|---|
| 看能不能访问某台设备 | “其他设备”里有在线状态、连接方式和快慢 |
| 复制虚拟地址 | 地址旁边的“复制” |
| 暂停 | “暂停”。电脑重启后会自动恢复连接。**正通过 MeshNet 远程操作这台电脑时不要点**，连接会断，只有坐在电脑前的人能恢复 |
| 换一个空间 | “加入另一个空间”。新空间批准之前，原来的继续使用 |
| 回到以前的空间 | 空间列表里的“切换” |
| 退出空间 | 空间列表里的“移除”。管理员那边还会显示这台设备，直到对方移除它 |

> **注意**　空间的管理员决定其中的设备可以访问这台电脑上的什么。只加入您信任的人的空间。

**从旧版本升级**：直接运行新的安装程序。它会读出旧版本的加入行和名称，设备仍在原来的网络里，不用重新批准。新服务没有应答时，旧版本会恢复运行。

**不看窗口的安装**，例如远程批量安装。Windows 在管理员终端里运行，返回 0 表示成功，10 表示服务没有装好：

```powershell
.\MeshNet-Setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=setup.log
```

```sh
sudo installer -pkg MeshNet.pkg -target /
```

之后用 `meshnet join 密钥` 加入。Windows 要重新打开终端才能找到这个命令。

| 看到 | 含义和处理 |
|---|---|
| “MeshNet 没有安装完整” | 后台服务没有装上。重新运行安装程序 |
| 安装时提示 `other users could have changed what is in C:\ProgramData\MeshNet` | 除管理员以外还有人能修改这个文件夹。不要删除它，里面有这台电脑的密钥。按提示里的命令查看并恢复权限，再安装一次 |
| “后台服务没有运行” | 正在升级时会自己恢复，否则点“启动”。macOS 会要求管理员密码。如果在“登录项与扩展”里关闭过 MeshNet，先在那里打开 |
| “密钥不完整或有误”“没有完整的密钥” | 重新复制，从第一个字符到最后一个。连同整行命令一起粘贴也可以 |
| “MeshNet 无法使用保存在这台电脑上的文件” | 保存的空间列表或密钥损坏。卸载时选择同时删除密钥和空间，重新安装后再加入 |
| “管理员没有允许这台电脑加入” | 请管理员核对指纹后重新批准，窗口会自动更新 |
| “与服务器失去联系” | 服务器太久没有响应，访问期限已过。能上网的话请告诉管理员 |
| “这台电脑上有问题，无法连接” | 多半是其他 VPN，或所在网络用了相同的地址。窗口里有具体说明 |
| Windows 提示需要 WebView2 | 较旧的 Windows 10 可能没有。按提示的网址安装，后台服务不受影响 |

## 卸载（Windows、macOS）

**Windows**：“设置 → 应用 → 已安装的应用 → MeshNet → 卸载”。会询问是否同时删除这台电脑的密钥和空间，默认保留。

**macOS**：在终端里运行。加上 `--forget` 会同时删除密钥和空间。

```sh
sudo '/Library/Application Support/MeshNet/uninstall.sh'
```

保留密钥的话，重新安装后仍是同一台设备。不再使用时，请管理员在页面里移除这台设备。

**Windows 上会留下的东西**：虚拟网卡的驱动 Wintun。别的 VPN 软件可能也在用它，所以卸载程序不动它。确定不再需要时，管理员可以用 `pnputil /enum-drivers` 找到 `wintun.inf` 对应的 `oem` 编号，再用 `pnputil /delete-driver` 删除。如果别的用户也打开过 MeshNet 窗口，他们各自的 `AppData\Local\MeshNet` 里还有几 MB 界面缓存，可以直接删除。
