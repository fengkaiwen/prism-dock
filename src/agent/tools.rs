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
    Reconnect { alias: String },
    ContainerAction { alias: String, container: String, action: String },
    ServiceAction { alias: String, unit: String, action: String },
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
            | ToolInvocation::ServiceAction { .. }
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
            | ToolInvocation::Reconnect { alias }
            | ToolInvocation::ContainerAction { alias, .. }
            | ToolInvocation::ServiceAction { alias, .. }
            | ToolInvocation::DeleteServer { alias }
            | ToolInvocation::RunShell { alias, .. } => Some(alias),
        }
    }

    /// Short Chinese label for UI cards.
    pub fn title(&self) -> String {
        match self {
            ToolInvocation::ListServers => "列出服务器".into(),
            ToolInvocation::ServerStatus { alias } => format!("查看 {} 状态", alias),
            ToolInvocation::Containers { alias } => format!("列出 {} 的容器", alias),
            ToolInvocation::Ports { alias } => format!("列出 {} 的端口", alias),
            ToolInvocation::ContainerLogs { alias, container, .. } => format!("读取 {} / {} 日志", alias, container),
            ToolInvocation::Diagnose { alias, kind, .. } => format!("诊断 {} · {}", alias, kind),
            ToolInvocation::Reconnect { alias } => format!("重连 {}", alias),
            ToolInvocation::ContainerAction { alias, container, action } => format!("{} 容器 {} / {}", action_cn(action), alias, container),
            ToolInvocation::ServiceAction { alias, unit, action } => format!("{} 服务 {} / {}", action_cn(action), alias, unit),
            ToolInvocation::DeleteServer { alias } => format!("删除服务器 {}", alias),
            ToolInvocation::AddServer { host, .. } => format!("添加服务器 {}", host),
            ToolInvocation::RunShell { alias, .. } => format!("在 {} 执行命令", alias),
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
            ToolInvocation::ContainerAction { container, action, .. } => {
                Some(format!("docker {} -- {}", action, container))
            }
            ToolInvocation::ServiceAction { unit, action, .. } => {
                Some(format!("{}systemctl {} -- {}", sudo, action, unit))
            }
            ToolInvocation::RunShell { command, .. } => Some(command.clone()),
            _ => None,
        }
    }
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
        assert_eq!(tool_definitions().len(), 12);
    }
}
