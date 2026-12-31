# 三台设备组网：一台服务器，Windows、Linux、Mac 加入

管理员在一台公网服务器上建网，在网页里批准和授权，每台设备只用一行命令加入。原理见功能说明（英文）：[加入网络](../../docs/features/10-managed-connections.md)、[管理页面](../../docs/features/11-admin-page.md)，实测结果见[验收记录](../../records/acceptance/managed-trio.md)。

**使用前须知**

- 程序未经安全审计，不要用来保护重要数据。
- **后台服务是新的。** Linux 安装脚本在隔离的系统里用真实网卡试过，包括从旧版本升级。Windows 服务和安装还没有在真机上运行过。**重启电脑后能否自动连接也没有试过**。遇到问题先用第 4 节的前台方式。
- **用 WSL2 当 Linux 设备时，保持一个 WSL 窗口打开。** 没有会话时 Windows 会关掉整个 WSL 系统，这台设备也随之离线。
- 三台用旧版本时已同时使用系统网卡互通。要让别人访问 Windows，需要服务添加的防火墙规则，见第 2.4 节。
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

每台设备只需要管理员给的**空间密钥**，形如 `mesh.example.org/AQEBAQ...`，是一个词，不用加引号。以前的加入行（`https://...#...`）在任何要密钥的地方都能用，只是一定要管理员批准，而且要加单引号。

设备上运行一个**后台服务**，开机启动，没有加入任何空间时也在运行。加入、退出、暂停都是告诉这个服务。原理见[服务和命令](../../docs/features/13-service-and-commands.md)（英文）。

> **空间密钥是秘密。** 空间设为“有密钥即可加入”时，拿到它的人就能进来。而且空间的管理员决定成员能访问这台电脑的什么，所以**只加入信任的人的空间**。

### 2.1 Linux

```sh
tar -xzf meshnet-linux-x64.tar.gz
sudo ./meshnet/install.sh mesh.example.org/AQEBAQ... linux
```

最后的名称可以省略，默认取电脑名，只能用小写字母、数字和连字符。命令结束时，这台设备要么已经在空间里，要么显示**指纹**，等管理员批准，批准后自动连接，不需要重跑。不写密钥就只安装，以后再加入。

需要 x64 和 systemd。安装包这样生成：

```sh
cargo build --release --locked -p meshnet-agent -p meshnet-cli
packaging/linux/build.sh target/release
```

### 2.2 Windows 和 macOS

双击安装包 `MeshNet-Setup.exe` 或 `MeshNet.pkg`，在软件里粘贴密钥。命令也可以用，不需要管理员权限。

### 2.3 命令

三个系统相同。**Linux 上会改变状态的命令前面要加 `sudo`**，只看不改的不用。

| 命令 | 作用 |
|---|---|
| `meshnet join 密钥 [--name 名称]` | 加入空间。最多等 20 秒，然后说明结果，需要批准时显示指纹。**正在使用的空间会保留，直到新空间放行** |
| `meshnet spaces` | 这台设备记住的空间，哪个在用，哪个还在等 |
| `meshnet use 空间` | 换回列表里的一个，写名称、ID 或服务器地址。写正在用的那个，就是取消正在加入的 |
| `meshnet leave [空间]` | 忘掉正在用的或指定的空间。密钥对保留。管理员那边仍看得到这台设备，需要他自己移除 |
| `meshnet pause`、`meshnet resume` | 暂停和恢复。重启电脑会结束暂停。Windows 上“关机”再开机可能不会，要用“重启” |
| `meshnet status`、`meshnet peers`、`meshnet diagnose` | 现状、其他设备、问题和处理办法 |

退出码：0 正常，1 有问题或被拒绝，2 用法错误，3 没有运行，4 在运行但没有连接，例如在等批准。

### 2.4 文件和日志

