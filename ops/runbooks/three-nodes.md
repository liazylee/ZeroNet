# 三台设备组网：一台服务器，Windows、Linux、Mac 加入

管理员在自己的域名上打开网页，创建一个**空间**，把它的**密钥**发给自己的设备，粘贴后就加入。空间就是一个独立的虚拟网络，命令行和文件里仍叫 network。原理见功能说明（英文）：[加入网络](../../docs/features/10-managed-connections.md)、[管理页面](../../docs/features/11-admin-page.md)、[空间和密钥](../../docs/features/12-spaces.md)，实测结果见[验收记录](../../records/acceptance/managed-trio.md)。

**使用前须知**

- 程序未经安全审计，不要用来保护重要数据。
- **后台服务是新的。** Linux 安装脚本在隔离的系统里用真实网卡试过，包括从旧版本升级。Windows 和 macOS 的安装、升级和卸载，每次修改后都在 GitHub 的临时电脑（Windows Server、macOS）上以管理员身份试过，还没有在 Windows 10、11 上运行过。**重启电脑后能否自动连接也没有试过**。遇到问题先用第 4 节的前台方式。
- **用 WSL2 当 Linux 设备时，保持一个 WSL 窗口打开。** 没有会话时 Windows 会关掉整个 WSL 系统，这台设备也随之离线。
- 三台用旧版本时已同时使用系统网卡互通。要让别人访问 Windows，需要服务添加的防火墙规则，见第 2.4 节。
- 目前只在同一个家庭网络里试过，不同网络之间能否直连还不清楚。不能直连时会走中继。
- 服务器这套文件的上一版已在一台 VPS 上运行过。空间密钥、域名上的管理页面和名称形式的 STUN 是新的，只在一台电脑上用真实的 nginx 测试过，还没有经过真实的 Cloudflare。

文中 `mesh.example.org` 换成自己的域名，`relay.example.org` 换成中继用的名称，`VPS_IP` 换成服务器公网 IPv4，`10.214.87.0/24` 换成一个与所有设备现有网络都不重叠的私有网段。

## 1. 准备服务器

需要 Linux、systemd、nginx、Python 3.10 以上，以及两个 DNS 名称。以下命令都以 root 在仓库目录执行。

| 名称 | 指向 | 说明 |
|---|---|---|
| `mesh.example.org` | `VPS_IP`，可经 Cloudflare 代理（橙色云朵） | 管理页面、安装包和设备用的两个页面 |
| `relay.example.org` | `VPS_IP`，**仅 DNS**（灰色云朵） | 中继和 STUN。它们不是 HTTP，Cloudflare 这类网站代理不会转发 |

中继名称可以省略，直接写 `VPS_IP`。用名称的好处是以后换服务器只改 DNS。服务器 IP 能从这个名称查到，同一空间的成员也都会知道。

| 端口 | 用途 | 外部可达 |
|---|---|---|
| TCP 443 | nginx，只转发管理页面、设备用的两个页面和安装包 | 是，可经代理 |
| TCP 80 | 签发证书，其余跳转到 443 | 是 |
| TCP 28080 | 中继，TLS，设备核对证书指纹 | 是，直连 |
| UDP 23478 | STUN | 是，直连 |
| TCP 8070 | 控制端给设备用的地址，只监听 127.0.0.1 | **否** |
| TCP 8071 | 管理页面的 SSH 隧道入口，只监听 127.0.0.1 | **否** |
| `/run/meshnet-admin/socket` | 管理页面，nginx 从这里转发 | 是，只经 nginx，每个请求都要签名 |

### 1.1 程序、账户和网络

