//! Tool schema exposed to the model, argument parsing/validation and fixed command mapping.

use crate::agent::risk::is_safe_target;
use rig_core::completion::ToolDefinition;
use rig_core::message::ToolName;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Read-only, executed automatically.
    Auto,
    /// State-changing, requires an explicit user click.
    Confirm,
    /// Opens the local add-server dialog (password typed locally).
    AddServer,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToolInvocation {
    ListServers,
    ServerStatus { alias: String },
    Containers { alias: String },
    Ports { alias: String },
    ContainerLogs { alias: String, container: String, tail: u32 },
    Diagnose { alias: String, kind: String, target: Option<String>, lines: u32 },
    CheckWebsite { alias: String, url: String },
    DiskHogs { alias: String, path: String },
    SecurityCheck { alias: String },
    CheckBackgroundJob { alias: String, job_id: String, tail: u32 },
    Reconnect { alias: String },
    ContainerAction { alias: String, container: String, action: String },
    ComposeAction { alias: String, project: String, action: String },
    ServiceAction { alias: String, unit: String, action: String },
    StartBackgroundJob { alias: String, job_id: String, command: String, reason: String },
    DeleteServer { alias: String },
    AddServer { host: String, port: u16, user: String, alias: Option<String>, note: Option<String> },
    RunShell { alias: String, command: String, reason: String, timeout_secs: u64 },
}

pub const DIAGNOSE_KINDS: &[&str] = &[
    "disk_usage",
    "top_processes",
    "memory",
    "service_status",
    "journal",
    "dmesg_tail",
    "listening_ports",
    "docker_inspect",
    "uptime",
];

fn def(name: &str, desc: &str, params: Value) -> ToolDefinition {
    ToolDefinition::new(ToolName::new(name).expect("tool name"), desc, params)
}

fn alias_prop() -> Value {
    json!({"type": "string", "description": "服务器别名（来自 list_servers）"})
}

pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        def("list_servers", "列出所有已配置服务器及其连接状态、CPU/内存概况。", json!({"type": "object", "properties": {}})),
        def("get_server_status", "获取某台服务器的实时状态：CPU、负载、内存、Swap、磁盘分区、网络、GPU、运行时长、容器数。", json!({"type": "object", "properties": {"alias": alias_prop()}, "required": ["alias"]})),
        def("list_containers", "列出某台服务器上的 Docker 容器（状态、资源、Compose、端口映射）。", json!({"type": "object", "properties": {"alias": alias_prop()}, "required": ["alias"]})),
        def("list_ports", "列出某台服务器的监听端口及其所属进程/容器/暴露类型。", json!({"type": "object", "properties": {"alias": alias_prop()}, "required": ["alias"]})),
        def("get_container_logs", "读取某个容器最近的日志（只读）。", json!({"type": "object", "properties": {"alias": alias_prop(), "container": {"type": "string", "description": "容器名或 ID"}, "tail": {"type": "integer", "description": "行数，默认 200，最大 1000"}}, "required": ["alias", "container"]})),
        def("diagnose", "执行预置的只读诊断命令。kind 取值: disk_usage(磁盘占用), top_processes(CPU 占用前 20 进程), memory(内存), service_status(systemd 服务状态,需 target=服务名), journal(服务日志,需 target), dmesg_tail(内核日志), listening_ports(ss -tulnp), docker_inspect(容器状态/重启策略/端口,需 target=容器名), uptime。", json!({"type": "object", "properties": {"alias": alias_prop(), "kind": {"type": "string", "enum": DIAGNOSE_KINDS}, "target": {"type": "string", "description": "服务名或容器名（部分 kind 需要）"}, "lines": {"type": "integer", "description": "日志行数，默认 100，最大 500"}}, "required": ["alias", "kind"]})),
        def("check_website", "从服务器检查网站/接口可达性、HTTP 状态码、响应耗时以及 HTTPS 证书到期时间（只读）。", json!({"type": "object", "properties": {"alias": alias_prop(), "url": {"type": "string", "description": "http:// 或 https:// 开头的网址，例如 https://example.com 或 http://127.0.0.1:8080"}}, "required": ["alias", "url"]})),
        def("disk_hogs", "排查服务器磁盘空间、文件索引(inode)、占用最大的目录与超过 50MB 的大文件（只读）。", json!({"type": "object", "properties": {"alias": alias_prop(), "path": {"type": "string", "description": "扫描起点目录，默认 /"}}, "required": ["alias"]})),
        def("security_check", "执行基础安全巡检：SSH 安全配置、防火墙状态、近期暴力破解登录统计、公网监听端口与安全更新（只读）。", json!({"type": "object", "properties": {"alias": alias_prop()}, "required": ["alias"]})),
        def("compose_action", "启动/停止/重启整个 Docker Compose 应用组（需要用户确认）。", json!({"type": "object", "properties": {"alias": alias_prop(), "project": {"type": "string", "description": "Compose 应用组名称"}, "action": {"type": "string", "enum": ["start", "stop", "restart"]}}, "required": ["alias", "project", "action"]})),
        def("start_background_job", "在远端以后台独立进程方式执行耗时较长的命令（如 apt upgrade、大体积备份），断开 SSH 也不会中断（需要用户确认）。返回 job_id，之后用 check_background_job 查询进度。", json!({"type": "object", "properties": {"alias": alias_prop(), "command": {"type": "string", "description": "要在后台执行的完整 shell 命令"}, "reason": {"type": "string", "description": "向用户说明该后台任务的作用"}}, "required": ["alias", "command", "reason"]})),
        def("check_background_job", "查询此前用 start_background_job 启动的远端后台长任务状态与最新输出日志（只读）。", json!({"type": "object", "properties": {"alias": alias_prop(), "job_id": {"type": "string", "description": "任务 ID（如 job_1700000000）"}, "tail": {"type": "integer", "description": "日志行数，默认 60，最大 300"}}, "required": ["alias", "job_id"]})),
        def("reconnect_server", "让 PrismDock 重新连接某台服务器的 SSH 监控会话。", json!({"type": "object", "properties": {"alias": alias_prop()}, "required": ["alias"]})),
        def("container_action", "启动/停止/重启某个 Docker 容器（需要用户确认）。", json!({"type": "object", "properties": {"alias": alias_prop(), "container": {"type": "string"}, "action": {"type": "string", "enum": ["start", "stop", "restart"]}}, "required": ["alias", "container", "action"]})),
        def("service_action", "启动/停止/重启某个 systemd 服务（需要用户确认；非 root 用户使用 sudo -n）。", json!({"type": "object", "properties": {"alias": alias_prop(), "unit": {"type": "string", "description": "服务名，如 nginx 或 nginx.service"}, "action": {"type": "string", "enum": ["start", "stop", "restart"]}}, "required": ["alias", "unit", "action"]})),
        def("delete_server", "从 PrismDock 与 ~/.ssh/config 删除一台服务器（需要用户确认；专属密钥移入回收站）。", json!({"type": "object", "properties": {"alias": alias_prop()}, "required": ["alias"]})),
        def("add_server", "添加一台新服务器：打开添加服务器弹窗并预填信息，登录密码由用户在本地弹窗输入（不要向用户索要密码）。等待用户完成后返回结果。", json!({"type": "object", "properties": {"host": {"type": "string", "description": "IP 或域名"}, "port": {"type": "integer", "description": "默认 22"}, "user": {"type": "string", "description": "默认 root"}, "alias": {"type": "string"}, "note": {"type": "string", "description": "备注"}}, "required": ["host"]})),
        def("run_shell", "在某台服务器上执行任意 shell 命令（每次都需要用户确认）。优先使用其它专用工具；非交互执行，不支持需要输入密码的 sudo。", json!({"type": "object", "properties": {"alias": alias_prop(), "command": {"type": "string", "description": "完整 shell 命令"}, "reason": {"type": "string", "description": "向用户说明为什么要执行"}, "timeout_secs": {"type": "integer", "description": "超时秒数，默认 60，最大 300"}}, "required": ["alias", "command", "reason"]})),
    ]
}

fn s_req(args: &Value, k: &str) -> Result<String, String> {
    args.get(k)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("缺少必填参数 `{}`", k))
}