| 系统 | 看日志 | 密钥和空间 |
|---|---|---|
| Linux，服务 `meshnet-agent` | `journalctl -u meshnet-agent -n 20` | `/var/lib/meshnet-agent` |
| Windows，服务 `MeshNet` | `C:\ProgramData\MeshNet\agent.log`，需要管理员 | `C:\ProgramData\MeshNet`，程序在 `C:\Program Files\MeshNet` |
| macOS，LaunchDaemon `net.meshnet.agent` | `/Library/Logs/MeshNet/agent.log`，需要 sudo | `/Library/Application Support/MeshNet` |

`node` 目录里的两个密钥就是设备的身份，`spaces.json` 里是空间密钥。都不要复制到别的设备，也不要发给任何人。日志里没有这些秘密。

Windows 上服务在连接期间会加一条防火墙规则 `MeshNet network`，允许虚拟网段访问本机的虚拟地址。能访问什么由空间的规则决定。**这一条和 Windows 服务本身都还没有实际运行过。**

### 2.5 从旧版本升级

直接运行新的安装包，**不需要密钥**。它读出旧版本的加入行和名称，设备密钥不变，所以仍是同一台设备，地址和权限都保留。新服务能回答之后才删除旧版本；中途失败或按了 Ctrl-C 会恢复旧版本并重新启动。如果中途断电，再运行一次安装脚本，它会先恢复再继续。Linux 上：

```sh
sudo ./meshnet/install.sh
```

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

设备约五秒内收到变化。新增或移除成员和规则**不会中断**仍被允许的连接，被收回的权限立即失效。只有换了中继、STUN 或这台设备的地址时，这台设备才会重建所有加密会话，可能丢几秒的包。中继约一秒后换用新的设备对名单，不重启，其他设备对的连接不中断。

### 检查是否连通

日志依次出现 `is approved`、`using signed snapshot`、`encrypted session ready`。`path is direct` 是直连，`path is relay` 是经服务器中继。然后 ping 对方的虚拟地址：

```sh
ping 10.214.87.3
```

还可以用 `meshnet status`、`meshnet peers`、`meshnet diagnose` 查看本机 Agent。Windows 上写 `& 'C:\Program Files\MeshNet\meshnet.exe' status`。

## 4. 不安装，先在前台试

在终端里运行，按 Ctrl-C 停止，不改动开机启动。第一次运行会在 `node` 目录生成密钥。

```powershell
.\meshnet-agent.exe connect node '密钥或加入行' windows
```

```sh
sudo ./meshnet-agent connect node '密钥或加入行' linux
```

- 创建网卡需要管理员权限。Windows 还需要 `wintun.dll` 在 exe 旁边。
- **没有管理员权限**时在末尾加 `--probe`。Agent 自己收发加密的 ping，日志出现 `ping reply from`。系统里的其他程序不能使用这个网络。
- `join` 代替 `connect` 只申请和预览，不连接。退出码 3 表示仍在等待批准。它要求先用 `meshnet-agent keygen node` 生成密钥。
- 前台和已安装的服务不要同时运行，两者会争用同一块网卡。先执行 `meshnet pause`。
- 前台方式不认识 `meshnet join` 等命令，被拒绝或移除后会退出。

想在前台试**服务**本身，不碰系统，可以给它自己的目录和位置。下面不需要 root：

```sh
./meshnet-agent service ./trial --probe --socket /tmp/mn-status --commands /tmp/mn-control &
./meshnet join 密钥 --commands /tmp/mn-control
./meshnet status --commands /tmp/mn-control
```

## 5. 出问题时

先在那台设备上执行 `meshnet diagnose`。它说明服务在等什么，以及该做什么。