```sh
cargo build --release --locked -p meshnet-control -p meshnet-relay

useradd --system --user-group --home-dir /var/lib/meshnet --shell /usr/sbin/nologin meshnet
useradd --system --user-group --home-dir /var/lib/meshnet-relay --shell /usr/sbin/nologin meshnet-relay
install -d -o meshnet -g meshnet -m 700 /var/lib/meshnet
install -d -o meshnet-relay -g meshnet-relay -m 700 /var/lib/meshnet-relay
install -d /opt/meshnet /srv/meshnet/download
install -m 755 target/release/meshnet-control target/release/meshnet-relay /opt/meshnet/
install -m 644 ops/mesh_admin.py /opt/meshnet/
install -m 755 deploy/single-vps/meshnet-admin /usr/local/sbin/
install -m 644 deploy/single-vps/meshnet-control.service deploy/single-vps/meshnet-relay.service /etc/systemd/system/
systemctl daemon-reload

meshnet-admin init home 10.214.87.0/24
```

中继和控制端各用一个账户：直接面对公网的中继即使被攻破，也读不到管理令牌。

`init` 只做一次，建立第一个空间。它不能删除，默认每台设备都要批准，成员之间什么都不能做。以后的空间在网页里创建。网段都不能再改。管理令牌存在 `/var/lib/meshnet/control/admin.token`，不要外传。

### 1.2 告诉设备服务器和中继在哪里

先生成中继证书，再把它的指纹写进控制端设置。`name` 必须是 `meshnet-relay`，与 `meshnet-relay.service` 一致。`join` 是设备访问控制端的域名，空间密钥里就是这个地址，没有它就没有可用的密钥。`admin_socket` 是 nginx 找管理页面的地方。`relay_pairs` 是控制端写给中继的设备对名单，规则一变就更新，中继不用重启。

```sh
tls=$(runuser -u meshnet-relay -- /opt/meshnet/meshnet-relay new-certificate /var/lib/meshnet-relay/tls)
cat >> /var/lib/meshnet/control/control.toml <<END
join = { address = "mesh.example.org:443", tls = "public-ca" }
admin_socket = "/run/meshnet-admin/socket"
relay_pairs = "/run/meshnet-pairs/pairs"
stun_server = "relay.example.org:23478"
relay = { address = "relay.example.org:28080", name = "meshnet-relay", $tls }
END
systemctl enable --now meshnet-control meshnet-relay
systemctl status meshnet-control meshnet-relay
```

STUN 写名称时，由控制端在启动时和之后每五分钟查询一次，把查到的公网 IPv4 告诉设备。查不到时沿用上一次的地址，不影响启动，日志里会说明原因。

同一文件里的 `lease_minutes` 是租约，默认 1440 分钟。设备与控制端失联超过这个时间就停止通信。反过来，被移除的设备最多还能在这段时间里访问同样失联的设备。最小 5 分钟。改完执行 `systemctl restart meshnet-control`，几秒的重启不影响已连接的设备。

### 1.3 nginx

控制端第一次启动后才有 `tls.crt`，所以这一步放在后面。

```sh
domain=mesh.example.org
install -m 644 deploy/single-vps/nginx-upstream.conf /etc/nginx/snippets/meshnet-control.conf
install -m 644 deploy/single-vps/nginx-page.conf /etc/nginx/snippets/meshnet-page.conf
install -m 644 deploy/single-vps/nginx-cloudflare.conf /etc/nginx/snippets/meshnet-cloudflare.conf
sed "s/mesh\.example\.org/$domain/g" deploy/single-vps/nginx.conf > /etc/nginx/sites-available/$domain
```

站点文件引用 `/etc/letsencrypt/live/<域名>/` 下的证书，没有证书时 nginx 不接受它。先按这台服务器已有的方式签发。若没有现成方式，可先只启用文件里 80 端口那一段，用 `certbot certonly --webroot -w /var/www/<域名> -d <域名>` 签发，再启用整份文件。然后：

```sh
ln -s /etc/nginx/sites-available/$domain /etc/nginx/sites-enabled/
nginx -t && systemctl reload nginx
```

站点会告诉浏览器今后一年只用 HTTPS 打开这个域名（HSTS），证书到期前要按时续签。

> **注意**　nginx 会读取 `/var/lib/meshnet/control/tls.crt`。站点启用期间如果删掉这个目录，下一次 nginx 重新加载会失败，**影响这台服务器上的所有网站**。先停用站点，再删目录，见第 6 节。

若域名经过 Cloudflare，在它的后台确认以下几项：