fn s_opt(args: &Value, k: &str) -> Option<String> {
    args.get(k)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn n_opt(args: &Value, k: &str) -> Option<u64> {
    let v = args.get(k)?;
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn safe(field: &str, v: String) -> Result<String, String> {
    if is_safe_target(&v) {
        Ok(v)
    } else {
        Err(format!("参数 `{}` 含非法字符: {}", field, v))
    }
}

fn action(args: &Value) -> Result<String, String> {
    let a = s_req(args, "action")?;
    match a.as_str() {
        "start" | "stop" | "restart" => Ok(a),
        _ => Err(format!("action 只能是 start/stop/restart，收到 `{}`", a)),
    }
}

pub fn parse_invocation(name: &str, args: &Value) -> Result<ToolInvocation, String> {
    let args = if args.is_object() { args.clone() } else { json!({}) };
    let args = &args;
    Ok(match name {
        "list_servers" => ToolInvocation::ListServers,
        "get_server_status" => ToolInvocation::ServerStatus { alias: s_req(args, "alias")? },
        "list_containers" => ToolInvocation::Containers { alias: s_req(args, "alias")? },
        "list_ports" => ToolInvocation::Ports { alias: s_req(args, "alias")? },
        "get_container_logs" => ToolInvocation::ContainerLogs {
            alias: s_req(args, "alias")?,
            container: safe("container", s_req(args, "container")?)?,
            tail: n_opt(args, "tail").unwrap_or(200).clamp(1, 1000) as u32,
        },
        "diagnose" => {
            let kind = s_req(args, "kind")?;
            if !DIAGNOSE_KINDS.contains(&kind.as_str()) {
                return Err(format!("未知诊断类型 `{}`，可选: {}", kind, DIAGNOSE_KINDS.join(", ")));
            }
            let target = match s_opt(args, "target") {
                Some(t) => Some(safe("target", t)?),
                None => None,
            };
            ToolInvocation::Diagnose {
                alias: s_req(args, "alias")?,
                kind,
                target,
                lines: n_opt(args, "lines").unwrap_or(100).clamp(1, 500) as u32,
            }
        }
        "check_website" => {
            let url = s_req(args, "url")?;
            if !is_safe_http_url(&url) {
                return Err(format!(
                    "url 必须是合法的 http:// 或 https:// 地址且不含非法字符: {}",
                    url
                ));
            }
            ToolInvocation::CheckWebsite {
                alias: s_req(args, "alias")?,
                url,
            }
        }
        "disk_hogs" => {
            let path = s_opt(args, "path").unwrap_or_else(|| "/".into());
            if !is_safe_abs_path(&path) {
                return Err(format!("path 必须是合法的绝对路径: {}", path));
            }
            ToolInvocation::DiskHogs {
                alias: s_req(args, "alias")?,
                path,
            }
        }
        "security_check" => ToolInvocation::SecurityCheck {
            alias: s_req(args, "alias")?,
        },
        "compose_action" => ToolInvocation::ComposeAction {
            alias: s_req(args, "alias")?,
            project: safe("project", s_req(args, "project")?)?,
            action: action(args)?,
        },
        "start_background_job" => {
            let job_id = format!("job_{}", chrono::Local::now().timestamp_millis());
            ToolInvocation::StartBackgroundJob {
                alias: s_req(args, "alias")?,
                job_id,
                command: s_req(args, "command")?,
                reason: s_opt(args, "reason").unwrap_or_default(),
            }
        }
        "check_background_job" => {
            let job_id = s_req(args, "job_id")?;
            if !is_safe_job_id(&job_id) {
                return Err(format!("job_id 含非法字符: {}", job_id));
            }
            ToolInvocation::CheckBackgroundJob {
                alias: s_req(args, "alias")?,
                job_id,
                tail: n_opt(args, "tail").unwrap_or(60).clamp(1, 300) as u32,
            }
        }
        "reconnect_server" => ToolInvocation::Reconnect { alias: s_req(args, "alias")? },
        "container_action" => ToolInvocation::ContainerAction {
            alias: s_req(args, "alias")?,
            container: safe("container", s_req(args, "container")?)?,
            action: action(args)?,
        },
        "service_action" => ToolInvocation::ServiceAction {
            alias: s_req(args, "alias")?,
            unit: safe("unit", s_req(args, "unit")?)?,
            action: action(args)?,
        },
        "delete_server" => ToolInvocation::DeleteServer { alias: s_req(args, "alias")? },
        "add_server" => {
            let host = s_req(args, "host")?;
            if host.len() > 253
                || host.starts_with('-')
                || !host.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
            {
                return Err(format!("host 不是合法的主机名或 IP: {}", host));
            }
            let user = s_opt(args, "user").unwrap_or_else(|| "root".into());
            if user.len() > 32
                || user.starts_with('-')
                || !user.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
            {
                return Err(format!("user 含非法字符: {}", user));
            }
            let alias = match s_opt(args, "alias") {
                Some(a) if a.starts_with('-') || !is_safe_target(&a) || a.contains('/') => {
                    return Err(format!("alias 含非法字符: {}", a))
                }
                other => other,
            };
            let note = s_opt(args, "note");
            if let Some(n) = &note {
                if n.chars().any(|c| c.is_control()) || n.chars().count() > 80 {
                    return Err("note 不能包含换行/控制字符，且不超过 80 字".to_string());
                }
            }
            ToolInvocation::AddServer {
                host,
                port: n_opt(args, "port").unwrap_or(22).clamp(1, 65535) as u16,
                user,
                alias,
                note,
            }
        }
        "run_shell" => ToolInvocation::RunShell {
            alias: s_req(args, "alias")?,
            command: s_req(args, "command")?,
            reason: s_opt(args, "reason").unwrap_or_default(),
            timeout_secs: n_opt(args, "timeout_secs").unwrap_or(60).clamp(1, 300),
        },
        other => return Err(format!("未知工具 `{}`", other)),
    })
}

impl ToolInvocation {
    pub fn tier(&self) -> Tier {
        match self {
            ToolInvocation::ContainerAction { .. }
            | ToolInvocation::ComposeAction { .. }
            | ToolInvocation::ServiceAction { .. }
            | ToolInvocation::StartBackgroundJob { .. }
            | ToolInvocation::DeleteServer { .. }
            | ToolInvocation::RunShell { .. } => Tier::Confirm,
            ToolInvocation::AddServer { .. } => Tier::AddServer,
            _ => Tier::Auto,
        }
    }

    pub fn alias(&self) -> Option<&str> {
        match self {
            ToolInvocation::ListServers | ToolInvocation::AddServer { .. } => None,
            ToolInvocation::ServerStatus { alias }
            | ToolInvocation::Containers { alias }
            | ToolInvocation::Ports { alias }
            | ToolInvocation::ContainerLogs { alias, .. }
            | ToolInvocation::Diagnose { alias, .. }
            | ToolInvocation::CheckWebsite { alias, .. }
            | ToolInvocation::DiskHogs { alias, .. }
            | ToolInvocation::SecurityCheck { alias }
            | ToolInvocation::CheckBackgroundJob { alias, .. }
            | ToolInvocation::Reconnect { alias }
            | ToolInvocation::ContainerAction { alias, .. }
            | ToolInvocation::ComposeAction { alias, .. }
            | ToolInvocation::ServiceAction { alias, .. }
            | ToolInvocation::StartBackgroundJob { alias, .. }
            | ToolInvocation::DeleteServer { alias }
            | ToolInvocation::RunShell { alias, .. } => Some(alias),
        }
    }

    /// Short plain-Chinese label for UI cards.
    pub fn title(&self) -> String {
        match self {
            ToolInvocation::ListServers => "📋 列出全部服务器".into(),
            ToolInvocation::ServerStatus { alias } => format!("📊 查看 {} 运行状态", alias),
            ToolInvocation::Containers { alias } => format!("📦 列出 {} 的应用容器", alias),
            ToolInvocation::Ports { alias } => format!("🌐 列出 {} 的网络端口", alias),
            ToolInvocation::ContainerLogs { alias, container, .. } => format!("📄 读取 {} / {} 日志", alias, container),
            ToolInvocation::Diagnose { alias, kind, .. } => format!("🔍 诊断 {} · {}", alias, diagnose_kind_cn(kind)),
            ToolInvocation::CheckWebsite { alias, url } => format!("🌐 检查网站可达性 ({}) · {}", alias, url),
            ToolInvocation::DiskHogs { alias, path } => format!("💾 排查 {} 磁盘空间占用 ({})", alias, path),
            ToolInvocation::SecurityCheck { alias } => format!("🛡 安全巡检 · {}", alias),
            ToolInvocation::CheckBackgroundJob { alias, job_id, .. } => format!("📋 查看 {} 后台任务 ({})", alias, job_id),
            ToolInvocation::Reconnect { alias } => format!("🔄 重连服务器 {}", alias),
            ToolInvocation::ContainerAction { alias, container, action } => format!("📦 {}容器 {} / {}", action_cn(action), alias, container),
            ToolInvocation::ComposeAction { alias, project, action } => format!("📦 {}应用组 {} / {}", action_cn(action), alias, project),
            ToolInvocation::ServiceAction { alias, unit, action } => format!("⚙ {}系统服务 {} / {}", action_cn(action), alias, unit),
            ToolInvocation::StartBackgroundJob { alias, .. } => format!("⏳ 在 {} 启动后台长任务", alias),
            ToolInvocation::DeleteServer { alias } => format!("🗑 移除服务器 {}", alias),
            ToolInvocation::AddServer { host, .. } => format!("➕ 添加服务器 {}", host),
            ToolInvocation::RunShell { alias, .. } => format!("⌨ 在 {} 执行命令", alias),
        }
    }

    /// Remote command for tools that execute over SSH (read-only or confirmed).
    pub fn remote_command(&self, ssh_user: &str) -> Option<String> {
        let sudo = if ssh_user == "root" { "" } else { "sudo -n " };
        match self {
            ToolInvocation::ContainerLogs { container, tail, .. } => {
                Some(format!("docker logs --tail {} --timestamps -- {} 2>&1", tail, container))
            }
            ToolInvocation::Diagnose { kind, target, lines, .. } => {
                diagnose_command(kind, target.as_deref(), *lines).ok()
            }
            ToolInvocation::CheckWebsite { url, .. } => Some(build_check_website_cmd(url)),
            ToolInvocation::DiskHogs { path, .. } => Some(build_disk_hogs_cmd(path, sudo)),
            ToolInvocation::SecurityCheck { .. } => Some(build_security_check_cmd(sudo)),
            ToolInvocation::CheckBackgroundJob { job_id, tail, .. } => {
                Some(build_check_job_cmd(job_id, *tail))
            }
            ToolInvocation::ContainerAction { container, action, .. } => {
                Some(format!("docker {} -- {}", action, container))
            }
            ToolInvocation::ComposeAction { project, action, .. } => {
                Some(build_compose_action_cmd(project, action))
            }
            ToolInvocation::ServiceAction { unit, action, .. } => {
                Some(format!("{}systemctl {} -- {}", sudo, action, unit))
            }
            ToolInvocation::StartBackgroundJob { job_id, command, .. } => {
                Some(build_start_job_cmd(job_id, command))
            }
            ToolInvocation::RunShell { command, .. } => Some(command.clone()),
            _ => None,
        }
    }
}

fn diagnose_kind_cn(kind: &str) -> &str {
    match kind {
        "disk_usage" => "硬盘空间",
        "top_processes" => "CPU 占用排行",
        "memory" => "内存使用",
        "service_status" => "系统服务状态",
        "journal" => "系统服务日志",
        "dmesg_tail" => "内核最近日志",
        "listening_ports" => "监听端口",
        "docker_inspect" => "容器配置详情",
        "uptime" => "运行时间与负载",
        other => other,
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn is_safe_http_url(url: &str) -> bool {
    if url.len() > 256 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return false;
    }
    url::Url::parse(url).is_ok()
}

fn is_safe_abs_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 200
        && !path.contains("..")
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '.'))
}

