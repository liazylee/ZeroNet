# 三台设备组网：一台服务器，Windows、Linux、Mac 加入

管理员在一台公网服务器上建网，在网页里批准和授权，每台设备只用一行命令加入。原理见功能说明（英文）：[加入网络](../../docs/features/10-managed-connections.md)、[管理页面](../../docs/features/11-admin-page.md)，实测结果见[验收记录](../../records/acceptance/managed-trio.md)。

**使用前须知**

- 程序未经安全审计，不要用来保护重要数据。
- 三个系统的安装脚本都实际运行过，但**重启电脑后能否自动连接还没有试过**。遇到问题先用第 4 节的前台方式。
- **用 WSL2 当 Linux 设备时，保持一个 WSL 窗口打开。** 没有会话时 Windows 会关掉整个 WSL 系统，这台设备也随之离线。
- 三台已同时使用系统网卡互通。要让别人 ping 通 Windows，需要安装脚本添加的防火墙规则，见第 5 节。
- 目前只在同一个家庭网络里试过，不同网络之间能否直连还不清楚。不能直连时会走中继。
- 服务器这套文件已在一台 VPS 上运行过。第 1 节的命令按这些文件整理，没有逐条照抄重跑。

文中 `mesh.example.org` 换成自己的域名，`VPS_IP` 换成服务器公网 IPv4，`10.214.87.0/24` 换成一个与所有设备现有网络都不重叠的私有网段。

## 1. 准备服务器

需要 Linux、systemd、nginx、Python 3.10 以上，以及指向该服务器的域名。以下命令都以 root 在仓库目录执行。

| 端口 | 用途 | 外部可达 |
|---|---|---|
| TCP 443 | nginx，只转发设备用的两个页面 | 是，可经 Cloudflare 等代理 |
| TCP 80 | 签发证书，其余跳转到 443 | 是 |
| TCP 28080 | 中继，TLS，设备核对证书指纹 | 是，直连 `VPS_IP` |
| UDP 23478 | STUN | 是，直连 `VPS_IP` |
| TCP 8070 | 控制端，只监听 127.0.0.1 | **否** |

中继和 STUN 不是 HTTP，Cloudflare 这类网站代理不会转发，所以设备直接访问服务器 IP。同一网络的成员都会知道这个 IP。

### 1.1 程序、账户和网络

```sh
cargo build --release --locked -p meshnet-control -p meshnet-relay

useradd --system --user-group --home-dir /var/lib/meshnet --shell /usr/sbin/nologin meshnet
useradd --system --user-group --home-dir /var/lib/meshnet-relay --shell /usr/sbin/nologin meshnet-relay
install -d -o meshnet -g meshnet -m 700 /var/lib/meshnet
install -d -o meshnet-relay -g meshnet-relay -m 700 /var/lib/meshnet-relay
install -d /opt/meshnet
install -m 755 target/release/meshnet-control target/release/meshnet-relay /opt/meshnet/
install -m 644 ops/mesh_admin.py /opt/meshnet/
install -m 755 deploy/single-vps/meshnet-admin /usr/local/sbin/
install -m 644 deploy/single-vps/meshnet-control.service deploy/single-vps/meshnet-relay.service /etc/systemd/system/
systemctl daemon-reload

meshnet-admin init home 10.214.87.0/24
```

中继和控制端各用一个账户：直接面对公网的中继即使被攻破，也读不到管理令牌。

`init` 只做一次，建立第一个网络。以后的网络可以在网页里创建。网段都不能再改。管理令牌存在 `/var/lib/meshnet/control/admin.token`，不要外传。

### 1.2 告诉设备服务器和中继在哪里

先生成中继证书，再把它的指纹写进控制端设置。`name` 必须是 `meshnet-relay`，与 `meshnet-relay.service` 一致。`join` 是设备访问控制端的域名，网页用它生成加入行。`relay_pairs` 是控制端写给中继的设备对名单，规则一变就更新，中继不用重启。

