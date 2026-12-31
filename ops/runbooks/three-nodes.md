# Windows、Linux 和 Mac 加入同一网络

适用于本次试验包。使用自有 VPS 的公网 IPv4、独立控制端、固定中继和三台设备。每个控制端目录对应一个网络。先用临时测试网络，勿承载敏感业务。程序未经过安全审计。

## 1. 准备文件与端口

| 位置 | 使用的目录 | 要求 |
|---|---|---|
| Windows x64 | `windows-x64` | PowerShell。原生模式还需管理员终端及放在 exe 旁的可信 x64 Wintun DLL |
| Linux x64 | `linux-x64` | 本次使用 Ubuntu 24.04 的 WSL2。原生模式需可用的 `/dev/net/tun` 和网卡管理权限 |
| Mac Apple Silicon | `macos-arm64` | 原生模式需有权创建和配置 `utun90`。本次只验证了探测模式 |
| VPS | `linux-x64` | Python 3.10+ 和非特权账户。测试时使用 Ubuntu 24.04 |

在每台机器各自的目录中执行。解压后 Linux 和 Mac 可能需要 `chmod +x meshnet-agent`。VPS 还需 `chmod +x meshnet-control meshnet-relay`。不要把自己的设备密钥、控制端目录或令牌复制给其他设备。Windows 应选只有本人和管理员能访问的目录。

下文用 TCP 28443 提供 HTTPS 控制服务，TCP 28080 提供 TLS 中继，UDP 23478 提供 STUN。确认 VPS 这些端口空闲、三台设备可达，并将外部访问限制在测试所需范围。中继按设备对白名单转发。STUN 不查白名单。现有网站可继续使用 443。

## 2. 管理员建网

在 VPS 上用同一普通账户操作。在每个管理终端先进入 `linux-x64`，设置以下变量。

```sh
umask 077
export MESHNET_CONTROL=./meshnet-control
export MESHNET_ADMIN_ADDRESS=127.0.0.1:28443
```

选择与三台机器现有路由都不重叠的私有网段。下面的初始化每个新网络只做一次。

```sh
python3 mesh_admin.py control init trio 10.214.87.0/24
./meshnet-relay new-certificate relay
```

管理令牌保存在 `control/admin.token`。保留完整的 `control` 和 `relay` 目录，限制读取权限。管理脚本会在发出令牌前核对本机 `control/tls.crt`。中继命令单独打印的 `tls = [...]` 是公开信息。

编辑新生成的 `control/control.toml`。把两处 `VPS_IP` 换为同一个实际公网 IPv4，将 `sha256:...` 换为上一步中继打印的完整指纹。中继名字要和第 4 步相同。

```toml
listen = "0.0.0.0:28443"
lease_minutes = 5
stun_server = "VPS_IP:23478"
relay = { address = "VPS_IP:28080", name = "mesh.example.org", tls = ["sha256:..."] }
```

在第一个终端运行 `./meshnet-control run control` 并保持前台运行。复制 `devices join with` 后面的完整 HTTPS 行。若出现 `<address of this computer>`，只把这段替换为 VPS 公网 IPv4。保留端口、井号、服务端公钥和证书指纹。通过可信渠道发给设备所有者。此行使用控制端自己的证书。

## 3. 三台设备各自申请加入

每台新设备只需生成一次密钥。已有 `node` 目录就复用。保存输出中 `path_id` 的 64 位十六进制值，交给中继管理员。勿发送 `path.key` 或 `tunnel.key` 文件。

Windows PowerShell

```powershell
$join = '替换为完整的 HTTPS 行'
.\meshnet-agent.exe keygen node
.\meshnet-agent.exe join node $join windows
```

Linux 和 Mac 分别执行，Mac 把 `name=linux` 改为 `name=mac`。

```sh
join='替换为完整的 HTTPS 行'
name=linux
./meshnet-agent keygen node
./meshnet-agent join node "$join" "$name"
```

首次显示本机指纹、设备编号和 `pending`，退出码为 3。管理员须分别和这三台机器屏幕上的指纹核对。重复申请不会新增设备。

## 4. 审批、授权和启动中继

在 VPS 的第二个终端设置第 2 步的环境变量，执行 `python3 mesh_admin.py control list`。用实际编号和各设备显示的指纹替换示例参数。只批准核对一致的设备。

```sh
python3 mesh_admin.py control approve 1 WINDOWS_FP
python3 mesh_admin.py control approve 2 MAC_FP
python3 mesh_admin.py control approve 3 LINUX_FP
python3 mesh_admin.py control allow-ping 1 2 3
```

最后一条命令建立六条单向 ping 规则，重复运行复用已有规则。记下输出的规则编号。这里只允许 ICMP Echo。SSH、文件共享等还需要相应的访问规则。

把以下三个变量换成第 3 步收到的公开 `path_id`。保持中继前台运行。

```sh
w='WINDOWS_PATH_ID'
m='MAC_PATH_ID'
l='LINUX_PATH_ID'
./meshnet-relay --tls relay --listen 0.0.0.0:28080 --stun 0.0.0.0:23478 --name mesh.example.org --allow "$w:$m" --allow "$w:$l" --allow "$m:$l"
```

## 5. 建立连接

在设备各自的终端用相同参数重跑 `join` 可检查审批和地址。看到 `verified snapshot` 只表示预览成功。接下来使用 `connect`，保留前台进程。

| 机器 | 本次试验的启动命令 |
|---|---|
| Windows | ` .\meshnet-agent.exe connect node $join windows --probe ` |
| Mac | `./meshnet-agent connect node "$join" mac --probe` |
| Linux 在有权限的终端 | `./meshnet-agent connect node "$join" linux` |

带 `--probe` 时，Agent 自动发出、接收并检查加密的虚拟 ping。Windows 和 Mac 应各自看到来自另外两个虚拟地址的 `ping reply from`。该模式不创建系统网卡，系统里的其他程序无法经此模式访问对端。

在 Linux 第二个终端，用实际获批地址执行以下命令。

```sh
ping -I meshnet0 -c 4 -W 1 10.214.87.2
ping -I meshnet0 -c 4 -W 1 10.214.87.3
```

等到 `encrypted session ready` 后再统计。日志中的 `path is direct` 指当前经 UDP 直连，`path is relay` 指经 VPS。更新规则时会重新握手，可能短暂丢包。

如需系统网卡，停止探测进程，在有网卡管理权限的终端去掉 `--probe`。Windows 还需可信的 Wintun。Mac 可在设备所有者认可后从本机执行 `sudo ./meshnet-agent connect node "$join" mac`。本次两台设备的原生模式均未验收。关闭程序后系统恢复普通路由，先停止依赖虚拟地址的应用。

## 6. 撤权和停止

在新的管理终端设置第 2 步的环境变量。只在一次性测试网络上做移除试验。

* `python3 mesh_admin.py control remove-rule 6` 删除指定规则。核实编号对应的方向。其余方向仍应连通。再次执行 `allow-ping` 可以补回。
* `python3 mesh_admin.py control remove 2` 移除指定设备。它在下次同步收到 403 后退出，该身份不能再加入。其他成员会同步更新。中继白名单仍需人工更新并重启中继。
* 用 Ctrl-C 结束设备、中继和控制端。确认临时端口、Linux 网卡和路由已释放。程序不会自动安装后台服务。

本次连接使用直接访问 VPS 的 IP 和证书指纹。域名用作中继逻辑名称。已有 HTTPS 网站、DNS 和反向代理均未变更。试验环境已撤除，重新运行请从第 1 步开始，不复用旧证书或临时地址。