| 看到 | 含义和处理 |
|---|---|
| `not running: nobody answers` | 服务没有运行。Linux：`sudo systemctl start meshnet-agent`。Windows：打开软件，或 `sc.exe start MeshNet`。macOS：`sudo launchctl kickstart system/net.meshnet.agent` |
| `not allowed. Use sudo` | Linux 上只有 root 能改变状态 |
| `this is not a whole space key` | 密钥没有复制完整，或被改过。让管理员重新复制 |
| `in no space` | 还没有加入，执行 `meshnet join 密钥` |
| `the control server has not answered yet` | 控制端没有回应，多半是关机、网络不通或防火墙拦截。会一直重试 |
| `spaces.json is damaged` | 空间列表损坏。修复或恢复这个文件；删掉它就从空列表开始，要重新加入 |
| `is pending`、`waiting for the admin` | 等管理员批准，不用重跑。`meshnet status` 显示指纹 |
| `cannot sign in yet, trying again` | 还连不上控制端，会一直重试。检查网络、域名和 nginx |
| `HTTP 401 Unauthorized (signature)` | 控制端不认识这个空间：空间已被删除，或密钥不对 |
| `another network is in the way` | 这台电脑的另一个网络用了同样的地址。离开那个网络，服务会自己继续 |
| `paused` | 有人暂停了，执行 `meshnet resume` |
| `no valid answer from the control server` | 控制端暂时不可用。**现有连接继续**，直到租约结束 |
| `the lease ended. Nothing passes` | 失联超过租约，通信已停。网卡保留，控制端恢复后自动继续 |
| `HTTP 403 Forbidden (removed)`、`is removed` 或 `is rejected` | 已被移除或拒绝。网卡保留但什么都不通过，服务每分钟再问一次。要恢复，请管理员核对指纹后再次 `approve`；不想等一分钟就再执行一次 `meshnet join`。前台运行的会退出，需重新启动 |
| `HTTP 403 Forbidden (unexpected_response)` | 403 不是控制端发的，多半来自前面的代理。Agent 会继续重试，租约内通信不断。检查代理的防护规则 |
| `HTTP 409 Conflict (other_tunnel_key)` | `node` 里的两个密钥不是原来的一对。恢复原文件，或换新目录重新申请 |
| 批准时出现 `HTTP 409 (name_taken)` | 已有同名成员。先移除旧设备，或让新设备换一个密钥目录和名称重新申请 |
| `relay: still not connected` | 检查 `VPS_IP`、TCP 28080 和 `control.toml` 里的证书指纹。中继只接受名单里的设备，名单在 `/run/meshnet-pairs/pairs` |
| 管理页面说“不认识这个令牌” | 令牌填错了或已更换。也可能是控制端停着，别的程序占用了 8071 端口。令牌没有发出 |
| 日志里有 `one network is left out` | `networks` 目录里有损坏或多余的文件，只影响那一个网络。日志里写明是哪个文件 |
| 管理页面打不开 | SSH 隧道断了，或 `control.toml` 里没有 `admin_listen` |
| 有会话但访问不了 | 缺规则，方向反了，或对方系统防火墙拦截 |
| Windows 能 ping 别人，别人 ping 不到 Windows | 多半是 Windows 防火墙拦截。服务连接时会添加规则 `MeshNet network`，日志会说明是否失败；前台运行时没有这条规则 |

暂停、退出空间或停止服务后网卡消失，发往虚拟网段的包会走普通路由，**没有加密**。先停止依赖虚拟地址的程序。被拒绝、被移除或租约结束时网卡保留，不会泄漏。

## 6. 卸载和拆除

设备上卸载。设备密钥和空间会保留，再次安装仍是同一台设备，自动回到原来的空间。不再使用时，请管理员移除它。

| 系统 | 卸载 | 连同密钥和空间一起删除 |
|---|---|---|
| Linux，在解开的安装包旁边 | `sudo ./meshnet/install.sh --uninstall` | `sudo ./meshnet/install.sh --uninstall --forget`，卸载之后也能执行 |
| Windows | “设置”里的“应用” | 卸载时会询问 |
| macOS | `sudo '/Library/Application Support/MeshNet/uninstall.sh'` | 末尾加 `--forget` |

拆除服务器时**顺序不能变**，最后一步删除整个网络且无法恢复：

```sh
rm /etc/nginx/sites-enabled/mesh.example.org
nginx -t && systemctl reload nginx
systemctl disable --now meshnet-control meshnet-relay
rm -r /var/lib/meshnet
```