```sh
tls=$(runuser -u meshnet-relay -- /opt/meshnet/meshnet-relay new-certificate /var/lib/meshnet-relay/tls)
cat >> /var/lib/meshnet/control/control.toml <<END
join = { address = "mesh.example.org:443", tls = "public-ca" }
relay_pairs = "/run/meshnet-pairs/pairs"
stun_server = "VPS_IP:23478"
relay = { address = "VPS_IP:28080", name = "meshnet-relay", $tls }
END
systemctl enable --now meshnet-control meshnet-relay
systemctl status meshnet-control meshnet-relay
```

同一文件里的 `lease_minutes` 是租约，默认 1440 分钟。设备与控制端失联超过这个时间就停止通信。反过来，被移除的设备最多还能在这段时间里访问同样失联的设备。最小 5 分钟。改完执行 `systemctl restart meshnet-control`，几秒的重启不影响已连接的设备。

### 1.3 nginx

控制端第一次启动后才有 `tls.crt`，所以这一步放在后面。

```sh
domain=mesh.example.org
install -m 644 deploy/single-vps/nginx-upstream.conf /etc/nginx/snippets/meshnet-control.conf
sed "s/mesh\.example\.org/$domain/g" deploy/single-vps/nginx.conf > /etc/nginx/sites-available/$domain
```

站点文件引用 `/etc/letsencrypt/live/<域名>/` 下的证书，没有证书时 nginx 不接受它。先按这台服务器已有的方式签发。若没有现成方式，可先只启用文件里 80 端口那一段，用 `certbot certonly --webroot -w /var/www/<域名> -d <域名>` 签发，再启用整份文件。然后：

```sh
ln -s /etc/nginx/sites-available/$domain /etc/nginx/sites-enabled/
nginx -t && systemctl reload nginx
```

> **注意**　nginx 会读取 `/var/lib/meshnet/control/tls.crt`。站点启用期间如果删掉这个目录，下一次 nginx 重新加载会失败，**影响这台服务器上的所有网站**。先停用站点，再删目录，见第 6 节。

若域名经过 Cloudflare 等代理，请让 `/v1/device/` 不受人机验证和防火墙规则影响。设备把代理的拦截当作控制端失联，拦截时间超过租约，通信就会停止。

### 1.4 检查

在服务器以外的电脑上检查。应依次得到 `MeshNet control server`、`404`、连接失败：

```sh
curl https://mesh.example.org/
curl -s -o /dev/null -w '%{http_code}\n' https://mesh.example.org/v1/admin/devices
curl -m 5 https://VPS_IP:8070/
```

### 1.5 打开管理页面

页面只监听服务器自己的 `127.0.0.1:8071`，没有对公网开放。在自己的电脑上开一条 SSH 隧道，保持窗口打开：

```sh
ssh -L 8071:127.0.0.1:8071 root@VPS_IP
```

浏览器打开 `http://localhost:8071`，输入管理令牌。令牌不会离开这个页面，关闭或刷新后要重新输入：

```sh
ssh root@VPS_IP cat /var/lib/meshnet/control/admin.token
```

`init` 建立的网络已经在里面。点“新建网络”可以再建，填名称和一个所有设备都没有在用的私有网段。每个网络有自己的加入行、设备和规则，互不相通。一台设备同一时间只能在一个网络里。

在“添加设备”里复制命令或加入行，发给设备使用者。加入行不是密码，拿到的人只能申请，仍需批准。但要走可信渠道：行被人换掉，设备就会加入别人的网络。

### 1.6 从没有管理页面的旧版本升级

先备份 `/opt/meshnet`、`/var/lib/meshnet` 和两个 unit 文件。重新安装 1.1 里的程序、`meshnet-admin` 和 unit 文件，在 `control.toml` 里补上 1.2 的 `join`、`relay_pairs` 两行和下面一行，然后重启。设备端不用改动。

```sh
echo 'admin_listen = "127.0.0.1:8071"' >> /var/lib/meshnet/control/control.toml
systemctl daemon-reload
systemctl restart meshnet-control meshnet-relay
rm -r /etc/meshnet
```

`/etc/meshnet` 只有旧版的中继名单，已经不用。退回旧版本时要同时恢复旧的 `control.toml`，旧程序不认识新加的几行。

## 2. 每台设备加入

