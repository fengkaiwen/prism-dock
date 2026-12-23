//! Latest per-node state mirrored in the backend for read-only agent tools.

use crate::correlator::correlate_topology;
use crate::model::{
    format_bytes, format_rate_bps, format_uptime, ConnectionState, DockerSnapshot,
    HostMetricsSample, RawHostListeningSocket, ServerConfig, SystemInfo,
};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Debug, Clone, Default)]
pub struct NodeSnapshot {
    pub config: Option<ServerConfig>,
    pub connection: Option<ConnectionState>,
    pub sys_info: SystemInfo,
    pub latest: Option<HostMetricsSample>,
    pub docker: DockerSnapshot,
    pub raw_sockets: Vec<RawHostListeningSocket>,
}

pub type SharedSnapshots = Arc<RwLock<BTreeMap<String, NodeSnapshot>>>;

fn conn_label(c: &Option<ConnectionState>) -> String {
    match c {
        Some(s) => {
            let mut l = s.short_label();
            if let Some(d) = s.detail_message() {
                let short: String = d.chars().take(80).collect();
                let _ = write!(l, "（{}）", short);
            }
            l
        }
        None => "未知".to_string(),
    }
}

fn get<'a>(s: &'a BTreeMap<String, NodeSnapshot>, alias: &str) -> Result<&'a NodeSnapshot, String> {
    s.get(alias).ok_or_else(|| {
        let names: Vec<&str> = s.keys().map(|k| k.as_str()).collect();
        format!("找不到服务器别名 `{}`。可用别名: {}", alias, names.join(", "))
    })
}

pub fn format_server_list(s: &BTreeMap<String, NodeSnapshot>) -> String {
    if s.is_empty() {
        return "当前没有任何已配置的服务器（~/.ssh/config 中无 Host）。".to_string();
    }
    let mut out = String::from("别名 | 地址 | 用户 | 状态 | CPU | 内存\n");
    for (alias, n) in s {
        let (host, user) = n
            .config
            .as_ref()
            .map(|c| (format!("{}:{}", c.hostname, c.port), c.user.clone()))
            .unwrap_or_default();
        let (cpu, mem) = n
            .latest
            .as_ref()
            .map(|m| (format!("{:.0}%", m.cpu_total_pct), format!("{:.0}%", m.mem_pct())))
            .unwrap_or_else(|| ("-".into(), "-".into()));
        let _ = writeln!(
            out,
            "{} | {} | {} | {} | {} | {}",
            alias,
            host,
            user,
            conn_label(&n.connection),
            cpu,
            mem
        );
    }
    out
}

pub fn format_server_status(s: &BTreeMap<String, NodeSnapshot>, alias: &str) -> Result<String, String> {
    let n = get(s, alias)?;
    let mut out = String::new();
    let _ = writeln!(out, "服务器 {} · 状态: {}", alias, conn_label(&n.connection));
    let si = &n.sys_info;
    if !si.hostname.is_empty() {
        let _ = writeln!(
            out,
            "主机名 {} · {} · 内核 {} · {} · {} 核 {} · 已运行 {}",
            si.hostname,
            si.os_name,
            si.kernel,
            si.arch,
            si.cpu_cores,
            si.cpu_model,
            format_uptime(si.uptime_secs)
        );
    }
    let Some(m) = &n.latest else {
        out.push_str("尚无实时采样数据（可能离线或刚连接）。\n");
        return Ok(out);
    };
    let _ = writeln!(
        out,
        "CPU {:.1}% · 负载 {:.2}/{:.2}/{:.2}",
        m.cpu_total_pct, m.load_1, m.load_5, m.load_15
    );
    let _ = writeln!(
        out,
        "内存 {}/{} ({:.1}%) · 可用 {} · Swap {}/{} ({:.0}%)",
        format_bytes(m.mem_used_bytes),
        format_bytes(m.mem_total_bytes),
        m.mem_pct(),
        format_bytes(m.mem_available_bytes),
        format_bytes(m.swap_used_bytes),
        format_bytes(m.swap_total_bytes),
        m.swap_pct()
    );
    let _ = writeln!(
        out,
        "网络 ↓{} ↑{} · 磁盘IO 读{} 写{}",
        format_rate_bps(m.net_rx_bps),
        format_rate_bps(m.net_tx_bps),
        format_rate_bps(m.disk_read_bps),
        format_rate_bps(m.disk_write_bps)
    );
    for d in &m.disks {
        let _ = writeln!(
            out,
            "分区 {} ({}) {}/{} ({:.1}%) 可用 {}",
            d.mount_point,
            d.device,
            format_bytes(d.used_bytes),
            format_bytes(d.total_bytes),
            d.used_pct(),
            format_bytes(d.avail_bytes)
        );
    }
    for g in &m.gpus {
        let _ = writeln!(
            out,
            "GPU{} {} {} · 利用率 {} · 显存 {}/{} ({:.1}%) · 温度 {} · 功耗 {}",
            g.index,
            g.vendor,
            g.name,
            g.util_pct.map(|v| format!("{:.0}%", v)).unwrap_or("N/A".into()),
            format_bytes(g.mem_used_bytes),
            format_bytes(g.mem_total_bytes),
            g.mem_pct(),
            g.temp_c.map(|v| format!("{:.0}°C", v)).unwrap_or("N/A".into()),
            g.power_w.map(|v| format!("{:.0}W", v)).unwrap_or("N/A".into()),
        );
    }
    for p in m.gpu_processes.iter().take(10) {
        let _ = writeln!(
            out,
            "  GPU进程 pid={} {} 显存 {}",
            p.pid,
            p.process_name,
            p.used_mem_bytes.map(format_bytes).unwrap_or("N/A".into())
        );
    }
    if n.docker.available {
        let running = n.docker.containers.iter().filter(|c| c.is_running()).count();
        let _ = writeln!(out, "Docker: {} 个容器，{} 个运行中", n.docker.containers.len(), running);
    }
    Ok(out)
}

