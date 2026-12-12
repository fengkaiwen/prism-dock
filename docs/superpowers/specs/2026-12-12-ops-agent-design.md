# PrismDock 运维 Agent 设计文档

> 日期：2026-12-12 · 状态：已批准 · 基线：v0.1.1 + GPU 监控

## 1. 意图

在 PrismDock 内嵌一个“运维 Agent”：用户用自然语言（中文为主）让它管理 SSH 服务器连接（新建 / 删除 / 重连）、查询各服务器实时运行状态、执行预设运维动作，以及在用户逐条确认后执行任意 shell 命令。模型由用户自带 API Key 接入，不绑定某一家厂商。

## 2. 目标 / 非目标 / 反目标

**目标**
- 应用内对话面板，多轮对话，可随时取消正在进行的回答。
- 三层能力全部提供（用户明确要求 1+2+3）：
  1. 连接管理与状态查询；
  2. 预设运维动作（容器 / systemd 服务等）；
  3. 任意 shell 命令执行。
- 自定义模型接入：Base URL + API Key + 模型名，内置常见厂商预设。
- 所有工具调用写入本地审计日志。

**非目标（v1 不做）**
- 交互式终端 / PTY、`sudo` 输入密码（只支持 `sudo -n`）、文件上传下载。
- Agent 自主定时巡检或无人值守执行（只在用户发消息后行动）。
- 作为 MCP Server 对外开放（以后可加，与本设计不冲突）。
- 多用户 / 远程访问 PrismDock。
- 批量确认（每个需确认的调用单独确认）。

**反目标（出现即视为失败）**
- 任何改变服务器状态的操作在用户未点击确认前被执行。
- 服务器登录密码、私钥内容、API Key 被发送给模型厂商。
- Agent 运行（等待模型 / 执行命令）卡住 UI 或中断现有监控采样。

## 3. 约束

- 保持纯 Rust、单 exe 分发，不引入 Python / Node 运行时；Windows / macOS / Linux 三平台。
- UI 基于现有 `iced 0.14`，沿用现有液态玻璃样式与中文文案风格。
- 用户网络需走 HTTP 代理（本机为 Clash `127.0.0.1:7897`），模型请求必须支持配置代理。
- 不改变现有 `~/.ssh/config` 管理语义（新建 / 删除继续走 `ssh_manage.rs` 现有流程）。

## 4. 方案比较（已选 A）

| 方案 | 说明 | 取舍 |
|---|---|---|
| **A. 内嵌开源 Rust 框架 `rig`（已选）** | Agent 跑在 PrismDock 后端 tokio 运行时内，工具直接复用现有 SSH 会话与监控数据 | 单 exe 不变、确认流程完全可控；代价是引入 `rig-core` + HTTP 客户端依赖（exe 增大数 MB），且 `rig` API 迭代较快需锁版本 |
| B. 暴露为 MCP Server，由外部开源 Agent 驱动 | Agent 本体零开发 | 对话不在应用内、用户需另装工具、确认体验受外部工具限制 |
| C. 捆绑 Python Agent（LangGraph 等）作为 sidecar | 生态成熟 | 破坏单 exe / 零依赖定位，体积与部署复杂度大增 |

用户选择 A；B 可作为未来扩展。

## 5. 已确定的设计

### 5.1 模型接入
- 使用开源 Rust 框架 `rig-core`，**锁定具体版本**；走 OpenAI Chat Completions 兼容协议 + 自定义 Base URL（兼容面最广）。
- 设置页字段：厂商预设、Base URL、模型名、API Key、HTTP 代理（可空，默认读系统 `HTTPS_PROXY`）、“测试连接”按钮。
- 内置预设（仅填充 Base URL 与推荐模型名，用户可改）：OpenAI、DeepSeek、通义千问（DashScope 兼容模式）、Moonshot / Kimi、智谱 GLM、Ollama 本地、自定义。
- 模型必须支持 function calling；“测试连接”需验证一次带工具的调用。

### 5.2 能力（工具）与权限分级

