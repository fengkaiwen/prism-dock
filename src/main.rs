#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod alerts;
mod collector_docker;
mod collector_host;
mod correlator;
mod health;
mod model;
mod onboarding;
mod quick_fix;
mod relay;
mod remote_assist;
mod ssh_config;
mod ssh_host_key;
mod ssh_manage;
mod ssh_worker;
mod storage;
mod theme;
mod tray;
mod ui;
mod ui_agent;
mod ui_alerts;
mod ui_chart;
mod ui_simple;
mod ui_vendor;
mod vendor;

use crate::correlator::correlate_topology;
use crate::model::{
    format_bytes, format_rate_bps, format_uptime, BackendCommand, BackendEvent, ConnectionState,
    DockerSnapshot, HostMetricsSample, NodeHealthReport, RawHostListeningSocket, ServerConfig,
    SystemInfo,
};
use futures::StreamExt;
use std::collections::HashMap;
use std::time::Duration;

fn main() -> iced::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,russh=warn")),
        )
        .init();

    // Optional headless verification mode (`rs-server-monitor --verify-once`)
    if std::env::args().any(|a| a == "--verify-once") {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        rt.block_on(run_headless_verification());
        return Ok(());
    }

    iced::daemon(ui::boot, ui::update, ui::view)
        .title(ui::title)
        .theme(ui::theme)
        .style(ui::daemon_style)
        .subscription(ui::subscription)
        .default_font(ui::UI_FONT)
        .run()
}

