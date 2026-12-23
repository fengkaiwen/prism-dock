<div align="center">
  <img src="assets/logo.png" alt="PrismDock Logo" width="138" height="138" />

  <h1>PrismDock（棱镜监控）</h1>

  <p>
    <strong>Tauri v2 (Rust + TypeScript) · Agentless SSH Multi-Server Hardware, GPU, Docker &amp; Port Topology Monitor</strong><br/>
    <strong>轻量原生桌面（零远端部署）多服务器硬件、GPU、容器编排、全量端口拓扑与自然语言运维桌面软件</strong>
  </p>

  <p>
    <a href="https://github.com/fengkaiwen/prism-dock/releases/latest">
      <img src="https://img.shields.io/github/v/release/fengkaiwen/prism-dock?style=flat-square&label=Latest%20Release&color=0060DE" alt="Latest Release" />
    </a>
    <a href="https://github.com/fengkaiwen/prism-dock/actions/workflows/release.yml">
      <img src="https://img.shields.io/github/actions/workflow/status/fengkaiwen/prism-dock/release.yml?style=flat-square&label=Cross-Platform%20Build" alt="Build Status" />
    </a>
    <a href="./LICENSE">
      <img src="https://img.shields.io/badge/License-MIT-16A34A?style=flat-square" alt="MIT License" />
    </a>
    <img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-475569?style=flat-square" alt="Platforms" />
    <img src="https://img.shields.io/badge/Built%20With-Tauri%20v2%20(Rust%20%2B%20TypeScript)-0060DE?style=flat-square" alt="Built with Tauri v2" />
  </p>

  <p>
    <a href="#-下载与安装--downloads">📥 下载安装包 (Downloads)</a> •
    <a href="#-核心特性">✨ 核心特性</a> •
    <a href="#-架构总览--architecture">🏗️ 架构总览</a> •
    <a href="#-key-features-english">🌍 English Guide</a> •
    <a href="#-本地编译--build-from-source">🛠️ 源码构建</a> •
    <a href="#-开源协议--license">📄 MIT License</a>
  </p>
</div>

---

## 📥 下载与安装 / Downloads

