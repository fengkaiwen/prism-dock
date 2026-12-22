#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod commands;
mod state;

use crate::bridge::spawn_event_bridge;
use crate::state::{AppBridgeState, StateMirror};
use futures::StreamExt;
use prism_core::correlator::correlate_topology;
use prism_core::model::{
    format_bytes, format_rate_bps, format_uptime, BackendCommand, BackendEvent, ConnectionState,
    DockerSnapshot, HostMetricsSample, NodeHealthReport, RawHostListeningSocket, ServerConfig,
    SystemInfo,
};
use prism_core::ssh_worker::{cleanup_runtime_sock_dir, start_backend};
use prism_core::tray::ICON_32_RGBA;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WindowEvent};
use tokio::sync::RwLock;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,russh=warn")),
        )
        .init();

    // Headless telemetry verification CLI mode (`prism-dock --verify-once`)
    if std::env::args().any(|a| a == "--verify-once") {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        rt.block_on(run_headless_verification());
        return;
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let mirror = Arc::new(RwLock::new(StateMirror::new()));
            let (cmd_tx, event_rx) = tauri::async_runtime::block_on(async { start_backend(false) });

            let bridge_state = AppBridgeState {
                cmd_tx: cmd_tx.clone(),
                mirror: mirror.clone(),
            };
            app.manage(bridge_state);

            // Build native system tray
            let show_item = MenuItem::with_id(app, "show", "打开 PrismDock 主面板", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let quit_item = MenuItem::with_id(app, "quit", "彻底退出 PrismDock", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &sep, &quit_item])?;

            let icon = tauri::image::Image::new_owned(ICON_32_RGBA.to_vec(), 32, 32);
            let cmd_tx_menu = cmd_tx.clone();
            let cmd_tx_click = cmd_tx.clone();

            TrayIconBuilder::with_id("main-tray")
                .icon(icon)
                .tooltip("PrismDock — 服务器与容器实时监控")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                            let _ = cmd_tx_menu.send(BackendCommand::SetWindowVisible(true));
                        }
                    }
                    "quit" => {
                        let _ = cmd_tx_menu.send(BackendCommand::Shutdown);
                        cleanup_runtime_sock_dir();
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(move |tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(win) = app.get_webview_window("main") {
                            let visible = win.is_visible().unwrap_or(false);
                            if visible {
                                let _ = win.hide();
                                let _ = cmd_tx_click.send(BackendCommand::SetWindowVisible(false));
                            } else {
                                let _ = win.show();
                                let _ = win.unminimize();
                                let _ = win.set_focus();
                                let _ = cmd_tx_click.send(BackendCommand::SetWindowVisible(true));
                            }
                        }
                    }
                })
                .build(app)?;

            // Hook main window close -> hide to tray (minimizes remote polling frequency)
            if let Some(win) = app.get_webview_window("main") {
                #[cfg(target_os = "macos")]
                {
                    let _ = window_vibrancy::apply_vibrancy(
                        &win,
                        window_vibrancy::NSVisualEffectMaterial::HudWindow,
                        None,
                        Some(18.0),
                    );
                }

                let win_clone = win.clone();
                let cmd_tx_close = cmd_tx.clone();
                win.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = win_clone.hide();
                        let _ = cmd_tx_close.send(BackendCommand::SetWindowVisible(false));
                    }
                });
            }

            spawn_event_bridge(app.handle().clone(), mirror, event_rx);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_initial_state,
            commands::send_backend_command,
            commands::send_agent_command,
            commands::save_ui_prefs,
            commands::parse_ssh_input,
            commands::translate_provision_err,
            commands::translate_conn_err,
            commands::get_cloud_guide,
            commands::analyze_deletion,
            commands::preview_key_path,
            commands::build_quick_fix_clean_disk,
            commands::build_quick_fix_start_container,
            commands::build_quick_fix_start_compose,
            commands::decode_binding_code,
            commands::encode_binding_code,
            commands::generate_operator_keypair,
            commands::generate_relay_key,
            commands::read_relay_pubkey_preview,
            commands::hide_to_tray,
            commands::quit_app,
        ])
        .run(tauri::generate_context!())
        .expect("error while running PrismDock Tauri application");
}

async fn run_headless_verification() {
    println!("=== 启动实机无侵入 SSH + Docker 隧道全链路采样验证 ===");
    let (cmd_tx, mut stream) = start_backend(true);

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
        if let Some(ref h) = n.health {
            println!(
                "  健康结论: {} [{}] {}",
                h.level.emoji(),
                h.level.label_cn(),
                h.headline
            );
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
                "  硬件: CPU {:.1}% | RAM {}/{} ({:.1}%) | NET ↓{} ↑{}",
                m.cpu_total_pct,
                format_bytes(m.mem_used_bytes),
                format_bytes(m.mem_total_bytes),
                m.mem_pct(),
                format_rate_bps(m.net_rx_bps),
                format_rate_bps(m.net_tx_bps),
            );
        }
        let empty = Vec::new();
        let raw_containers = n
            .docker
            .as_ref()
            .map(|d| &d.containers)
            .unwrap_or(&empty);
        let topo = correlate_topology(raw_containers, &HashMap::new(), &n.sockets);
        println!("  容器总数: {} | 宿主机监听端口: {}", topo.containers.len(), topo.host_ports.len());
    }

    let _ = cmd_tx.send(BackendCommand::Shutdown);
    tokio::time::sleep(Duration::from_millis(150)).await;
    cleanup_runtime_sock_dir();
}
