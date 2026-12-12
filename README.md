<div align="center">
  <img src="assets/logo.png" alt="PrismDock Logo" width="138" height="138" />

  <h1>PrismDock（棱镜监控）</h1>

  <p>
    <strong>100% Pure Rust · Agentless SSH Multi-Server Hardware, Docker & Port Topology Real-Time Monitor</strong><br/>
    <strong>纯 Rust 无侵入（零远端部署）多服务器硬件、容器编排与全量端口拓扑实时监控桌面软件</strong>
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
    <img src="https://img.shields.io/badge/Built%20With-Rust%20%2B%20Iced%200.14-0060DE?style=flat-square" alt="Built with Rust" />
  </p>

  <p>
    <a href="#-下载与安装--downloads">📥 下载安装包 (Downloads)</a> •
    <a href="#-核心特性">✨ 核心特性</a> •
    <a href="#-key-features-english">🌍 English Guide</a> •
    <a href="#-本地编译--build-from-source">🛠️ 源码构建</a> •
    <a href="#-开源协议--license">📄 MIT License</a>
  </p>
</div>

---

## 📥 下载与安装 / Downloads

前往 [**GitHub Releases 最新版本下载页 ➔**](https://github.com/fengkaiwen/prism-dock/releases/latest) 获取适用于你操作系统的预编译安装包（单文件原生架构，无 WebView 依赖、无 Electron 内存膨胀）：

| 操作系统 (OS) | 芯片架构 (Arch) | 安装包下载 (Release Asset) | 安装与运行说明 |
| :--- | :--- | :--- | :--- |
| **Windows 10 / 11** | `x86_64` (64-bit) | [**`prism-dock-windows-x86_64.zip`**](https://github.com/fengkaiwen/prism-dock/releases/latest) | 解压后直接双击运行 `prism-dock.exe`（自动读取 `%USERPROFILE%\.ssh\config`） |
| **macOS (Apple Silicon)** | `M1 / M2 / M3 / M4` (`aarch64`) | [**`PrismDock-macos-aarch64.dmg`**](https://github.com/fengkaiwen/prism-dock/releases/latest) | 打开 `.dmg` 将 `PrismDock.app` 拖入 `Applications`（首次打开若提示未签名见下方说明） |
| **macOS (Intel)** | `x86_64` | [**`PrismDock-macos-x86_64.dmg`**](https://github.com/fengkaiwen/prism-dock/releases/latest) | 打开 `.dmg` 将 `PrismDock.app` 拖入 `Applications` |
| **Linux (Ubuntu / Debian)** | `x86_64` (`amd64`) | [**`prism-dock_<version>_amd64.deb`**](https://github.com/fengkaiwen/prism-dock/releases/latest) | 执行 `sudo dpkg -i prism-dock_*_amd64.deb`，即可从桌面应用菜单或终端 `prism-dock` 启动 |
| **Linux (通用绿色版)** | `x86_64` | [**`prism-dock-linux-x86_64.tar.gz`**](https://github.com/fengkaiwen/prism-dock/releases/latest) | 解压后直接运行 `./prism-dock` |

> **macOS 首次运行提示**：由于开源免费构建未绑定付费 Apple Developer 证书，macOS 首次打开若弹出 Gatekeeper 提示，在终端执行一行 `xattr -cr /Applications/PrismDock.app` 即可正常启动。

---

## ✨ 核心特性

1. **远端零部署、零副作用（100% Agentless SSH）**
   - 直接读取本机 `~/.ssh/config`（Windows 为 `%USERPROFILE%\.ssh\config`），自动过滤 `github.com` 等代码托管条目，原生支持私钥文件、RSA SHA-2 协商与系统 `ssh-agent`。
   - **无需在远端服务器安装任何 Agent 程序、无需修改任何服务端配置、无需额外开放任何公网监控端口**，全程只读安全采样。

2. **单连接并行双通道架构（不刷爆远端 `auth.log`）**
   - **通道 1（常驻只读 POSIX 流）**：每台服务器仅维持 1 条加密 SSH 长连接，通过单一持久 `sh` 通道每 2 秒推送 `/proc` 差值指标（CPU 总占用与分核、Load 负载、RAM/Cache/Swap、物理网卡上下行实时吞吐、磁盘块读写速率与分区容量）及 `ss -H -tulnp` + `/proc/<pid>/cgroup`。
   - **通道 2（`direct-streamlocal` 内存级 Docker Socket 隧道）**：通过 SSH 原生隧道桥接远端 `/var/run/docker.sock` 对接 `bollard`，自动动态协商 Docker API 版本（无缝兼容 Docker 20 ~ Docker 29+）。
   - **通道 3（按需容器实时日志流）**：仅在点开某个容器的「实时日志」抽屉时开启 `stdout/stderr` 追踪流（支持关键字过滤与暂停锁定），关闭抽屉立即释放带宽。

3. **「端口 ↔ 容器 ↔ 运行服务」三方深度关联引擎**
   - **攻克 `network_mode: host` 端口盲区**：常规 Docker 面板无法显示 `--network host` 容器占用的端口；PrismDock 通过宿主机 `ss` 监听 PID 反查 `/proc/<pid>/cgroup` 容器 ID，精准定位 Host 网络容器实际监听的全部 TCP/UDP 端口。
   - **四级暴露范围与角色识别**：自动按 Docker Compose 项目聚合容器，提取容器内真实运行主进程（越过 `entrypoint.sh` 识别真实二进制进程），并清晰标记 **`[公网映射]`**、**`[Host直出]`**、**`[本机回环]`**、**`[容器内网]`** 与 **`[宿主机原生服务]`**。

4. **内置密钥全生命周期管理（一键配对 & 安全回收删除）**
   - **一键生成密钥并免密直连**：填入新服务器 IP、端口、用户名与一次性登录密码，自动在本地生成专属 `Ed25519` 公私钥对（`0600`）、通过密码登录幂等部署远端 `~/.ssh/authorized_keys`（密码内存即焚不落盘）、写入 `~/.ssh/config` 并热接入实时监控（不中断现有在线节点的 30 分钟历史曲线）。
   - **共享私钥保护与回收站删除**：清理废弃/离线服务器时自动扫描全局 `config` 引用关系，保护被多机或 GitHub 共用的私钥及 `id_ed25519` 等主密钥不被误删；被删配置与独占密钥自动备份至 `~/.ssh/.rs-monitor-trash/`。

5. **Apple Liquid Glass 无边框液态毛玻璃桌面体验**
   - 基于纯 Rust `iced 0.14` GPU 硬件加速（Vulkan / Metal / DX12）渲染，支持无边框 `18px` 大圆角真透明窗口、macOS 红黄绿交通灯控制、顶栏拖拽与八向边缘缩放。
   - 采用克制精致的 **`macOS Classic` 原生亮色 / 暗色双模式** 与 **液态玻璃透光度实时滑条（42%–98%）**，支持关闭窗口最小化常驻系统托盘。

6. **GPU 加速卡监控（同样零部署）**
   - 远端有 `nvidia-smi` 即自动采集 NVIDIA GPU 利用率 / 显存 / 温度 / 功耗 / 风扇，并把 GPU 计算进程关联到所属 Docker 容器；AMD 显卡直接读取 `amdgpu` sysfs。

7. **自然语言运维助手（自带 API Key）**
   - 顶栏「✦ 运维助手」打开右侧对话面板，用中文描述即可查询状态、管理容器 / systemd 服务、新建 / 删除服务器、执行任意 shell 命令。
   - 基于开源 Rust 框架 [`rig`](https://github.com/0xPlaygrounds/rig)，走 OpenAI 兼容接口：内置 DeepSeek / 通义千问 / Kimi / 智谱 GLM / OpenAI / Ollama 预设，也可自定义 Base URL 与模型（需支持 function calling）；API Key 存入系统凭据库，可配置 HTTP 代理。
   - **权限分级**：只读查询自动执行；重启 / 停止容器与服务、删除服务器、任意命令**逐条弹确认卡**，`rm -rf` / `mkfs` / `dd` / 关机等高危命令标红并需二次确认；命令以远端 `timeout` 保护执行，超时或点「停止」会终止远端进程组。
   - **隐私**：添加服务器时密码只在本地弹窗输入，永不发送给模型；工具输出发送前自动打码私钥 / 密码 / Token / AccessKey；所有工具调用记录在本地 `agent_audit.jsonl`（与 `ui_prefs.json` 同目录）。

---

## 🌍 Key Features (English)

**PrismDock** is a 100% pure-Rust, native GPU-accelerated desktop application (`iced 0.14` + `russh` + `bollard`) for monitoring all your SSH-paired Linux servers in real time—with **zero remote agent installation** and **zero extra open ports**.

- **Zero-Footprint Dual-Channel Telemetry**: Reuses a single persistent SSH connection per host—streaming `/proc`, `df`, `ss -H -tulnp`, and `/proc/<pid>/cgroup` on Channel 1 while tunneling remote `/var/run/docker.sock` via `direct-streamlocal@openssh.com` on Channel 2 (with automatic Docker Engine API version negotiation) and streaming live container `stdout/stderr` logs on demand on Channel 3.
- **3-Way Port–Container–Service Correlation**: Correlates host listening sockets (`ss`) + `cgroup` container IDs + Docker `Inspect/Top` processes to uncover ports bound by `network_mode: host` containers, group Docker Compose stacks, and distinguish **Public**, **Host-Direct**, **Loopback**, **Bridge-Internal**, and **Native Host Services**.
- **1-Click SSH Key Pairing & Safe Removal**: Built-in `Ed25519` keypair generator + one-time password bootstrap (`authorized_keys` deployment with immediate in-memory password scrubbing), plus shared-key-aware node removal backed by `~/.ssh/.rs-monitor-trash/`.
- **Frameless Apple Liquid Glass UI**: Native `macOS Classic` Light/Dark mode toggle, adjustable glass translucency slider, 30-minute interactive crosshair telemetry area charts, and native system tray integration across Windows, macOS, and Linux.
- **GPU Monitoring**: NVIDIA via `nvidia-smi` (with per-process container attribution) and AMD via `amdgpu` sysfs, still agentless.
- **Natural-Language Ops Assistant (bring your own key)**: Built on the open-source [`rig`](https://github.com/0xPlaygrounds/rig) framework against any OpenAI-compatible endpoint (DeepSeek, Qwen, Kimi, GLM, OpenAI, Ollama, custom). Read-only queries run automatically; every state-changing action and arbitrary shell command requires an explicit click (high-risk commands need a second confirmation), runs under a remote `timeout` guard, and is logged to a local redacted audit file. Secrets are masked before tool output reaches the model; server passwords never do.

---

## 🛠️ 本地编译 / Build from Source

确保已安装 [Rust Stable 工具链](https://rustup.rs/)（`rustc >= 1.89`）：

```bash
git clone https://github.com/fengkaiwen/prism-dock.git
cd prism-dock

# 运行单元测试
cargo test

# 编译并运行优化后的原生 Release 版本
cargo build --release
./target/release/prism-dock
```

---

## 📄 开源协议 / License

本项目采用完全自由开源的 [**MIT License**](./LICENSE) 发布。你可以自由使用、修改、分发及用于商业或个人用途。

Copyright © 2026 [fengkaiwen](https://github.com/fengkaiwen). Released under the MIT License.
