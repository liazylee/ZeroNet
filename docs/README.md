# MeshNet 文档

**给您看的**（中文）

| 文档 | 内容 |
|---|---|
| [1 项目概览](guide/1-项目概览.md) | 能做什么，不能做什么，与原始需求对照 |
| [2 使用手册](guide/2-使用手册.md) | 安装、加入、管理设备、排查问题、卸载 |
| [3 服务器手册](guide/3-服务器手册.md) | 安装、升级、备份、退回、拆除 |
| [4 工作原理](guide/4-工作原理.md) | 每个部分怎么工作，为什么这样选，自己动手试 |
| [5 待办与路线图](guide/5-待办与路线图.md) | 需要您确认的事，剩余工作，2.0 计划 |
| [原始 PRD](source/PRD-v1.0.md) | 收到时的原文，不修改 |

**For whoever works on the code** (English; `CLAUDE.md` in the root is the entry)

| Page | Contents |
|---|---|
| [architecture](dev/architecture.md) | Programs, crates, flows, **invariants**, numbers, files |
| [decisions](dev/decisions.md) | What was chosen, what was rejected, when to think again |
| [limits](dev/limits.md) | Not proven, not safe, does not work |
| [testing](dev/testing.md) | Commands, known failures, the lab, traps, what was measured |
| [contracts](../contracts/) | What travels between programs: [devices](../contracts/device-sync/README.md), [admin](../contracts/admin-api/README.md), [this computer](../contracts/local-ipc/README.md) |

精简前的详细文档（14 篇功能说明、16 份决策、实测记录、最初的规划）保存在标签 `docs-archive-2027-01-01`，例如 `git show docs-archive-2027-01-01:docs/features/06-control-server.md`。