| 级别 | 工具 | 执行策略 |
|---|---|---|
| T0 只读 | `list_servers`（别名、地址、连接状态、RTT）、`get_server_status(alias)`（CPU / 内存 / 磁盘 / 网络 / GPU / 负载 / uptime 摘要）、`list_containers(alias)`、`list_ports(alias)`、`get_container_logs(alias, container, tail)`、`diagnose(alias, kind, target?)` | **自动执行**，对话中以折叠卡片展示调用与结果 |
| T0 只读 | `reconnect_server(alias)` | 自动执行（无副作用） |
| T1 预设变更 | `container_action(alias, container, start\|stop\|restart)`、`service_action(alias, unit, start\|stop\|restart)`、`delete_server(alias)` | **弹确认卡**后执行 |
| T1 预设变更 | `add_server(host, port, user, alias?, note?)` | 不经模型传密码：打开现有“添加服务器”弹窗并预填字段，**密码由用户在本地弹窗输入**，复用 `provision_new_server_pipeline`。弹窗本身即等同确认（不再另弹确认卡）。工具**挂起等待结果**：用户提交且流程结束 → 返回成功（含别名）/失败原因；用户关闭弹窗或 `AgentCancel` → 返回“用户取消”。等待时间不计入 12 轮上限；Agent 打开的弹窗需带来源标记，以区分用户手动打开的弹窗（后者不回传）。（实现者决定，已记录） |
| T2 任意命令 | `run_shell(alias, command, reason)` | **每条都弹确认卡**；命中高危规则时标红并需二次确认 |

- `diagnose` 的 `kind` 为固定白名单，每个映射到一条预置只读命令，例如：`disk_usage`(`df -h`)、`top_processes`(`ps` 按 CPU / 内存排序前 N)、`memory`(`free -h`)、`service_status`(`systemctl status <unit>`)、`journal`(`journalctl -u <unit> -n N --no-pager`)、`dmesg_tail`、`listening_ports`(`ss -tulnp`)、`docker_inspect`。`target` 参数（unit / 容器名）需做字符白名单校验，防止命令注入。
- 状态类工具读取后端已有的实时采样数据，不额外发起远端命令。
- 高危规则（初版，正则匹配）：`rm -rf`/`rm -fr`、`mkfs`、`dd ... of=`、`shutdown`/`reboot`/`poweroff`/`halt`/`init 0|6`、写入 `/dev/sd*`/`/dev/nvme*`、fork bomb、`chmod/chown -R ... /`、`userdel`、`iptables -F`/`nft flush`、停止或禁用 `ssh`/`sshd`、`docker system prune`、`kill -9 1`。
- 确认卡内容：目标服务器、动作或完整命令、模型给出的理由、风险等级；按钮“执行”/“拒绝”。拒绝时向模型返回“用户拒绝执行”，由模型继续回复。

### 5.3 远程执行
- 复用每个节点现有的已认证 `russh` 会话：后端新增共享会话表（类似现有 `SharedDockerClients`），节点上线时登记、断线时移除；每条命令新开 exec channel，非交互、不分配 PTY。
- 以 `~/.ssh/config` 中配置的用户身份执行；默认超时 60 秒（可在调用参数中指定，上限 300 秒）；采集 stdout / stderr / 退出码。
- **超时 / 取消必须终止远端进程**（实现者决定，已记录）：实际执行时用包装形如 `setsid sh -c 'echo PGID; exec timeout -k 5 <N> sh -c <原始命令>'`（具体写法实现者定，注意单引号转义）；超时由远端 `timeout` 保证终止，`AgentCancel` 时另开 exec 执行 `kill -TERM -<PGID>`（必要时 `-KILL`）。高危规则匹配、确认卡展示、审计记录均使用**原始命令**，确认卡附注“将以 N 秒超时保护执行”。远端缺少 `timeout`/`setsid` 时退化为只关闭 channel，并在结果与审计中注明“远端进程可能仍在运行”。
- 返回给模型的输出截断到约 16 KB（保留头尾并注明截断）；UI 中可展开查看完整输出。
- 节点离线时工具直接返回错误说明，不尝试新建连接。

### 5.4 后端集成
- Agent 运行时放在现有后端（`start_backend_stream` 所在 tokio 运行时）中，与 UI 通过新增的 `BackendCommand` / `BackendEvent` 通信：
  - 命令：`AgentPrompt { text }`、`AgentConfirm { request_id, approve }`、`AgentCancel`、`AgentReset`、`AgentSaveSettings(..)`、`AgentTestConnection`。
  - 事件：`AgentTextDelta`/`AgentText`、`AgentToolStarted`、`AgentConfirmRequest`、`AgentToolFinished`、`AgentTurnFinished`、`AgentError`。
- 后端新增共享的节点最新快照表（SystemInfo、最新 HostMetricsSample、DockerSnapshot、端口拓扑），在现有发送 `NodeHostUpdated` / `NodeDockerUpdated` 处同步更新，供 T0 工具读取。
- 需要确认的工具在执行函数内部挂起，等待 UI 回传 `AgentConfirm`（oneshot channel）；取消时视为拒绝并终止本轮。
- 单次用户提问最多 12 轮模型调用（防止循环）；同一时间只运行一个 Agent 会话。
- Agent 必须运行在独立 spawn 的任务中，不得在现有命令循环里内联 await；删除 / 重连服务器通过向 `cmd_tx` 发送现有 `DeleteServer` / `ReconnectNode` 命令完成（命令循环拥有 `node_tasks`）。`delete_server` 确认卡附带现有 `DeletionPlan`（将移入回收站的密钥等）。