- SSL/TLS 模式为 **Full (strict)**。
- `/v1/device/` 和 `/v1/admin/` 不受人机验证和防火墙规则影响。设备把代理的拦截当作控制端失联，拦截时间超过租约，通信就会停止。管理页面会显示“服务器没有响应”，并一直重试。
- 关闭 Rocket Loader 这类改写网页脚本的功能。页面禁止运行别处来的脚本。

`meshnet-cloudflare.conf` 里是 Cloudflare 公布的 IP 段，注明了抄录日期。nginx 靠它认出真正的访问者，好分别限制访问次数。请偶尔对照文件里的两个网址更新。不用 Cloudflare 时留着也没有影响。

**安装包**放在 `/srv/meshnet/download`，管理页面会给出下载链接，没有的就不显示。目录必须归 root 所有，能改它的人就能换掉别人要安装的程序。文件名固定：

```sh
install -m 644 MeshNet-Setup.exe MeshNet.pkg meshnet-linux-x64.tar.gz /srv/meshnet/download/
```

### 1.4 检查

在服务器以外的电脑上检查。应依次得到网页、`401`、`404`、`405`、连接失败：

```sh
curl -s https://mesh.example.org/ | head -n 3
curl -s -o /dev/null -w '%{http_code}\n' https://mesh.example.org/v1/admin/networks
curl -s -o /dev/null -w '%{http_code}\n' https://mesh.example.org/control.toml
curl -s -o /dev/null -w '%{http_code}\n' https://mesh.example.org/v1/device/register
curl -m 5 https://VPS_IP:8070/
```

### 1.5 打开管理页面

浏览器打开 `https://mesh.example.org`，输入管理令牌：

```sh
ssh root@VPS_IP cat /var/lib/meshnet/control/admin.token
```

令牌不会离开这个页面，请求里只有用它算出的签名。勾选“在这个浏览器上保持登录”后，浏览器保存一把由令牌生成、脚本读不出来的密钥，下次不用再输入。多人共用的电脑不要勾选。点“退出”会删除它，并让所有标签页退出。

登录过的电脑丢了，就换一个令牌。旧令牌和所有保存过的登录立即失效：

```sh
runuser -u meshnet -- sh -c 'umask 077; cd /var/lib/meshnet/control &&
    /opt/meshnet/meshnet-control new-admin-token . > new.token && mv new.token admin.token'
```

> **注意**　能改动这个网页的人，可以在您输入令牌时拿到它。Cloudflare、能登录您 Cloudflare 账户的人、控制了服务器的人都做得到。介意的话，用下面的隧道，它只经过服务器自己。

**SSH 隧道仍然可用**，例如域名出问题时。这个入口不提供“保持登录”：

```sh
ssh -L 8071:127.0.0.1:8071 root@VPS_IP
```

保持窗口打开，浏览器打开 `http://localhost:8071`。

**创建空间**：点“新建空间”，填名称，选两件事，推荐的已经选好。

| 选择 | 选项 |
|---|---|
| 谁可以加入 | **有密钥就能加入**：适合自己的设备，每小时最多自动加入 20 台，超出的等您批准。**每台设备都要您批准**：适合和别人共用 |
| 设备之间可以做什么 | 什么都不可以、**互相 ping**、全部允许。端口等更细的访问用规则添加 |

网段在“高级”里，已经填好一个随机的私有网段，创建后不能改。创建后页面立即显示**空间密钥**。在 Windows 和 Mac 上装好 MeshNet，粘贴密钥。Linux 复制页面上的一行命令。

密钥要像密码一样保管，只通过可信渠道发送。每个空间有自己的密钥、设备和规则，互不相通。一台设备同一时间只能在一个空间里。

### 1.6 升级

设备端不用改动，已装的旧版 Agent 继续可用。已有的空间保持原样：仍然每台都要批准，没有规则就不能访问。它们会各得到一个密钥，在您改设置之前只能用来申请。

**先停控制端再备份。** 新程序第一次启动会改数据库的格式，旧程序不认识新格式，退回时必须用这份备份。停机期间已连接的设备照常通信。