fn is_safe_job_id(id: &str) -> bool {
    id.len() >= 3
        && id.len() <= 48
        && !id.starts_with('-')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn build_check_website_cmd(url: &str) -> String {
    let q = sh_quote(url);
    let tls_part = if let Ok(parsed) = url::Url::parse(url) {
        if parsed.scheme() == "https" {
            if let Some(host) = parsed.host_str() {
                let port = parsed.port().unwrap_or(443);
                let qh = sh_quote(host);
                format!(
                    "; if command -v openssl >/dev/null 2>&1; then \
                       echo '--- HTTPS 证书 ---'; \
                       echo | timeout 6 openssl s_client -servername {qh} -connect {qh}:{port} 2>/dev/null \
                       | openssl x509 -noout -dates -subject 2>/dev/null || echo '无法读取证书'; \
                     fi",
                    qh = qh,
                    port = port
                )
            } else {
                String::new()
            }
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    format!(
        "curl -sS -L --max-time 10 -o /dev/null \
         -w 'HTTP状态码: %{{http_code}}\\nDNS解析: %{{time_namelookup}}s\\nTCP连接: %{{time_connect}}s\\n首字节: %{{time_starttransfer}}s\\n总耗时: %{{time_total}}s\\n最终地址: %{{url_effective}}\\n' \
         -- {q} 2>&1{tls}",
        q = q,
        tls = tls_part
    )
}

fn build_disk_hogs_cmd(path: &str, sudo: &str) -> String {
    let qp = sh_quote(path);
    format!(
        "echo '=== 硬盘容量 ==='; df -hT -x tmpfs -x devtmpfs -x overlay -x squashfs 2>/dev/null || df -h; \
         echo '=== 文件索引 (inode) ==='; df -ih -x tmpfs -x devtmpfs -x overlay -x squashfs 2>/dev/null | head -n 12; \
         echo '=== 占用最大的目录 ==='; {sudo}du -xh --max-depth=2 {qp} 2>/dev/null | sort -hr | head -n 12; \
         echo '=== 大于 50MB 的文件 ==='; {sudo}find {qp} -xdev -type f -size +50M -exec ls -lh {{}} + 2>/dev/null | sort -k5 -hr | head -n 10",
        sudo = sudo,
        qp = qp
    )
}

fn build_security_check_cmd(sudo: &str) -> String {
    format!(
        "echo '=== SSH 登录策略 ==='; \
         OUT=$({sudo}sshd -T 2>/dev/null | grep -iE '^(permitrootlogin|passwordauthentication|pubkeyauthentication|port) ' || true); \
         if [ -n \"$OUT\" ]; then printf '%s\\n' \"$OUT\"; \
         else \
           grep -hiE '^[[:space:]]*(PermitRootLogin|PasswordAuthentication|PubkeyAuthentication|Port)[[:space:]]' /etc/ssh/sshd_config /etc/ssh/sshd_config.d/*.conf 2>/dev/null | head -n 12 || echo '（无 root 权限且配置使用系统默认）'; \
         fi; \
         echo '=== 防火墙状态 ==='; \
         if command -v ufw >/dev/null 2>&1; then {sudo}ufw status 2>/dev/null | head -n 15 || echo '需要 sudo 权限查看 ufw 状态'; \
         elif command -v firewall-cmd >/dev/null 2>&1; then {sudo}firewall-cmd --state 2>/dev/null || echo '需要 sudo 权限查看 firewalld'; {sudo}firewall-cmd --list-ports 2>/dev/null || true; \
         else echo '未检测到 ufw / firewalld'; fi; \
         echo '=== 近期 SSH 登录失败统计 ==='; \
         (journalctl -u ssh -u sshd --since '24 hours ago' --no-pager 2>/dev/null || tail -n 300 /var/log/auth.log /var/log/secure 2>/dev/null) \
         | grep -iE 'Failed password|Invalid user' | tail -n 200 \
         | awk '{{cnt++}} END {{print \"近24小时失败次数: \" cnt+0}}'; \
         echo '=== 公网监听端口 ==='; \
         ss -tulnH 2>/dev/null | awk '$5 ~ /^(0\\.0\\.0\\.0|\\[::\\]|\\*):/' | head -n 20",
        sudo = sudo
    )
}

fn build_compose_action_cmd(project: &str, action: &str) -> String {
    let qp = sh_quote(project);
    format!(
        "DOCKER='docker'; if ! docker ps >/dev/null 2>&1 && sudo -n docker ps >/dev/null 2>&1; then DOCKER='sudo -n docker'; fi; \
         if $DOCKER compose -p {qp} {action} 2>/dev/null; then \
           echo 'COMPOSE_ACTION_OK'; \
         else \
           IDS=$($DOCKER ps -aq --filter label=com.docker.compose.project={qp}); \
           if [ -n \"$IDS\" ]; then $DOCKER {action} $IDS && echo 'COMPOSE_ACTION_OK'; else echo '未找到该应用组对应的容器' >&2; exit 1; fi; \
         fi",
        qp = qp,
        action = action
    )
}

fn build_start_job_cmd(job_id: &str, command: &str) -> String {
    let qcmd = sh_quote(command);
    format!(
        "umask 077 && mkdir -p ~/.prismdock/jobs && \
         rm -f ~/.prismdock/jobs/{id}.rc && \
         printf '%s\\n' {qcmd} > ~/.prismdock/jobs/{id}.sh && \
         nohup sh -c 'sh \"$HOME/.prismdock/jobs/{id}.sh\"; echo $? > \"$HOME/.prismdock/jobs/{id}.rc\"' > ~/.prismdock/jobs/{id}.log 2>&1 </dev/null & \
         echo \"后台任务已启动: job_id={id} pid=$!（可用 check_background_job 查询进度）\"",
        id = job_id,
        qcmd = qcmd
    )
}

fn build_check_job_cmd(job_id: &str, tail: u32) -> String {
    format!(
        "if [ -f ~/.prismdock/jobs/{id}.rc ]; then \
           echo \"状态: 已完成（退出码 $(cat ~/.prismdock/jobs/{id}.rc)）\"; \
         elif [ -f ~/.prismdock/jobs/{id}.log ]; then \
           echo '状态: 仍在后台运行中'; \
         else \
           echo '未找到该后台任务记录' >&2; exit 1; \
         fi; \
         echo '=== 最近输出 ==='; \
         tail -n {tail} ~/.prismdock/jobs/{id}.log 2>/dev/null || true",
        id = job_id,
        tail = tail
    )
}

fn action_cn(a: &str) -> &'static str {
    match a {
        "start" => "启动",
        "stop" => "停止",
        _ => "重启",
    }
}

pub fn diagnose_command(kind: &str, target: Option<&str>, lines: u32) -> Result<String, String> {
    let lines = lines.clamp(1, 500);
    let need_target = |k: &str| -> Result<&str, String> {
        let t = target.ok_or_else(|| format!("诊断类型 {} 需要 target 参数", k))?;
        if is_safe_target(t) {
            Ok(t)
        } else {
            Err(format!("target 含非法字符: {}", t))
        }
    };
    Ok(match kind {
        "disk_usage" => "df -hT -x tmpfs -x devtmpfs -x overlay -x squashfs 2>/dev/null || df -h".into(),
        "top_processes" => "ps -eo pid,user,%cpu,%mem,rss,etime,comm --sort=-%cpu | head -n 21".into(),
        "memory" => "free -h".into(),
        "service_status" => format!("systemctl status --no-pager -l -- {} 2>&1 | head -n 60", need_target(kind)?),
        "journal" => format!("journalctl -u {} -n {} --no-pager 2>&1", need_target(kind)?, lines),
        "dmesg_tail" => format!("dmesg -T 2>/dev/null | tail -n {} || echo '无权限读取 dmesg'", lines),
        "listening_ports" => "ss -tulnp 2>/dev/null || ss -tuln".into(),
        "docker_inspect" => format!(
            "docker inspect --format '{{{{json .State}}}} {{{{json .Config.Image}}}} {{{{json .HostConfig.RestartPolicy}}}} {{{{json .NetworkSettings.Ports}}}}' -- {} 2>&1",
            need_target(kind)?
        ),
        "uptime" => "uptime; cat /proc/loadavg".into(),
        other => return Err(format!("未知诊断类型 `{}`", other)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_invocation_rejects_unknown_and_bad_args() {
        assert!(parse_invocation("format_disk", &json!({})).unwrap_err().contains("未知工具"));
        assert!(parse_invocation("get_server_status", &json!({})).unwrap_err().contains("alias"));
        assert!(parse_invocation("get_server_status", &Value::String("garbage".into())).is_err());
        assert!(parse_invocation("container_action", &json!({"alias": "a", "container": "c", "action": "rm"})).is_err());
        assert!(parse_invocation("container_action", &json!({"alias": "a", "container": "c;rm -rf /", "action": "stop"})).is_err());
        let ok = parse_invocation("run_shell", &json!({"alias": "a", "command": "ls", "reason": "看看", "timeout_secs": 9999})).unwrap();
        assert_eq!(ok, ToolInvocation::RunShell { alias: "a".into(), command: "ls".into(), reason: "看看".into(), timeout_secs: 300 });
        assert_eq!(ok.tier(), Tier::Confirm);
        let add = parse_invocation("add_server", &json!({"host": "1.2.3.4", "port": "2222"})).unwrap();
        assert_eq!(add.tier(), Tier::AddServer);
        assert!(matches!(add, ToolInvocation::AddServer { port: 2222, ref user, .. } if user == "root"));
        assert_eq!(parse_invocation("list_servers", &Value::Null).unwrap().tier(), Tier::Auto);
    }

    #[test]
    fn add_server_rejects_injection() {
        let bad = [
            json!({"host": "1.2.3.4", "note": "x\nHost *\n    ProxyCommand calc"}),
            json!({"host": "1.2.3.4\nHost *"}),
            json!({"host": "-oProxyCommand=x"}),
            json!({"host": "1.2.3.4", "user": "root\nHost *"}),
            json!({"host": "1.2.3.4", "alias": "a b"}),
        ];
        for b in bad {
            assert!(parse_invocation("add_server", &b).is_err(), "{b}");
        }
        assert!(parse_invocation("add_server", &json!({"host": "db-1.example.com", "user": "ubuntu", "alias": "db1", "note": "生产数据库"})).is_ok());
        assert!(parse_invocation("add_server", &json!({"host": "2001:db8::1"})).is_ok());
    }

    #[test]
    fn diagnose_whitelist() {
        assert!(diagnose_command("rm", None, 10).is_err());
        assert!(diagnose_command("journal", None, 10).is_err());
        assert!(diagnose_command("journal", Some("x; rm"), 10).is_err());
        assert!(diagnose_command("service_status", Some("-Hroot@evil"), 10).is_err());
        assert_eq!(diagnose_command("journal", Some("nginx"), 9999).unwrap(), "journalctl -u nginx -n 500 --no-pager 2>&1");
        assert!(diagnose_command("docker_inspect", Some("web"), 1).unwrap().contains("{{json .State}}"));
        assert!(!diagnose_command("docker_inspect", Some("web"), 1).unwrap().contains("Env"));
        assert!(parse_invocation("diagnose", &json!({"alias": "a", "kind": "rm"})).is_err());
    }

    #[test]
    fn remote_command_uses_sudo_for_non_root() {
        let inv = ToolInvocation::ServiceAction { alias: "a".into(), unit: "nginx".into(), action: "restart".into() };
        assert_eq!(inv.remote_command("ubuntu").unwrap(), "sudo -n systemctl restart -- nginx");
        assert_eq!(inv.remote_command("root").unwrap(), "systemctl restart -- nginx");
        assert_eq!(tool_definitions().len(), 18);
    }

    #[test]
    fn novice_and_background_tools_validate_safely() {
        assert!(parse_invocation("check_website", &json!({"alias": "a", "url": "https://example.com"})).is_ok());
        assert!(parse_invocation("check_website", &json!({"alias": "a", "url": "file:///etc/passwd"})).is_err());
        assert!(parse_invocation("check_website", &json!({"alias": "a", "url": "https://a.com;id"})).is_ok()); // single-quoted safely
        assert!(parse_invocation("check_website", &json!({"alias": "a", "url": "https://a.com id"})).is_err());

        assert!(parse_invocation("disk_hogs", &json!({"alias": "a"})).is_ok());
        assert!(parse_invocation("disk_hogs", &json!({"alias": "a", "path": "/var/log"})).is_ok());
        assert!(parse_invocation("disk_hogs", &json!({"alias": "a", "path": "/var/../etc"})).is_err());

        assert_eq!(
            parse_invocation("security_check", &json!({"alias": "a"})).unwrap().tier(),
            Tier::Auto
        );
        assert_eq!(
            parse_invocation("compose_action", &json!({"alias": "a", "project": "shop", "action": "restart"})).unwrap().tier(),
            Tier::Confirm
        );
        assert!(parse_invocation("compose_action", &json!({"alias": "a", "project": "-rf", "action": "restart"})).is_err());

        let bg = parse_invocation("start_background_job", &json!({"alias": "a", "command": "apt-get update", "reason": "更新缓存"})).unwrap();
        assert_eq!(bg.tier(), Tier::Confirm);
        assert!(parse_invocation("check_background_job", &json!({"alias": "a", "job_id": "../etc"})).is_err());
        assert_eq!(
            parse_invocation("check_background_job", &json!({"alias": "a", "job_id": "job_12345"})).unwrap().tier(),
            Tier::Auto
        );
    }

    /// Live safe verification of P6 new tools (`disk_hogs`, `security_check`, `check_website`,
    /// detached `start_background_job` + `check_background_job`) against real `xiaofensever`.
    /// Run with: `cargo test --offline --release live_p6_agent_tools -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_p6_agent_tools() {
        use crate::agent::exec::run_remote;
        use crate::ssh_config::discover_servers_from_default;
        use crate::ssh_worker::connect_and_authenticate;
        use tokio::sync::watch;

        let servers = discover_servers_from_default();
        let target = servers
            .iter()
            .find(|s| s.alias == "xiaofensever")
            .or_else(|| servers.first())
            .expect("no server")
            .clone();
        let link = connect_and_authenticate(&target).await.expect("connect failed");
        let (_tx, rx) = watch::channel(false);

        // 1. disk_hogs
        let inv_disk = ToolInvocation::DiskHogs { alias: target.alias.clone(), path: "/".into() };
        let out_disk = run_remote(&link.handle, &inv_disk.remote_command(&target.user).unwrap(), 25, rx.clone()).await.unwrap();
        assert!(out_disk.stdout.contains("=== 硬盘容量 ==="));
        assert!(out_disk.stdout.contains("=== 占用最大的目录 ==="));
        println!("[P6 live] disk_hogs ok ({} bytes)", out_disk.stdout.len());

        // 2. security_check
        let inv_sec = ToolInvocation::SecurityCheck { alias: target.alias.clone() };
        let out_sec = run_remote(&link.handle, &inv_sec.remote_command(&target.user).unwrap(), 25, rx.clone()).await.unwrap();
        assert!(out_sec.stdout.contains("=== SSH 登录策略 ==="));
        assert!(out_sec.stdout.contains("=== 公网监听端口 ==="));
        println!("[P6 live] security_check ok:\n{}", out_sec.stdout.lines().take(12).collect::<Vec<_>>().join("\n"));

        // 3. detached background job + status check + cleanup
        let jid = "job_selftest_p6";
        let inv_bg = ToolInvocation::StartBackgroundJob {
            alias: target.alias.clone(),
            job_id: jid.into(),
            command: "echo P6_BG_DONE".into(),
            reason: "self test".into(),
        };
        let out_bg = run_remote(&link.handle, &inv_bg.remote_command(&target.user).unwrap(), 15, rx.clone()).await.unwrap();
        assert!(out_bg.stdout.contains(jid), "{}", out_bg.stdout);
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;

        let inv_chk = ToolInvocation::CheckBackgroundJob {
            alias: target.alias.clone(),
            job_id: jid.into(),
            tail: 20,
        };
        let out_chk = run_remote(&link.handle, &inv_chk.remote_command(&target.user).unwrap(), 15, rx.clone()).await.unwrap();
        println!("[P6 live] check_background_job:\n{}", out_chk.stdout.trim());
        assert!(out_chk.stdout.contains("已完成（退出码 0）"), "{}", out_chk.stdout);
        assert!(out_chk.stdout.contains("P6_BG_DONE"), "{}", out_chk.stdout);

        // Cleanup self-test job files
        let _ = run_remote(&link.handle, "rm -f ~/.prismdock/jobs/job_selftest_p6.sh ~/.prismdock/jobs/job_selftest_p6.log ~/.prismdock/jobs/job_selftest_p6.rc", 10, rx).await;
    }
}