解开对应系统的安装包，在它的目录里运行**一行命令**。脚本安装后台服务，开机自动连接，意外退出后会重启。加入行必须加单引号。最后的名称可以省略，默认取电脑名，只能用小写字母、数字和连字符。安装包里有安装脚本、`meshnet-agent` 和 `meshnet`，Windows 还需要 [wintun.net](https://www.wintun.net) 的 x64 `wintun.dll`。

| 系统 | 命令 |
|---|---|
| Windows，管理员 PowerShell | `.\install.ps1 -Join '加入行' -Name windows` |
| Linux | `sudo ./install.sh '加入行' linux` |
| macOS | `sudo ./install.sh '加入行' mac` |

脚本最后显示**指纹**，把它告诉管理员。批准后设备自动连接，不需要重跑。之后也能在日志里找到 `device fingerprint`：

| 系统 | 看日志 | 密钥和设置 |
|---|---|---|
| Windows，计划任务 `MeshNet` | `Get-Content C:\ProgramData\MeshNet\agent.log -Tail 20` | `C:\ProgramData\MeshNet\node`，程序在 `C:\Program Files\MeshNet` |
| Linux，服务 `meshnet-agent` | `journalctl -u meshnet-agent -n 20` | `/var/lib/meshnet-agent/node`，`/etc/meshnet-agent.env` |
| macOS，LaunchDaemon `net.meshnet.agent` | `sudo tail -n 20 /Library/Logs/MeshNet/agent.log` | `/Library/Application Support/MeshNet` |

`node` 目录里的两个密钥就是设备的身份。不要复制到别的设备，也不要发给任何人。

Windows 安装脚本还会加一条防火墙规则 `MeshNet ping`，只允许虚拟网段 ping 本机。它要等连接成功才知道网段，所以如果批准得晚，脚本会提示再运行一次。其他服务仍受各系统自己的防火墙限制。

## 3. 批准和授权

**在管理页面里**，新设备出现在“等待批准”。**逐台核对指纹**，要和那台设备自己屏幕或日志上显示的完全一致，不一致就不要批准。一致时点“指纹一致，批准”。勾选“同时允许它与所有成员互相 ping”后，三台都批准完就能互相 ping，不用另加规则。没有规则时，成员之间什么都不能访问。

其他访问在“访问规则”里添加：从哪台、访问哪台、什么服务，例如 `tcp` 端口 `22`。回应不需要单独的规则。

**也可以用命令行**，在服务器上以 root 执行。设备编号和规则编号以命令输出为准。

```sh
meshnet-admin list
```

```text
ID NAME STATE FINGERPRINT ADDRESS
1 windows pending 8128-c9aa-e0c9-08d7-f006 -
```

```sh
meshnet-admin approve 1 8128-c9aa-e0c9-08d7-f006
```

三台都批准后，允许它们互相 ping：

```sh
meshnet-admin allow-ping 1 2 3
```

| 命令 | 作用 |
|---|---|
| `meshnet-admin networks` | 所有网络和各自的加入行 |
| `meshnet-admin add-network 名称 网段` | 再建一个网络 |
| `meshnet-admin --network 名称 list` | `--network` 放在命令前面，表示哪个网络。省略时是第一个网络，下面各条也一样 |
| `meshnet-admin list` | 所有设备、状态、指纹、虚拟地址 |
| `meshnet-admin approve 编号 指纹` | 批准设备并分配地址 |
| `meshnet-admin allow-ping 1 2 3` | 列出的设备两两互相 ping，每个方向一条规则 |
| `meshnet-admin allow 2 3 tcp/22` | 设备 2 可访问设备 3 的 TCP 22，**只有这个方向**。也可写 `udp/5000-5010`、`tcp`、`udp`、`ping` |
| `meshnet-admin rules` | 所有规则及编号 |
| `meshnet-admin remove-rule 编号` | 删除一条规则 |
| `meshnet-admin remove 编号` | 移除设备并删除它的所有规则。它仍可能继续申请，只有再次 `approve` 才能回来，届时地址会变，规则要重新添加 |

设备约五秒内收到变化。只有与某台设备有关的变化，例如它的规则或对端变了，才会让**这台设备**重建所有加密会话，可能丢几秒的包，正在进行的下载可能中断。其他设备不受影响。中继约一秒后换用新的设备对名单，不重启，其他设备对的连接不中断。

### 检查是否连通

日志依次出现 `is approved`、`using signed snapshot`、`encrypted session ready`。`path is direct` 是直连，`path is relay` 是经服务器中继。然后 ping 对方的虚拟地址：

```sh
ping 10.214.87.3
```

还可以用 `meshnet status`、`meshnet peers`、`meshnet diagnose` 查看本机 Agent。Windows 上写 `& 'C:\Program Files\MeshNet\meshnet.exe' status`。

## 4. 不安装，先在前台试

在终端里运行，按 Ctrl-C 停止，不改动开机启动。第一次运行会在 `node` 目录生成密钥。

```powershell
.\meshnet-agent.exe connect node '加入行' windows
```

```sh
sudo ./meshnet-agent connect node '加入行' linux
```

- 创建网卡需要管理员权限。Windows 还需要 `wintun.dll` 在 exe 旁边。
- **没有管理员权限**时在末尾加 `--probe`。Agent 自己收发加密的 ping，日志出现 `ping reply from`。系统里的其他程序不能使用这个网络。
- `join` 代替 `connect` 只申请和预览，不连接。退出码 3 表示仍在等待批准。它要求先用 `meshnet-agent keygen node` 生成密钥。
- 前台和已安装的服务不要同时运行，两者会争用同一块网卡。

## 5. 出问题时

| 看到 | 含义和处理 |
|---|---|
| `is pending` | 等管理员批准，不用重跑 |
| `cannot sign in yet, trying again` | 还连不上控制端，会一直重试。检查网络、域名和 nginx |
| `no valid answer from the control server` | 控制端暂时不可用。**现有连接继续**，直到租约结束 |
| `the lease ended. Nothing passes` | 失联超过租约，通信已停。网卡保留，控制端恢复后自动继续。此时 `meshnet status` 会说没有运行 |
| `HTTP 403 Forbidden (removed)`、`is removed` 或 `is rejected` | 已被移除或拒绝，Agent 退出。要恢复，请管理员核对指纹后再次 `approve`，前台运行的需重新启动 |
| `HTTP 403 Forbidden (unexpected_response)` | 403 不是控制端发的，多半来自前面的代理。Agent 会继续重试，租约内通信不断。检查代理的防护规则 |
| `HTTP 409 Conflict (other_tunnel_key)` | `node` 里的两个密钥不是原来的一对。恢复原文件，或换新目录重新申请 |
| 批准时出现 `HTTP 409 (name_taken)` | 已有同名成员。先移除旧设备，或让新设备换一个密钥目录和名称重新申请 |
| `relay: still not connected` | 检查 `VPS_IP`、TCP 28080 和 `control.toml` 里的证书指纹。中继只接受名单里的设备，名单在 `/run/meshnet-pairs/pairs` |
| 管理页面说“不认识这个令牌” | 令牌填错了或已更换。也可能是控制端停着，别的程序占用了 8071 端口。令牌没有发出 |
| 日志里有 `one network is left out` | `networks` 目录里有损坏或多余的文件，只影响那一个网络。日志里写明是哪个文件 |
| 管理页面打不开 | SSH 隧道断了，或 `control.toml` 里没有 `admin_listen` |
| 有会话但访问不了 | 缺规则，方向反了，或对方系统防火墙拦截 |
| Windows 能 ping 别人，别人 ping 不到 Windows | 多半是 Windows 防火墙拦截。安装脚本会添加规则 `MeshNet ping`，有了它就能 ping 通；前台运行时没有这条规则 |

Agent 退出后网卡消失，发往虚拟网段的包会走普通路由，**没有加密**。先停止依赖虚拟地址的程序，再停 Agent。

## 6. 卸载和拆除

设备上卸载。密钥会保留，再次安装仍是同一台设备。不再使用时，请管理员执行 `meshnet-admin remove`。

```powershell
.\install.ps1 -Uninstall
```

```sh
sudo ./install.sh --uninstall
```

拆除服务器时**顺序不能变**，最后一步删除整个网络且无法恢复：

```sh
rm /etc/nginx/sites-enabled/mesh.example.org
nginx -t && systemctl reload nginx
systemctl disable --now meshnet-control meshnet-relay
rm -r /var/lib/meshnet
```