pub fn format_containers(s: &BTreeMap<String, NodeSnapshot>, alias: &str) -> Result<String, String> {
    let n = get(s, alias)?;
    if !n.docker.available {
        return Ok(format!(
            "Docker 不可用: {}",
            n.docker.error.as_deref().unwrap_or("隧道尚未就绪或未安装 Docker")
        ));
    }
    if n.docker.containers.is_empty() {
        return Ok("没有容器。".to_string());
    }
    let mut out = String::from("名称 | 镜像 | 状态 | CPU | 内存 | Compose | 端口\n");
    for c in &n.docker.containers {
        let ports: Vec<String> = c.ports.iter().map(|p| p.display_mapping()).collect();
        let _ = writeln!(
            out,
            "{} | {} | {} {} | {:.1}% | {} ({:.0}%) | {} | {}",
            c.name.trim_start_matches('/'),
            c.image,
            c.state,
            c.health.as_deref().unwrap_or(""),
            c.cpu_pct,
            format_bytes(c.mem_usage_bytes),
            c.mem_pct,
            c.compose_project
                .as_deref()
                .map(|p| format!("{}/{}", p, c.compose_service.as_deref().unwrap_or("")))
                .unwrap_or_else(|| "-".into()),
            if ports.is_empty() { "-".into() } else { ports.join(", ") }
        );
    }
    Ok(out)
}

pub fn format_ports(s: &BTreeMap<String, NodeSnapshot>, alias: &str) -> Result<String, String> {
    let n = get(s, alias)?;
    let topo = correlate_topology(&n.docker.containers, &HashMap::new(), &n.raw_sockets);
    if topo.host_ports.is_empty() {
        return Ok("没有监听端口数据。".to_string());
    }
    let mut out = String::from("端口 | 暴露类型 | 进程 | 所属容器 | 服务\n");
    for p in &topo.host_ports {
        let _ = writeln!(
            out,
            "{} | {} | {} {} | {} | {}",
            p.display_mapping(),
            p.exposure.badge_text(),
            p.process_name,
            p.pid.map(|x| format!("pid={}", x)).unwrap_or_default(),
            p.owner_container_name.as_deref().unwrap_or("-"),
            p.service_hint
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sample() -> BTreeMap<String, NodeSnapshot> {
        let mut m = BTreeMap::new();
        m.insert(
            "web".to_string(),
            NodeSnapshot {
                config: Some(ServerConfig {
                    alias: "web".into(),
                    hostname: "1.2.3.4".into(),
                    port: 22,
                    user: "root".into(),
                    identity_files: vec![PathBuf::from("k")],
                    identities_only: false,
                    comment_note: None,
                    routes: Vec::new(),
                }),
                connection: Some(ConnectionState::Online { rtt_ms: 12, connected_at: "10:00:00".into(), route: None }),
                latest: Some(HostMetricsSample { cpu_total_pct: 42.0, mem_total_bytes: 100, mem_used_bytes: 50, ..Default::default() }),
                ..Default::default()
            },
        );
        m.insert(
            "db".to_string(),
            NodeSnapshot {
                connection: Some(ConnectionState::Timeout { detail: "connect timeout".into() }),
                ..Default::default()
            },
        );
        m
    }

    #[test]
    fn server_list_format_contains_state() {
        let t = format_server_list(&sample());
        assert!(t.contains("web | 1.2.3.4:22 | root | 在线 · 12ms | 42% | 50%"), "{t}");
        assert!(t.contains("db") && t.contains("连接超时"));
    }

    #[test]
    fn status_for_unknown_alias() {
        let err = format_server_status(&sample(), "nope").unwrap_err();
        assert!(err.contains("nope") && err.contains("web") && err.contains("db"));
        let ok = format_server_status(&sample(), "web").unwrap();
        assert!(ok.contains("CPU 42.0%"));
        let offline = format_server_status(&sample(), "db").unwrap();
        assert!(offline.contains("尚无实时采样数据"));
    }
}
