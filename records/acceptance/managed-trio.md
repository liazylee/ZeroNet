# 三台设备的受管网络：实测记录

均在 2026-12-31 进行，代码为 `feature/agent-join` 当时的版本。操作方法见[使用步骤](../../ops/runbooks/three-nodes.md)，原理见[功能说明（英文）](../../docs/features/10-managed-connections.md)。

## 结论

| 项目 | 状态 | 依据 |
|---|---|---|
| 三台设备经真实域名加入同一网络，六个方向互通 | 通过 | 第三次。Windows 和 Mac 为探测模式 |
| Linux 与 Mac 使用系统网卡，普通程序互通 | 通过 | 第二次 |
| Windows 使用系统网卡，主动访问另外两台 | 通过 | 第四次。系统 ping，以及用 curl 访问 Linux 的网页 |
| 其他设备 ping 使用系统网卡的 Windows | **未通过** | 第四次，Linux → Windows 0/4，原因未查明 |
| 普通权限运行 `meshnet status` 和 `meshnet peers` | 通过 | 第四次，Windows |
| 只放行一个 TCP 端口，撤销后停止 | 通过 | 第二次 |
| 控制端中断 14 秒，通信不受影响 | 通过 | 第三次 |
| UDP 被阻断时改走中继，恢复后回到直连 | 通过 | 第三次 |
| 移除设备后它退出，其他设备拒绝它 | 通过 | 第一次 |
| 三台同时使用系统网卡 | **未做** | [留待补充](#三台都用系统网卡) |
| Linux 安装脚本，以 systemd 服务运行 | 通过 | [安装脚本](#安装脚本) |
| Windows 和 macOS 安装脚本，三台电脑重启后自动连接 | **未做** | |
| 不同家庭网络之间的直连 | **未做** | 三台设备都在同一个家庭网络，Linux 设备是 Windows 电脑上的 WSL2 |
| 真机睡眠与唤醒、长时间运行、三台以上设备 | **未做** | |

“探测模式”指 `--probe`：Agent 自己收发 ping，规则检查、加密和路径都是真实的，但系统里的其他程序不能使用。

## 第一次：直接访问服务器 IP，临时环境

| 设备 | 模式与虚拟地址 | 结果 |
|---|---|---|
| Windows x64 | 探测，10.214.87.2 | 收到 Mac、Linux 的加密回包。exe 旁没有 Wintun，会话未提权 |
| Ubuntu 24.04 x64，WSL2 | 系统网卡 `meshnet0`，10.214.87.4 | 系统 ping 可达两端。退出后网卡消失，原默认路由保留 |
| macOS 26.2，Apple Silicon | 探测，10.214.87.3 | 收到 Windows、Linux 的加密回包。当时没有权限创建 `utun90` |
| VPS，Ubuntu 24.04 x64 | 控制端 TCP 28443，中继 TCP 28080，STUN UDP 23478 | 非特权进程，核对证书指纹。管理令牌权限 0600 |

三台设备共用同一公网出口，因此**不能证明不同 NAT 之间都能直连**。第三、四次也是如此。Windows 与 Linux 实际在同一台电脑上，两者之间的延迟不代表真实网络。

三端各自生成密钥，申请后均为 pending，核对指纹后批准，配置六条单向 ping 规则和三对中继白名单。Linux 从系统执行 `ping -I meshnet0 -c 4 -W 1`。

| 操作 | Linux → Windows | Linux → Mac | 其他证据 |
|---|---|---|---|
| 稳定后 | 4/4 | 4/4 | Windows 与 Linux 从中继切换到 UDP 直连。Mac 与两端经 VPS，各端都有对方的回包 |
| 删除 Linux → Mac 的规则，版本 12 | 4/4 | 0/4 | Mac 仍收到 Linux 回包，反向授权保留 |
| 补回规则，版本 13 | 重连期间 1/4，稳定后 4/4 | 4/4 | Windows 与 Linux 的旧 UDP 地址失效，先回退到中继再切回直连 |
| 移除 Mac，版本 14 | 4/4 | 0/4 | Mac 收到 403 removed 并退出。另两端各剩一个对端 |
| 再移除其余设备 | 停止 | 停止 | 两端都收到 403 removed。Linux 网卡、进程及临时端口均已回收 |

**发现并修正的问题**　Mac 最初约 10 秒后停止收包。诊断显示 UDP 发送反复等待超过 100 ms，拖住了中继。改成非阻塞的单次发送后，超过 145 秒仍收到两个对端的回包，随后按管理员指令移除。

## 第二次：Mac 和 Linux 使用系统网卡

仍直接访问服务器 IP。Mac 使用原生 `utun90`，Linux 使用原生网卡，Windows 为探测模式。

| 操作 | 结果 |
|---|---|
| Mac 和 Linux 各自用系统 ping 访问另外两台，共四个方向 | 每个方向 4/4 |
| Mac → Linux，TCP 39862 回显，没有规则 | 超时 |
| 执行 `allow 2 3 tcp/39862` 后 | 通过 |
| 删除该规则后 | 几秒内停止 |

## 第三次：真实域名，经 Cloudflare 和 nginx

控制端和中继按 [`deploy/single-vps`](../../deploy/single-vps/) 由 systemd 运行。三台设备都经域名申请，核对指纹后批准。Linux 使用系统网卡，Windows 和 Mac 为探测模式。六个方向均有回包。

| 操作 | Linux 系统 ping 到 Mac | Linux 系统 ping 到 Windows | 其他证据 |
|---|---|---|---|
| 稳定后，UDP 直连 | 8/8，平均 8.2 ms | 8/8，平均 1.1 ms | |
| 控制端停止 14 秒，其间持续 ping | 26/26 | 26/26 | 三个 Agent 各记录一次 HTTP 502，随后 `the control server answers again` |
| 仅在 Linux 上用 nftables 丢弃直连 UDP | 8/8 | 8/8 | 经中继，约 310 至 330 ms。解除后约 7 秒回到直连 |
| 删除 Linux → Mac 的规则 | 0/4（推断） | 4/4（推断） | 见下 |
| 补回规则 | 4/4 | | |

删除规则时两个 ping 同时运行，一个 4/4，一个 0/4，**输出没有标明各是哪一个**。只删除了 Linux → Mac 的规则，所以推断失败的是 Mac。第一次试验中同一操作有明确标注。

从外部访问 `/v1/admin/` 以及几种变形路径均为 404，端口 8070 拒绝连接。

## 第四次：Windows 使用系统网卡

服务器和网络与第三次相同。程序由 `5075b18` 构建，早于后来对 403 和版本更新的修正。Linux 使用系统网卡，Mac 为探测模式。

Windows 以管理员身份运行 `connect`，使用 `wintun.dll` 0.14.1。其 Authenticode 签名有效，压缩包的 SHA-256 与 wintun.net 公布的一致。它创建了 `meshnet0`：地址 10.214.87.3，IP MTU 1280，只有一条到 10.214.87.0/24 的路由，没有默认路由。

| 操作 | 结果 |
|---|---|
| Linux 系统 ping，Windows 仍为探测模式时 | 到 Mac 5/5，到 Windows 5/5 |
| Linux 上的 `meshnet status` 和 `meshnet peers` | 有应答：中继已连接，两个对端，均为直连 |
| Windows 换成系统网卡后，Windows 系统 ping | 到 Linux 4/4，不到 1 ms。到 Mac 4/4，6 至 50 ms |
| Windows → Linux，规则放行 TCP 8000，用 curl 访问网页 | 通过 |
| Windows → Linux，TCP 8001，没有规则 | 未连上。该端口没有服务在监听，所以依据是随后 `meshnet status` 显示的“out 3 refused by the rules”：包在 Windows 上就被规则拒绝 |
| Windows 上不提权运行 `meshnet status` 和 `meshnet peers` | 有应答 |
| Linux 系统 ping 到使用系统网卡的 Windows | **0/4**，同时到 Mac 4/4 |

最后一项没有继续排查。可能的原因是 Windows 防火墙丢弃新网卡上收到的 ping。安装脚本的 `MeshNet ping` 规则就是为此准备的，但还没有运行过，所以**这个原因和解决办法都未经证实**。

## 安装脚本

第四次的网络，程序构建自 `543ab36`。Linux（WSL2）先停掉手动启动的 Agent，把原有密钥放进 `/var/lib/meshnet-agent/node`，再运行 `install.sh`。脚本打印的指纹与批准时一致，服务为 active 和 enabled，在 unit 的沙箱设置下创建了 `meshnet0`。`meshnet status` 显示中继已连接、两个对端均为直连。随后 Windows 用自带的 ping 访问 Linux 和 Mac，各 3/3。

没有重启电脑，也没有试升级和卸载。Windows 和 macOS 的脚本还没有运行过。

## 三台都用系统网卡

> **待补充。** Windows、Linux、Mac 同时使用系统网卡，六个方向的系统 ping 和一项真实应用。三者都已单独用过系统网卡，但从未同时使用，目前没有结果。

## 自动检查

- **整个工作区**，`2d2c1c9`：Linux 408 项通过，0 项失败，4 项忽略。Windows 389 项通过，2 项失败，4 项忽略。失败的两项是[已知问题](../../docs/README.md#what-is-open)。
- **之后的修正**，`7fb39a5`：只在 Windows 上重跑了受影响的部分。`meshnet-agent` 程序内的 4 项和受管连接的 5 项（约 17 秒）通过，`meshnet-cli` 全部通过。这些修正**还没有在真实设备上运行**，也没有在 Linux 和 macOS 上测试。
- 受管连接测试的命令是 `cargo test --locked --offline -p meshnet-agent --test join`。
- **反证**　去掉租约检查的副本，租约测试失败。去掉“被拒绝即退出”的副本，两项移除测试失败。
- **单机演示**　功能说明第 4 节的命令在一台 Windows 电脑的 Git Bash 中按原文执行：两个探测模式的设备经本机中继互通，控制端停止约 12 秒期间回包不断，移除后一台退出，另一台剩 0 个对端。在 `7fb39a5` 上又运行了一次，没有再停控制端，而是加入第三台没有规则的设备：原有两台没有重建会话。没有在 Linux 或 macOS 上运行。
- **第一次试验前后，改用单一命令之前**　agent、connectivity、engine、control-domain 四个 crate 的测试在 Windows、macOS、Linux 上分别通过 160、159、164 项，每端跳过一项慢测。随后改动的部分三端各通过 6 项。
- 同一时期的独立测试在本机回环上覆盖 24 个 TLS 和边界场景，包括错误签名、重复签名、错误随机数、版本回退、超长消息、时钟重试和续租挂起。另在副本中去掉私网限制、旧版本检查、Mac 路由保护和管理端证书检查，对应检查均失败。
- **没有做**　本分支上没有重跑 Docker 网络实验。