/// Runs the exact production SSH + `/proc` + `ss` + `direct-streamlocal` Docker + Correlator pipeline
/// for ~11 seconds to verify real telemetry across all `~/.ssh/config` servers.
async fn run_headless_verification() {
    println!("=== 启动实机无侵入 SSH + Docker 隧道全链路采样验证 ===");
    let mut stream = Box::pin(ssh_worker::start_backend_stream());
    let mut cmd_tx = None;

    struct Snap {
        cfg: ServerConfig,
        conn: ConnectionState,
        sys: Option<SystemInfo>,
        metrics: Option<HostMetricsSample>,
        sockets: Vec<RawHostListeningSocket>,
        docker: Option<DockerSnapshot>,
        health: Option<NodeHealthReport>,
    }

    let mut nodes: HashMap<String, Snap> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(11);
    while tokio::time::Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, stream.next()).await {
            Ok(Some(ev)) => match ev {
                BackendEvent::Ready(tx) => cmd_tx = Some(tx),
                BackendEvent::ServersDiscovered(list) => {
                    for s in list {
                        order.push(s.alias.clone());
                        nodes.insert(
                            s.alias.clone(),
                            Snap {
                                cfg: s,
                                conn: ConnectionState::Connecting,
                                sys: None,
                                metrics: None,
                                sockets: Vec::new(),
                                docker: None,
                                health: None,
                            },
                        );
                    }
                }
                BackendEvent::NodeConnectionChanged { alias, state } => {
                    if let Some(n) = nodes.get_mut(&alias) {
                        n.conn = state;
                    }
                }
                BackendEvent::NodeHostUpdated {
                    alias,
                    sys_info,
                    metrics,
                    raw_sockets,
                } => {
                    if let Some(n) = nodes.get_mut(&alias) {
                        n.sys = Some(sys_info);
                        n.metrics = Some(metrics);
                        n.sockets = raw_sockets;
                    }
                }
                BackendEvent::NodeDockerUpdated { alias, docker } => {
                    if let Some(n) = nodes.get_mut(&alias) {
                        n.docker = Some(docker);
                    }
                }
                BackendEvent::NodeHealthUpdated { alias, health } => {
                    if let Some(n) = nodes.get_mut(&alias) {
                        n.health = Some(health);
                    }
                }
                _ => {}
            },
            _ => break,
        }
    }

    for alias in &order {
        let Some(n) = nodes.get(alias) else { continue };
        println!(
            "\n------------------------------------------------------------\n[节点] {} ({}@{}:{}) | 状态: {}",
            n.cfg.alias,
            n.cfg.user,
            n.cfg.hostname,
            n.cfg.port,
            n.conn.short_label()
        );
        if n.cfg.shows_route() {
            let current = match &n.conn {
                ConnectionState::Online {
                    route: Some(r), ..
                } => r.clone(),
                _ => "-".to_string(),
            };
            println!(
                "  线路: 当前 {} | 候选 {}",
                current,
                n.cfg.routes_summary()
            );
        }
        if let Some(ref h) = n.health {
            println!(
                "  健康结论: {} [{}] {}",
                h.level.emoji(),
                h.level.label_cn(),
                h.headline
            );
            for issue in &h.issues {
                println!("    ! [{}] {}", issue.level.label_cn(), issue.title);
            }
        }
        if let Some(err) = n.conn.detail_message() {
            println!("  诊断详情: {}", err);
        }
        if let (Some(ref sys), Some(ref m)) = (&n.sys, &n.metrics) {
            println!(
                "  系统: {} | {} ({}) | {} 核 | 运行 {}",
                sys.hostname,
                sys.os_name,
                sys.arch,
                sys.cpu_cores,
                format_uptime(sys.uptime_secs)
            );
            println!(
                "  硬件: CPU {:.1}% (Load {:.2}/{:.2}/{:.2}) | RAM {}/{} ({:.1}%) | NET ↓{} ↑{} | DISK 读{} 写{}",
                m.cpu_total_pct,
                m.load_1,
                m.load_5,
                m.load_15,
                format_bytes(m.mem_used_bytes),
                format_bytes(m.mem_total_bytes),
                m.mem_pct(),
                format_rate_bps(m.net_rx_bps),
                format_rate_bps(m.net_tx_bps),
                format_rate_bps(m.disk_read_bps),
                format_rate_bps(m.disk_write_bps)
            );
            for d in &m.disks {
                println!(
                    "  分区: {} ({}) -> {} / {} ({:.1}%)",
                    d.mount_point,
                    d.device,
                    format_bytes(d.used_bytes),
                    format_bytes(d.total_bytes),
                    d.used_pct()
                );
            }
        }
        let empty_containers = Vec::new();
        let raw_containers = n
            .docker
            .as_ref()
            .map(|d| &d.containers)
            .unwrap_or(&empty_containers);
        let topo = correlate_topology(raw_containers, &HashMap::new(), &n.sockets);

        if let Some(ref d) = n.docker {
            println!(
                "  Docker: available={} (v{}) | 容器总数: {}",
                d.available,
                d.version.as_deref().unwrap_or("-"),
                topo.containers.len()
            );
            for c in &topo.containers {
                let ports_str = c
                    .ports
                    .iter()
                    .map(|p| format!("[{}{}]", p.exposure.badge_text(), p.display_mapping()))
                    .collect::<Vec<_>>()
                    .join(" ");
                println!(
                    "    - {} | 角色: {} | 网络: {} | CPU {:.1}% | MEM {} | 主进程: {} | 端口: {}",
                    c.name,
                    c.service_role,
                    c.network_mode,
                    c.cpu_pct,
                    format_bytes(c.mem_usage_bytes),
                    c.main_process,
                    if ports_str.is_empty() { "无".to_string() } else { ports_str }
                );
            }
        }
        if !topo.host_ports.is_empty() {
            println!("  宿主机全量监听端口 ({} 条):", topo.host_ports.len());
            for p in &topo.host_ports {
                println!(
                    "    * {:<3} {:<20} [{}] -> 归属: {:<22} | 进程: {:<15} | {}",
                    p.protocol,
                    format!("{}:{}", p.bind_addr, p.host_port.unwrap_or(0)),
                    p.exposure.badge_text(),
                    p.owner_container_name.as_deref().unwrap_or("宿主机原生"),
                    p.process_name,
                    p.service_hint
                );
            }
        }
    }

    if let Some(tx) = cmd_tx {
        let _ = tx.send(BackendCommand::Shutdown);
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    ssh_worker::cleanup_runtime_sock_dir();
}