```sh
systemctl stop meshnet-control
backup=/root/meshnet-backup-$(date +%Y%m%d-%H%M%S).tar
(umask 077; tar -C / -cpf $backup opt/meshnet var/lib/meshnet var/lib/meshnet-relay \
    etc/systemd/system/meshnet-control.service etc/systemd/system/meshnet-relay.service \
    usr/local/sbin/meshnet-admin etc/nginx/sites-available/mesh.example.org \
    etc/nginx/snippets/meshnet-control.conf)
ls -l $backup
```

记下最后显示的文件名，退回时要用。里面有服务器密钥和管理令牌，只有 root 能读，不要外传。确认新版本没有问题后删掉它。

**换上新文件：**

```sh
cargo build --release --locked -p meshnet-control -p meshnet-relay
install -m 755 target/release/meshnet-control target/release/meshnet-relay /opt/meshnet/
install -m 644 ops/mesh_admin.py /opt/meshnet/
install -m 755 deploy/single-vps/meshnet-admin /usr/local/sbin/
install -m 644 deploy/single-vps/meshnet-control.service deploy/single-vps/meshnet-relay.service /etc/systemd/system/
toml=/var/lib/meshnet/control/control.toml
grep -q '^admin_socket' $toml || sed -i '1i admin_socket = "/run/meshnet-admin/socket"' $toml
systemctl daemon-reload
systemctl start meshnet-control
systemctl status meshnet-control
ls -l /run/meshnet-admin/socket
```

新的一行加在 `control.toml` 最前面。如果文件末尾是 `[relay]` 这样的小节，加在后面会被当成小节里的设置，控制端就启动不了。

日志里应有 `a proxy finds the admin's page at /run/meshnet-admin/socket`。然后重启中继，经中继的连接会断几秒：

```sh
systemctl restart meshnet-relay
```

**再换 nginx 的文件**，先测试，通过后才重新加载：

```sh
domain=mesh.example.org
install -d /srv/meshnet/download
install -m 644 deploy/single-vps/nginx-upstream.conf /etc/nginx/snippets/meshnet-control.conf
install -m 644 deploy/single-vps/nginx-page.conf /etc/nginx/snippets/meshnet-page.conf
install -m 644 deploy/single-vps/nginx-cloudflare.conf /etc/nginx/snippets/meshnet-cloudflare.conf
sed "s/mesh\.example\.org/$domain/g" deploy/single-vps/nginx.conf > /etc/nginx/sites-available/$domain
nginx -t && systemctl reload nginx
```

站点文件有过自己的改动时，先和备份对比，再把改动加回去。最后按 1.4 检查，用 1.5 登录。

**改用中继名称**（可选）：先建好“仅 DNS”的 `relay.example.org`，再把 `control.toml` 里 `stun_server` 和 `relay` 的 `VPS_IP` 换成它，执行 `systemctl restart meshnet-control`。每台设备会为此重建一次连接。

**退回旧版本。** 第一行换成备份的文件名。新版本的目录改名留着，确认后再删：

```sh
backup=/root/meshnet-backup-20270101-120000.tar
systemctl stop meshnet-control meshnet-relay
now=$(date +%Y%m%d-%H%M%S)
mv /var/lib/meshnet /var/lib/meshnet.$now
mv /opt/meshnet /opt/meshnet.$now
tar -C / -xpf $backup
systemctl daemon-reload
runuser -u meshnet -- sh -c 'umask 077; cd /var/lib/meshnet/control &&
    /opt/meshnet/meshnet-control restored . > new.token && mv new.token admin.token'
```

**先看 `restored` 列出的成员，再启动。** 里面有升级后移除过的设备时，它会重新成为成员，所以先让设备连不上来：

```sh
rm /etc/nginx/sites-enabled/mesh.example.org && systemctl reload nginx
```

启动两个服务：

```sh
systemctl start meshnet-control meshnet-relay
nginx -t && systemctl reload nginx
```

断开过站点的，现在用 `meshnet-admin remove 编号` 移除那台设备，再恢复站点：

```sh
ln -s /etc/nginx/sites-available/mesh.example.org /etc/nginx/sites-enabled/
nginx -t && systemctl reload nginx
```