### 5.5 上下文与提示词
- 系统提示词（中文）包含：角色说明、权限规则（变更操作必须调用工具并等待确认，不得声称已执行未执行的操作）、当前服务器清单（别名 / 地址 / 在线状态）。详细指标通过工具按需获取。
- 对话历史保存在内存，`AgentReset` 清空；v1 不跨重启持久化对话。

### 5.6 界面
- 顶栏新增“运维助手”按钮，打开右侧可折叠对话面板（与现有日志抽屉同级的浮层，不遮挡左侧节点列表）。
- 面板内：消息流（用户 / 助手文本、工具调用折叠卡、确认卡）、输入框、发送 / 停止按钮、清空会话、设置入口。
- 未配置 API Key 时面板显示引导，直接跳到设置。

```
┌ 顶栏 ─────────────────────────────── [运维助手] ┐
│ 节点列表 │   概览 / 容器 / 端口      │ 运维助手      ✕ │
│          │                          │ 你：哪台机器磁盘快满了？ │
│          │                          │ ▸ get_server_status ×2 │
│          │                          │ 助手：aliyun-new / 占 91% │
│          │                          │ ┌ 需要确认 ─────────┐ │
│          │                          │ │ tencent-old       │ │
│          │                          │ │ $ docker restart … │ │
│          │                          │ │ [执行]  [拒绝]    │ │
│          │                          │ └───────────────────┘ │
│          │                          │ [输入…]        [发送] │
└──────────┴──────────────────────────┴───────────────────────┘
```

### 5.7 配置、密钥与审计
- 非敏感配置：`<config_dir>/prism-dock/agent.json`（与现有 `ui_prefs.json` 同目录）。
- API Key：存入系统凭据库（`keyring` crate：Windows 凭据管理器 / macOS 钥匙串 / Linux Secret Service）；不可用时回退到 `agent.json` 并在设置页提示“明文存储”。
- 审计日志：`<config_dir>/prism-dock/agent_audit.jsonl`，每次工具调用一行：时间、服务器、工具、参数、用户决定（自动 / 同意 / 拒绝）、退出码、输出摘要（截断）。
- 设置页显式提示：服务器状态、日志、命令输出会发送给所配置的模型厂商（已自动打码常见敏感信息）。

### 5.8 敏感信息打码（用户已确认采用）
- 所有工具结果在**发送给模型之前**经过统一打码函数；UI 中用户看到完整原文，审计日志存打码后版本。
- 打码范围（初版）：PEM 私钥块（`-----BEGIN ... PRIVATE KEY-----` 至 `-----END ...-----`）、OpenSSH 私钥块、形如 `KEY=VALUE` / `"key": "value"` / `key: value` 且键名含 `PASSWORD`/`PASSWD`/`PWD`/`SECRET`/`TOKEN`/`API_KEY`/`APIKEY`/`ACCESS_KEY`/`PRIVATE_KEY`/`CREDENTIAL`（不区分大小写）的值、AWS AccessKey（`AKIA[0-9A-Z]{16}`）、阿里云 AccessKey（`LTAI[0-9A-Za-z]{12,20}`）、`Bearer <token>`、URL 中的 `user:password@`、`sk-` 开头的长密钥。替换为 `***`（保留键名）。
- 打码是尽力而为的防泄露措施，系统提示词告知模型“`***` 为已隐藏的敏感值，不要尝试读取私钥或密码文件”。

### 5.9 基线
- 先将已完成的 GPU 监控改动作为独立提交，再在其上开发本功能；完成后推送到 GitHub（用户要求）。

## 6. 留给实现者决定

- `rig-core` 具体版本与对应 API 写法（文档显示主干 API 变化较快，以锁定版本的 docs.rs 为准）；若锁定版本无法在工具内挂起等待确认，可在不改变本设计行为的前提下，用框架的底层 completion 接口自写工具循环。
- 是否流式输出文本（有则更好，非必须）。
- 消息卡片具体样式、面板宽度、折叠交互。
- 输出截断与超时的具体数值微调、高危规则的具体正则写法。
- 模块拆分（建议新增 `src/agent/` 目录：`config.rs`、`tools.rs`、`exec.rs`、`runtime.rs`、`risk.rs`）。