前往 [**GitHub Releases 最新版本下载页 ➔**](https://github.com/fengkaiwen/prism-dock/releases/latest) 获取适用于你操作系统的预编译安装包（Tauri v2 纯本地桌面单文件架构，复用系统自带 WebView，无 Electron 浏览器内核膨胀，Windows 便携单文件约 **15–16 MB**）：

| 操作系统 (OS) | 芯片架构 (Arch) | 安装包下载 (Release Asset) | 安装与运行说明 |
| :--- | :--- | :--- | :--- |
| **Windows 10 / 11** | `x86_64` (64-bit) | [**`prism-dock-windows-x86_64.zip`**](https://github.com/fengkaiwen/prism-dock/releases/latest) | 解压后直接双击运行 `prism-dock.exe`（自动读取 `%USERPROFILE%\.ssh\config`，复用系统 WebView2） |
| **macOS (Apple Silicon)** | `M1 / M2 / M3 / M4` (`aarch64`) | [**`PrismDock-macos-aarch64.dmg`**](https://github.com/fengkaiwen/prism-dock/releases/latest) | 打开 `.dmg` 将 `PrismDock.app` 拖入 `Applications`（首次打开若提示未签名见下方说明） |
| **macOS (Intel)** | `x86_64` | [**`PrismDock-macos-x86_64.dmg`**](https://github.com/fengkaiwen/prism-dock/releases/latest) | 打开 `.dmg` 将 `PrismDock.app` 拖入 `Applications` |
| **Linux (Ubuntu / Debian)** | `x86_64` (`amd64`) | [**`prism-dock_<version>_amd64.deb`**](https://github.com/fengkaiwen/prism-dock/releases/latest) | 执行 `sudo dpkg -i prism-dock_*_amd64.deb`，即可从桌面应用菜单或终端 `prism-dock` 启动 |
| **Linux (通用绿色版)** | `x86_64` | [**`prism-dock-linux-x86_64.tar.gz`**](https://github.com/fengkaiwen/prism-dock/releases/latest) | 解压后直接运行 `./prism-dock` |

> **macOS 首次运行提示**：由于开源免费构建未绑定付费 Apple Developer 证书，macOS 首次打开若弹出 Gatekeeper 提示，在终端执行一行 `xattr -cr /Applications/PrismDock.app` 即可正常启动。

---

## ✨ 核心特性

1. **远端零部署、零副作用（100% Agentless SSH + `ProxyJump` + TOFU 安全基线）**
   - 直接读取并监听本机 `~/.ssh/config`（Windows 为 `%USERPROFILE%\.ssh\config`）变动自动热同步，自动过滤 `github.com` 等代码托管条目；原生支持私钥文件、RSA SHA-2 协商、系统 `ssh-agent`、`ProxyJump` 多跳跳板机与 `HostKeyAlias` 多线路自动回退。
   - 内置 `known_hosts` 主机密钥 **TOFU 校验与变更防中间人拦截**；无需在远端服务器安装任何 Agent、无需开放额外公网监控端口。

2. **单连接并行多通道 & 低开销采集引擎**
   - **通道 1（单 `awk` 常驻只读 POSIX 流）**：每台服务器仅维持 1 条加密 SSH 长连接，通过单进程 `awk` 流式推送 `/proc` 差值指标（CPU 总占用与分核、Load 负载、RAM/Cache/Swap、物理网卡上下行吞吐、磁盘读写速率与容量）及限流缓存的 `ss -H -tulnp` + `/proc/<pid>/cgroup`。
   - **通道 2（`direct-streamlocal` Docker Socket 隧道）**：通过 SSH 原生隧道桥接远端 `/var/run/docker.sock` 对接 `bollard`（含 `inspect`/`stats`/`top` 缓存限流，自动协商兼容 Docker 20 ~ Docker 29+）。
   - **通道 3（按需容器实时日志流）**：仅在打开某容器的「实时日志」抽屉时开启 `stdout/stderr` 追踪流（支持关键字过滤、暂停滚动、一键复制），关闭抽屉立即释放连接与带宽。
   - **托盘省电模式**：窗口隐藏到系统托盘后，自动将所有节点降频至 60 秒低频巡检，大幅降低远端与本机资源占用。

3. **「端口 ↔ 容器 ↔ 运行服务」三方深度关联引擎**
   - **攻克 `network_mode: host` 端口盲区**：融合宿主机 `ss` 监听 PID、`/proc/<pid>/cgroup` 容器 ID 与 Docker `Inspect/Top` 进程，精准定位 Host 网络容器占用的全部 TCP/UDP 端口。
   - **四级暴露范围与角色识别**：按 Docker Compose 项目自动聚合容器，越过 `entrypoint.sh` 识别真实运行主进程，清晰标记 **`[公网映射]`**、**`[Host直出]`**、**`[本机回环]`**、**`[容器内网]`** 与 **`[宿主机原生服务]`**，支持搜索与暴露级别筛选。

4. **GPU 加速卡监控（零部署）**
   - 远端存在 `nvidia-smi` 即自动采集 NVIDIA GPU 利用率 / 显存 / 温度 / 功耗 / 风扇，并将 GPU 计算进程精准关联到所属 Docker 容器；AMD 显卡自动读取 `amdgpu` sysfs。

5. **健康引擎、持久化历史与多通道告警**
   - 内置节点健康评估引擎（正常 / 预警 / 异常分级、OOM 与容器重启检测、系统盘写满天数预测）及本地持久化存储，支持 **5 分钟 / 30 分钟 / 24 小时 / 7 天** `uPlot` 交互式悬停趋势图与 24 小时事件时间线。
   - 支持应用内健康告警、系统托盘状态红黄绿徽标，以及 **企业微信 / 钉钉（加签）/ 飞书（加签）** 群机器人 Webhook 告警与静默冷却（不弹系统桌面通知窗，零桌面打扰）。

6. **简洁 / 专业双视图、确定性一键修复与新手接入引导**
   - 顶部一键切换 **「简洁视图 (Simple View)」**（面向非技术用户的白话状态卡与应用卡片）和 **「专业视图 (Pro View)」**（完整曲线、分核、容器与端口拓扑）。
   - 故障条目关联零 LLM 的确定性 **「一键修复 (Quick Fix)」**（重启异常容器/Compose 栈并设自启、安全清理磁盘空间等，附白话影响说明）与自动脱敏 **「一键求助」** 诊断包。
   - **密钥全生命周期管理**：新增服务器内置云厂商（阿里云 / 腾讯云 / 华为云 / AWS）安全组引导、智能粘贴 `ssh -p 2222 root@ip` 解析、一次性密码 / `.pem` 私钥 / `keyboard-interactive` 登录配对（密码内存即焚不落盘），以及带共享密钥保护与 **一键撤销删除** 的安全回收站（`~/.ssh/.rs-monitor-trash/`）。

7. **客户 / 运维双模式、可撤销远程协助与内网反向中继**
   - 同一桌面端支持 **「客户模式 (Customer)」** 与 **「运维模式 (Operator)」**（支持绑定码 `PRISM-BIND-V1:...` 或编译期预置厂商配置）。
   - **可撤销远程协助**：客户可一键开启或随时撤销服务商的临时 SSH 授权（基于 `authorized_keys` 专属标签，零远端 Agent），并可随时查看远端透明操作审计（`~/.prismdock/vendor-audit.log`）与系统 SSH 登录记录。
   - **内网反向中继隧道**：无公网 IP 的内网服务器只需客户打开桌面端，即可经由服务商中继主机建立反向 SSH Unix Socket 隧道，运维端自动发现并直连协助（中继端初始化脚本见 [`scripts/setup-relay-server.sh`](./scripts/setup-relay-server.sh)）。

8. **自然语言运维助手（自带 API Key）**
   - 顶栏「✦ 运维助手」展开右侧对话抽屉，内置轻量原生 OpenAI 兼容客户端（基于 `reqwest`，零多余厂商 SDK）：预设 DeepSeek / 通义千问 / Kimi / 智谱 GLM / OpenAI / Ollama，支持自定义 Base URL / 模型与代理（国内接口默认自动直连，API Key 加密存入系统凭据库）。
   - **白名单优先风控 & 白话确认卡**：只读诊断自动执行；写操作与 shell 命令逐条弹出白话确认卡（说明“会做什么 / 业务影响 / 能否撤销”），高危命令标红并需二次点击确认；支持后台分离长任务（detached jobs）、Markdown 渲染、敏感凭据自动打码与本地审计日志（`agent_audit.jsonl`）。

9. **Apple Liquid Glass 无边框液态毛玻璃桌面体验**
   - 基于 **Tauri v2**（Rust 后端 + React 19 / TypeScript / Tailwind CSS v4 前端）实现无边框圆角透明窗口、macOS 交通灯控制、全空白区拖拽、**`macOS Classic` 亮/暗双模式** 与 **42%–98% 玻璃透光度实时滑条**，支持关闭窗口最小化常驻系统托盘。

---

## 🏗️ 架构总览 / Architecture

PrismDock 是**纯本地桌面客户端软件**（客户端与运维管理端均在同一单文件桌面应用中运行，无需部署 Web 后台）：

```text
prism-dock/
├── crates/prism-core/   # 纯无 GUI 的 Rust 核心引擎（SSH / ProxyJump / Docker / GPU / 健康告警 / 中继 / AI Agent）
├── src-tauri/           # Tauri v2 薄桌面壳层（进程内 IPC 桥接、状态镜像、跨平台系统托盘、无边框窗口）
├── ui/                  # TypeScript + React 19 + Tailwind v4 + Zustand + uPlot 前端（编译时静态内嵌进二进制）
└── scripts/             # 可选的内网中继主机一键配置脚本（setup-relay-server.sh）
```

---

## 🌍 Key Features (English)

**PrismDock** is a lightweight, single-binary desktop application built with **Tauri v2 (Rust core + TypeScript/React UI)** for real-time SSH server, GPU, Docker, and port topology monitoring—with **zero remote agent installation** and **zero extra open ports**.

- **Zero-Footprint Dual-Channel Telemetry & P7 Performance**: Single-`awk` streaming host telemetry (`/proc`, `df`, throttled `ss -H -tulnp` & `cgroup` cache), tunneled `/var/run/docker.sock` via `direct-streamlocal@openssh.com` (cached `inspect/stats/top`, automatic Docker API negotiation), on-demand container logs, native SSH `ProxyJump` + `HostKeyAlias` route fallback, `known_hosts` TOFU verification, and automatic 60s low-frequency patrol when hidden to tray.
- **3-Way Port–Container–Service Correlation & GPU Monitoring**: Uncovers ports bound by `network_mode: host` containers, groups Docker Compose stacks, classifies exposure scopes (**Public**, **Host-Direct**, **Loopback**, **Bridge-Internal**, **Native**), and monitors NVIDIA (`nvidia-smi` with per-process container attribution) and AMD (`amdgpu` sysfs) GPUs agentlessly.
- **Health Engine, Persistent History & Multi-Channel Alerts**: Built-in health evaluation, disk-full forecasting, persistent local metrics/events (5m / 30m / 24h / 7d interactive `uPlot` charts), in-app/tray status badges, and WeCom / DingTalk / Feishu webhooks.
- **Simple/Pro Dual Views, Deterministic Quick-Fix & Onboarding**: Plain-language Simple View with deterministic one-click fixes & redacted diagnostic help packets, cloud provider onboarding guides, smart `ssh ...` paste parsing, password / `.pem` / `keyboard-interactive` key bootstrap, and undoable shared-key-safe node removal.
- **Customer / Operator Dual Modes & Intranet Reverse Relay**: Binding codes (`PRISM-BIND-V1:...`), revocable `authorized_keys`-tagged remote assistance with server-side audit logs, and zero-agent intranet reverse Unix-socket relay tunneling.
- **Built-In Natural-Language Ops Assistant (BYOK)**: Lightweight native OpenAI-compatible client (`reqwest`, no bloated multi-provider SDKs) supporting DeepSeek, Qwen, Kimi, GLM, OpenAI, Ollama, and custom endpoints, with allowlist-first risk gating, plain-Chinese confirmation cards (two-step for high risk), detached background jobs, secret redaction, and local audit logs.

---

## 🛠️ 本地编译 / Build from Source

确保已安装：
- [Rust Stable 工具链](https://rustup.rs/)（`rustc >= 1.89`）
- [Node.js](https://nodejs.org/)（`>= 20`）
- **Linux 额外系统依赖**（Ubuntu / Debian）：`sudo apt install libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`

```bash
git clone https://github.com/fengkaiwen/prism-dock.git
cd prism-dock

# 1. 安装前端依赖并构建静态资源（编译时自动内嵌到桌面二进制中）
npm --prefix ui ci
npm --prefix ui run build

# 2. 运行 Rust 核心后端单元测试
cargo test -p prism-core

# 3. 编译并运行优化后的单文件 Release 桌面程序（自动开启 LTO 与 strip 瘦身）
cargo build --release -p prism-dock
./target/release/prism-dock

# 可选：无界面命令行实机采集验证模式
./target/release/prism-dock --verify-once
```

---

## 📄 开源协议 / License

本项目采用完全自由开源的 [**MIT License**](./LICENSE) 发布。你可以自由使用、修改、分发及用于商业或个人用途。

Copyright © 2026 [fengkaiwen](https://github.com/fengkaiwen). Released under the MIT License.