**`restored` 不能省。** 设备手里的网络状态比备份新，没有它会拒绝服务器的回答（日志里是 `older than the version ... in use`），租约到期后全部断开。它对这些东西的影响：

| 对象 | 退回之后 |
|---|---|
| 管理令牌 | 换成新的，已写回 `admin.token`。原来的令牌和浏览器里保存的登录都失效 |
| 空间密钥 | 旧版本没有密钥，已经发出去的全部失效。以后再升级，每个空间会得到全新的密钥 |
| 备份时已有的设备 | 照常通信，不用改动 |
| 升级后加入的设备 | 服务器不认识它们，要用旧版页面上的加入行重新申请。升级后建的空间也没有了 |
| 升级后移除的设备 | **重新成为成员**，请按上面的步骤再次移除 |

**从没有管理页面的更早版本升级**时，还要在 `control.toml` 最前面补上 1.2 的 `join`、`relay_pairs` 两行，并加上 `admin_listen = "127.0.0.1:8071"`。`/etc/meshnet` 里只有旧版的中继名单，可以删除。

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

**有密钥就能加入的空间**里，设备不用批准，几秒后就出现在“设备”里。名称重复时自动加上 `-2`、`-3`。

**需要批准的空间**，以及一小时内超过 20 台时，新设备出现在“等待批准”。**逐台核对指纹**，要和那台设备自己屏幕或日志上显示的完全一致，不一致就不要批准。一致时点“指纹一致，批准”。如果空间设置里成员之间什么都不可以，这里会多一个“同时允许它与所有成员互相 ping”的选项。

其他访问在“访问规则”里添加：从哪台、访问哪台、什么服务，例如 `tcp` 端口 `22`。回应不需要单独的规则。空间设置里已经允许的不会列在规则里。

**移除不再信任的设备，要同时更换密钥。** 被移除的设备凭原来的身份回不来，但对方手里还有密钥，可以换一个新身份再次加入。移除时的对话框里有“同时更换密钥”，勾选即可。已加入的其他设备不受影响，之后添加设备要用新密钥。

“空间设置”里可以随时改上面两个选择、更换密钥，或删除一个没有设备的空间。删除后文件移到 `/var/lib/meshnet/control/networks/deleted/`。要恢复，先停止控制端，把文件移回 `networks/` 并改回 `空间名.db`，再启动。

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
| `meshnet-admin networks` | 所有空间、各自的设置和加入行 |
| `meshnet-admin add-network 名称 网段 --admission key --members-may ping` | 再建一个空间。两个选项省略时，每台都要批准，成员之间什么都不可以 |
| `meshnet-admin --network 名称 list` | `--network` 放在命令前面，表示哪个空间。省略时是第一个空间，下面各条也一样 |
| `meshnet-admin key` | 显示空间密钥。像密码一样对待 |
| `meshnet-admin new-key` | 更换密钥，显示新的。旧密钥只能用来申请 |
| `meshnet-admin set --admission approval --members-may everything` | 改空间设置，至少给一项。`--admission` 可为 `key`、`approval`，`--members-may` 可为 `nothing`、`ping`、`everything` |
| `meshnet-admin delete-network 名称` | 删除没有设备的空间，第一个除外 |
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
| 管理页面说“不认识这个令牌” | 令牌填错了或已更换。令牌没有发出。保存过的登录仍在，刷新页面会再试一次 |
| 管理页面说“服务器没有响应，正在重试” | 控制端停着，或代理替它回答了，例如 502、429。恢复后自动继续，不用重新登录 |
| 页面上没有密钥，提示 `no_join` 或要写 `join` | `control.toml` 里没有 `join`，控制端不知道设备该用哪个地址 |
| 日志里有 `one network is left out` | `networks` 目录里有损坏或多余的文件，只影响那一个网络。日志里写明是哪个文件 |
| 管理页面打不开 | 域名上显示 502：控制端停着，或 `control.toml` 里没有 `admin_socket`。用隧道时：隧道断了，或没有 `admin_listen` |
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
