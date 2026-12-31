# 三台设备的受管网络试验

2026-12-31，代码基于 `feature/agent-join`。测试网络为一次性环境。未在其他开发分支运行构建或修改工作文件。

## 实际设备

| 设备 | 模式与虚拟地址 | 已确认的结果 |
|---|---|---|
| 本机 Windows x64 | `--probe`，10.214.87.2 | 收到 Mac、Linux 的加密 ICMP 回包。缺少 exe 旁的 Wintun，当前会话未提权 |
| WSL2 MeshNetLab，Ubuntu 24.04 x64 | 系统 TUN `meshnet0`，10.214.87.4/24 | 系统 ping 可达两端。撤权退出后网卡消失，原默认路由保留 |
| 远程 Mac，macOS 26.2 arm64 | `--probe`，10.214.87.3 | 收到 Windows、Linux 的加密 ICMP 回包。创建 utun90 返回 OS error 1，sudo 需要交互 |
| `ssh vps`，Ubuntu 24.04 x64 | 控制端 TCP 28443，中继 TCP 28080，STUN UDP 23478 | 独立非特权进程运行，证书指纹校验。控制端管理令牌权限 0600 |

试验使用 VPS 公网 IP。逻辑中继名为 `mesh.example.org`。该域名的 HTTPS 响应来自现有代理站点，未改动其配置。三端共享同一公网出口，此试验无法证明所有不同 NAT 组合均能直接连接。

## 在线验证

按[操作步骤](../../ops/runbooks/three-nodes.md)建立 `trio`，三端各自生成密钥。三次申请均为 pending，核对本机指纹后批准，配置六条单向 ping 规则和三对 relay 白名单。三端收到同一代版本 11。Linux 从系统执行 `ping -I meshnet0 -c 4 -W 1`，目标取下表的实际虚拟地址。

| 操作 | Linux → Windows | Linux → Mac | 其他证据 |
|---|---|---|---|
| 稳定后 | 4/4 | 4/4 | Windows 与 Linux 从中继切换到 UDP 直连。Mac 与两端经 VPS，各端都有对方的回包 |
| 删除 Linux → Mac 的规则 6，版本 12 | 4/4 | 0/4 | Mac 仍收到 Linux 回包，反向授权保留 |
| 补回规则，新编号 7，版本 13 | 重连期间 1/4，稳定后 4/4 | 4/4 | Windows 与 Linux 的旧 UDP 地址失效，先回退到中继再切回直连 |
| 移除 Mac，版本 14 | 4/4 | 0/4 | Mac 收到 403 removed 并退出。另两端各剩一个对端 |
| 再移除其余设备 | 停止 | 停止 | 两端都收到 403 removed。Linux 系统网卡、进程及临时端口均已回收 |

第一次 Mac 测试约 10 秒后停收。SSH 前台复现。临时诊断显示直连 UDP 和 STUN 发送反复等待超过 100 ms。改成非阻塞单次发送后，Mac 进程超过 145 秒仍收到两个对端回包，随后按管理员指令被移除。主机间存在其他网络接口，未将它们作为本次 VPN 验收目标。

## 自动检查

* Windows 和 macOS 执行 `cargo test --locked -p meshnet-agent -p meshnet-connectivity -p meshnet-engine -p meshnet-control-domain`，Linux 加 `--release`。初次分别通过 160、159、164 项，每端各跳过一项已有慢测。新增两项签名与网络范围测试、扩展在线撤权用例后，三端针对 `--bin meshnet-agent --test join` 各通过 6 项。Windows 格式与相关 crate 的 Clippy 检查通过。
* 独立测试在 Windows 回环环境覆盖 24 个 TLS 和边界场景，包括错误签名、重复签名、错 nonce、同代回滚、超长消息、时钟重试、续租挂起和撤销。6 秒租约在续租挂起时约 6.19 秒关闭，1 秒租约延迟 1.4 秒才收到时未启用。未做硬件睡眠测试。
* 在 Linux `unshare -n` 隔离副本中去掉私网限制和旧版本检查，两项对应测试均失败，恢复后两项通过。另在临时副本验证了 Mac 路由保护与管理端证书检查的反证。未跑全仓库慢测或原有完整 Docker 网络实验。
* 三端均构建 Release 并执行 `keygen` 冒烟检查。在线试验 Windows、Mac 用调试构建，Linux 用 Release。包内没有 Wintun、测试密钥、令牌或网络配置。

未验证 Windows、Mac 原生网卡、应用层 SSH、安装服务、自启动和长时运行。测试用 VPS 进程、临时证书和数据、Mac 临时编译环境、WSL 试验目录与本机试验密钥均已清理。[待用户填写的条件](../../docs/TODO/17-三端组网待确认.md)。
