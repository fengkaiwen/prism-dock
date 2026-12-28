use crate::agent::runtime::{spawn_agent_runtime, AgentDeps, SessionEntry, SharedSessions};
use crate::agent::snapshot::SharedSnapshots;
use crate::alerts::{dispatch_notification, send_test_notification, AlertManager, AlertSettings};
use crate::collector_docker::{
    poll_docker_lowfreq, poll_docker_snapshot, stream_container_logs_task, DockerCollectorState,
};
use crate::collector_host::{
    HostStreamStatefulParser, FRAME_END_MARKER, REMOTE_LOWFREQ_SCRIPT, REMOTE_STREAM_SCRIPT,
};
use crate::correlator::correlate_topology;
use crate::health::{evaluate_node_health, HealthEvalInput};
use crate::model::{
    BackendCommand, BackendEvent, ConnectionState, DockerSnapshot, HealthLevel, HistoryRange,
    NodeHealthReport, NodePollingMode, ServerConfig, SshHop, SshRoute, TimelineEvent,
};
use crate::quick_fix::{
    build_help_summary, dispatch_help_packet, execute_quick_fix, fetch_problem_log_excerpt,
    HelpContext, QuickFixResult,
};
use crate::relay::{
    list_online_relay_customers, register_relay_customer_in_ssh_config,
    run_customer_relay_supervisor, CustomerRelayConfig, RelayTunnelStatus,
};
use crate::remote_assist::{
    check_remote_assist_status, enable_remote_assist, fetch_remote_assist_audit,
    revoke_remote_assist, AssistStatus,
};
use crate::ssh_config::{discover_servers_from_default, user_home_dir};
pub(crate) use crate::ssh_host_key::SshClientHandler;
use crate::ssh_host_key::{
    known_hosts_path, lookup_target_for_hop, prefer_known_host_key_algorithms,
    remove_known_hosts_entries,
};
use crate::ssh_manage::{
    execute_server_deletion, provision_new_server_pipeline, restore_server_from_trash,
};
use crate::storage::HistoryStore;
use crate::tray::{PlatformTrayHandle, TrayNodeSummary};
use crate::vendor::{AppMode, CustomerBinding, OperatorProfile, VendorRuntimeState};
use bollard::Docker;
use chrono::Local;
use futures::channel::mpsc as futures_mpsc;
use futures::SinkExt;
use russh::keys::{key::PrivateKeyWithHashAlg, load_public_key, load_secret_key};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch, RwLock};

type SharedDockerClients = Arc<RwLock<HashMap<String, Docker>>>;
type SharedTrayStats = Arc<RwLock<HashMap<String, TrayNodeSummary>>>;
type SharedVendorState = Arc<RwLock<VendorRuntimeState>>;

/// TCP + SSH banner timeout for the last (or only) candidate route of a node, and per tunneled hop.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Fast-fail timeout for non-final routes of a multi-route node (e.g. LAN direct before jump host).
const FAST_ROUTE_TIMEOUT: Duration = Duration::from_secs(3);
/// While connected via a fallback route, how often to retry the preferred routes.
const PREFERRED_ROUTE_PROBE_INTERVAL: Duration = Duration::from_secs(60);

/// Per-node supervisor task handle kept by the backend loop.
struct NodeTask {
    abort: tokio::task::AbortHandle,
    wake: watch::Sender<u64>,
    polling_mode: watch::Sender<NodePollingMode>,
    cfg: ServerConfig,
}

/// Aborts a spawned task when dropped (also when the owning future is cancelled).
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// An authenticated SSH session to a node's target plus the jump-host sessions it is tunneled
/// through. The jump sessions must outlive the target session, so they travel together.
pub(crate) struct SshLink {
    pub handle: russh::client::Handle<SshClientHandler>,
    pub rtt_ms: u32,
    /// Index into `ServerConfig::route_list()` of the route this link uses.
    pub route_idx: usize,
    pub jumps: Vec<russh::client::Handle<SshClientHandler>>,
}

impl std::ops::Deref for SshLink {
    type Target = russh::client::Handle<SshClientHandler>;
    fn deref(&self) -> &Self::Target {
        &self.handle
    }
}

enum SessionExit {
    /// Session ended (error, heartbeat timeout, manual reconnect).
    Lost(String),
    /// A higher-priority route became reachable; switch to this already-authenticated link.
    Switch(SshLink),
}

/// Starts the async backend loop and returns `(cmd_tx, event_rx)`.
pub fn start_backend(
    headless_verify: bool,
) -> (
    mpsc::UnboundedSender<BackendCommand>,
    futures_mpsc::Receiver<BackendEvent>,
) {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
    let (real_event_tx, real_event_rx) = futures_mpsc::channel::<BackendEvent>(256);
    let cmd_tx_inner = cmd_tx.clone();
    tokio::spawn(async move {
        let cmd_tx = cmd_tx_inner;

        // Tap every backend event to keep agent snapshots, health verdicts, history & alerts in sync.
        let snapshots: SharedSnapshots = Arc::new(RwLock::new(Default::default()));
        let sessions: SharedSessions = Arc::new(RwLock::new(HashMap::new()));
        let tray_stats: SharedTrayStats = Arc::new(RwLock::new(HashMap::new()));
        let history: Arc<tokio::sync::Mutex<HistoryStore>> =
            Arc::new(tokio::sync::Mutex::new(HistoryStore::open_default()));
        let alert_settings: Arc<RwLock<AlertSettings>> =
            Arc::new(RwLock::new(AlertSettings::load()));
        let vendor_state: SharedVendorState =
            Arc::new(RwLock::new(VendorRuntimeState::load_from_disk()));
        let assist_statuses: Arc<RwLock<HashMap<String, AssistStatus>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let relay_status_cache: Arc<RwLock<RelayTunnelStatus>> =
            Arc::new(RwLock::new(RelayTunnelStatus::Inactive));
        let health_reports_cache: Arc<RwLock<HashMap<String, NodeHealthReport>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let (reeval_tx, reeval_rx) = watch::channel(0u64);

        let (tap_tx, tap_rx) = futures_mpsc::channel::<BackendEvent>(256);
        tokio::spawn(forward_and_snapshot(
            tap_rx,
            real_event_tx,
            snapshots.clone(),
            history.clone(),
            alert_settings.clone(),
            tray_stats.clone(),
            vendor_state.clone(),
            assist_statuses.clone(),
            relay_status_cache.clone(),
            health_reports_cache.clone(),
            reeval_rx,
            !headless_verify,
        ));
        let mut event_tx = tap_tx;

        let (agent_ev_tx, mut agent_ev_rx) = mpsc::unbounded_channel();
        let agent_tx = spawn_agent_runtime(
            AgentDeps {
                snapshots: snapshots.clone(),
                sessions: sessions.clone(),
                backend_cmd: cmd_tx.clone(),
                events: agent_ev_tx,
            },
            crate::agent::llm::default_factory(),
        );
        let mut agent_fwd = event_tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = agent_ev_rx.recv().await {
                if agent_fwd.send(BackendEvent::Agent(ev)).await.is_err() {
                    break;
                }
            }
        });

        {
            let cfg = alert_settings.read().await.clone();
            let _ = event_tx.send(BackendEvent::AlertSettingsLoaded(cfg)).await;
            let vs = vendor_state.read().await.clone();
            let _ = event_tx.send(BackendEvent::VendorStateUpdated(vs)).await;
            let now = Local::now().timestamp();
            let recent = history.lock().await.recent_events(now - 86_400, 120);
            let _ = event_tx
                .send(BackendEvent::TimelineEventsUpdated(recent))
                .await;
        }

        let tray_handle = PlatformTrayHandle::spawn(event_tx.clone()).await;
        let docker_clients: SharedDockerClients = Arc::new(RwLock::new(HashMap::new()));

        let mut node_tasks: HashMap<String, NodeTask> = HashMap::new();
        let mut active_alias: Option<String> = None;
        let mut window_visible = true;
        let mut active_log_abort: Option<tokio::task::AbortHandle> = None;
        let (relay_target_tx, relay_target_rx) = watch::channel::<Option<(String, u16)>>(None);
        let mut relay_task_abort: Option<tokio::task::AbortHandle> = None;

        let ssh_config_path = user_home_dir().join(".ssh").join("config");
        let mut ssh_config_snapshot = std::fs::read(&ssh_config_path).ok();

        sync_nodes_incremental(
            &mut node_tasks,
            &event_tx,
            &docker_clients,
            &tray_stats,
            &tray_handle,
            &sessions,
            &vendor_state,
            active_alias.as_deref(),
            window_visible,
            headless_verify,
        )
        .await;
        sync_customer_relay_supervisor(
            &mut relay_task_abort,
            &relay_target_tx,
            &relay_target_rx,
            &node_tasks,
            &vendor_state,
            active_alias.as_deref(),
            &event_tx,
            headless_verify,
        )
        .await;

        let tray_stats_clone = tray_stats.clone();
        let tray_handle_clone = tray_handle.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(3));
            loop {
                interval.tick().await;
                let snapshot: Vec<TrayNodeSummary> = {
                    let guard = tray_stats_clone.read().await;
                    let mut list: Vec<TrayNodeSummary> = guard.values().cloned().collect();
                    list.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.alias.cmp(&b.alias)));
                    list
                };
                let total = snapshot.len();
                let online = snapshot.iter().filter(|n| n.online).count();
                tray_handle_clone.update_stats(online, total, snapshot).await;
            }
        });

        let mut ssh_config_poll = tokio::time::interval(Duration::from_secs(2));
        ssh_config_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            let cmd = tokio::select! {
                cmd_opt = cmd_rx.recv() => match cmd_opt {
                    Some(cmd) => cmd,
                    None => break,
                },
                _ = ssh_config_poll.tick() => {
                    let current = std::fs::read(&ssh_config_path).ok();
                    if current != ssh_config_snapshot {
                        ssh_config_snapshot = current;
                        tracing::info!("检测到 ~/.ssh/config 变化，自动同步节点列表");
                        sync_nodes_incremental(
                            &mut node_tasks,
                            &event_tx,
                            &docker_clients,
                            &tray_stats,
                            &tray_handle,
                            &sessions,
                            &vendor_state,
                            active_alias.as_deref(),
                            window_visible,
                            headless_verify,
                        )
                        .await;
                        update_relay_target(&relay_target_tx, &node_tasks, active_alias.as_deref());
                    }
                    continue;
                }
            };
            match cmd {
                BackendCommand::Agent(c) => {
                    let _ = agent_tx.send(c);
                }
                BackendCommand::ReloadSshConfig => {
                    ssh_config_snapshot = std::fs::read(&ssh_config_path).ok();
                    sync_nodes_incremental(
                        &mut node_tasks,
                        &event_tx,
                        &docker_clients,
                        &tray_stats,
                        &tray_handle,
                        &sessions,
                        &vendor_state,
                        active_alias.as_deref(),
                        window_visible,
                        headless_verify,
                    )
                    .await;
                    update_relay_target(&relay_target_tx, &node_tasks, active_alias.as_deref());
                }
                BackendCommand::SetActiveNode { alias } => {
                    active_alias = alias;
                    apply_fleet_polling_modes(
                        &node_tasks,
                        &vendor_state,
                        active_alias.as_deref(),
                        window_visible,
                        headless_verify,
                    )
                    .await;
                    update_relay_target(&relay_target_tx, &node_tasks, active_alias.as_deref());
                }
                BackendCommand::SetWindowVisible(vis) => {
                    if window_visible != vis {
                        window_visible = vis;
                        tracing::info!(
                            "窗口可见性变更: {}（{}）",
                            if vis { "已显示" } else { "已隐藏至托盘" },
                            if vis { "恢复常规采集" } else { "所有节点自动降频至 60s 巡检" }
                        );
                        apply_fleet_polling_modes(
                            &node_tasks,
                            &vendor_state,
                            active_alias.as_deref(),
                            window_visible,
                            headless_verify,
                        )
                        .await;
                    }
                }
                BackendCommand::ReconnectNode { alias } => {
                    if let Some(task) = node_tasks.get(&alias) {
                        let next = *task.wake.borrow() + 1;
                        let _ = task.wake.send(next);
                    }
                }
                BackendCommand::TrustNewHostKey { alias, host, port } => {
                    let kh_path = known_hosts_path();
                    if let Err(e) = remove_known_hosts_entries(&host, port, &kh_path).await {
                        tracing::warn!("清除旧主机密钥 ({}:{}) 失败: {}", host, port, e);
                    } else {
                        tracing::info!(
                            "用户确认信任节点 `{}` 的新主机指纹，已移除旧记录 ({}:{}) 并重连",
                            alias,
                            host,
                            port
                        );
                    }
                    if let Some(task) = node_tasks.get(&alias) {
                        let next = *task.wake.borrow() + 1;
                        let _ = task.wake.send(next);
                    }
                }
                BackendCommand::StartContainerLogs {
                    alias,
                    container_id,
                    container_name,
                } => {
                    tracing::info!(
                        "开启容器实时日志流: {} / {} ({})",
                        alias,
                        container_name,
                        &container_id[..container_id.len().min(12)]
                    );
                    if let Some(prev) = active_log_abort.take() {
                        prev.abort();
                    }
                    let docker_opt = {
                        let guard = docker_clients.read().await;
                        guard.get(&alias).cloned()
                    };
                    if let Some(docker) = docker_opt {
                        let tx_clone = event_tx.clone();
                        let join = tokio::spawn(stream_container_logs_task(
                            docker,
                            alias,
                            container_id,
                            tx_clone,
                        ));
                        active_log_abort = Some(join.abort_handle());
                    } else {
                        let _ = event_tx
                            .send(BackendEvent::ContainerLogError {
                                alias,
                                container_id,
                                error: "当前节点 Docker 隧道尚未就绪".to_string(),
                            })
                            .await;
                    }
                }
                BackendCommand::StopContainerLogs => {
                    if let Some(prev) = active_log_abort.take() {
                        prev.abort();
                    }
                }
                BackendCommand::ProvisionNewServer(req) => {
                    let mut tx_prog = event_tx.clone();
                    let mut tx_done = event_tx.clone();
                    let cmd_tx_reload = cmd_tx.clone();
                    tokio::spawn(async move {
                        let (step_tx, mut step_rx) = mpsc::unbounded_channel::<(u8, String)>();
                        let forward_steps = tokio::spawn(async move {
                            while let Some((step, detail)) = step_rx.recv().await {
                                let _ = tx_prog
                                    .send(BackendEvent::ProvisionProgress { step, detail })
                                    .await;
                            }
                        });

                        let res = provision_new_server_pipeline(req, move |step, msg| {
                            let _ = step_tx.send((step, msg));
                        })
                        .await;
                        let _ = forward_steps.await;

                        match res {
                            Ok((alias, _key_path)) => {
                                let _ = cmd_tx_reload.send(BackendCommand::ReloadSshConfig);
                                let _ = tx_done
                                    .send(BackendEvent::ProvisionFinished { result: Ok(alias) })
                                    .await;
                            }
                            Err(err) => {
                                let _ = tx_done
                                    .send(BackendEvent::ProvisionFinished { result: Err(err) })
                                    .await;
                            }
                        }
                    });
                }
                BackendCommand::DeleteServer {
                    alias,
                    remove_remote_key,
                } => {
                    let remote_sess = if remove_remote_key {
                        sessions.read().await.get(&alias).cloned()
                    } else {
                        None
                    };
                    if let Some(task) = node_tasks.remove(&alias) {
                        task.abort.abort();
                    }
                    docker_clients.write().await.remove(&alias);
                    tray_stats.write().await.remove(&alias);
                    sessions.write().await.remove(&alias);

                    let del_res = execute_server_deletion(
                        &alias,
                        remote_sess.as_ref().map(|e| e.handle.as_ref()),
                    )
                    .await;
                    let mut tx_ev = event_tx.clone();
                    let _ = tx_ev
                        .send(BackendEvent::ServerDeleted {
                            alias,
                            result: del_res,
                        })
                        .await;

                    ssh_config_snapshot = std::fs::read(&ssh_config_path).ok();
                    sync_nodes_incremental(
                        &mut node_tasks,
                        &event_tx,
                        &docker_clients,
                        &tray_stats,
                        &tray_handle,
                        &sessions,
                        &vendor_state,
                        active_alias.as_deref(),
                        window_visible,
                        headless_verify,
                    )
                    .await;
                    update_relay_target(&relay_target_tx, &node_tasks, active_alias.as_deref());
                }
                BackendCommand::UndoDeleteServer { trash_dir } => {
                    let res = restore_server_from_trash(&trash_dir).await;
                    let restored_alias = res.as_ref().ok().cloned();
                    let _ = event_tx
                        .send(BackendEvent::ServerRestored { result: res })
                        .await;
                    if restored_alias.is_some() {
                        ssh_config_snapshot = std::fs::read(&ssh_config_path).ok();
                        sync_nodes_incremental(
                            &mut node_tasks,
                            &event_tx,
                            &docker_clients,
                            &tray_stats,
                            &tray_handle,
                            &sessions,
                            &vendor_state,
                            restored_alias.as_deref().or(active_alias.as_deref()),
                            window_visible,
                            headless_verify,
                        )
                        .await;
                        update_relay_target(&relay_target_tx, &node_tasks, active_alias.as_deref());
                    }
                }
                BackendCommand::UpdateAlertSettings(new_cfg) => {
                    if let Err(e) = new_cfg.save() {
                        tracing::warn!("保存告警配置失败: {}", e);
                    }
                    *alert_settings.write().await = new_cfg.clone();
                    let _ = event_tx
                        .send(BackendEvent::AlertSettingsLoaded(new_cfg))
                        .await;
                    let next = *reeval_tx.borrow() + 1;
                    let _ = reeval_tx.send(next);
                }
                BackendCommand::TestAlertChannel { channel, settings } => {
                    let mut tx_res = event_tx.clone();
                    tokio::spawn(async move {
                        let ch_name = channel.label().to_string();
                        match send_test_notification(channel, &settings).await {
                            Ok(msg) => {
                                let _ = tx_res
                                    .send(BackendEvent::AlertTestResult {
                                        channel: ch_name,
                                        ok: true,
                                        message: msg,
                                    })
                                    .await;
                            }
                            Err(err) => {
                                let _ = tx_res
                                    .send(BackendEvent::AlertTestResult {
                                        channel: ch_name,
                                        ok: false,
                                        message: err,
                                    })
                                    .await;
                            }
                        }
                    });
                }
                BackendCommand::RequestNodeHistory { alias, range } => {
                    let now = Local::now().timestamp();
                    let samples = history.lock().await.load_history(&alias, range, now);
                    let _ = event_tx
                        .send(BackendEvent::NodeHistoryLoaded {
                            alias,
                            range,
                            samples,
                        })
                        .await;
                }
                BackendCommand::SaveOperatorProfile(op) => {
                    if let Err(e) = op.save() {
                        tracing::warn!("保存运维模式配置失败: {}", e);
                    }
                    let fresh = VendorRuntimeState::load_from_disk();
                    *vendor_state.write().await = fresh.clone();
                    let _ = event_tx.send(BackendEvent::VendorStateUpdated(fresh)).await;
                    apply_fleet_polling_modes(
                        &node_tasks,
                        &vendor_state,
                        active_alias.as_deref(),
                        window_visible,
                        headless_verify,
                    )
                    .await;
                    sync_customer_relay_supervisor(
                        &mut relay_task_abort,
                        &relay_target_tx,
                        &relay_target_rx,
                        &node_tasks,
                        &vendor_state,
                        active_alias.as_deref(),
                        &event_tx,
                        headless_verify,
                    )
                    .await;
                    refresh_all_assist_statuses(&sessions, &vendor_state, &event_tx).await;
                }
                BackendCommand::ExitOperatorMode => {
                    if let Err(e) = OperatorProfile::remove() {
                        tracing::warn!("退出运维模式失败: {}", e);
                    }
                    let fresh = VendorRuntimeState::load_from_disk();
                    *vendor_state.write().await = fresh.clone();
                    let _ = event_tx.send(BackendEvent::VendorStateUpdated(fresh)).await;
                    apply_fleet_polling_modes(
                        &node_tasks,
                        &vendor_state,
                        active_alias.as_deref(),
                        window_visible,
                        headless_verify,
                    )
                    .await;
                    sync_customer_relay_supervisor(
                        &mut relay_task_abort,
                        &relay_target_tx,
                        &relay_target_rx,
                        &node_tasks,
                        &vendor_state,
                        active_alias.as_deref(),
                        &event_tx,
                        headless_verify,
                    )
                    .await;
                }
                BackendCommand::ApplyCustomerBinding(binding) => {
                    if let Err(e) = binding.save() {
                        tracing::warn!("保存服务商绑定失败: {}", e);
                    }
                    let fresh = VendorRuntimeState::load_from_disk();
                    *vendor_state.write().await = fresh.clone();
                    let _ = event_tx.send(BackendEvent::VendorStateUpdated(fresh)).await;
                    sync_customer_relay_supervisor(
                        &mut relay_task_abort,
                        &relay_target_tx,
                        &relay_target_rx,
                        &node_tasks,
                        &vendor_state,
                        active_alias.as_deref(),
                        &event_tx,
                        headless_verify,
                    )
                    .await;
                    refresh_all_assist_statuses(&sessions, &vendor_state, &event_tx).await;
                }
                BackendCommand::ClearCustomerBinding => {
                    if let Err(e) = CustomerBinding::clear() {
                        tracing::warn!("解除服务商绑定失败: {}", e);
                    }
                    let fresh = VendorRuntimeState::load_from_disk();
                    *vendor_state.write().await = fresh.clone();
                    let _ = event_tx.send(BackendEvent::VendorStateUpdated(fresh)).await;
                    sync_customer_relay_supervisor(
                        &mut relay_task_abort,
                        &relay_target_tx,
                        &relay_target_rx,
                        &node_tasks,
                        &vendor_state,
                        active_alias.as_deref(),
                        &event_tx,
                        headless_verify,
                    )
                    .await;
                }
                BackendCommand::SaveCustomerRegistry(reg) => {
                    if let Err(e) = reg.save() {
                        tracing::warn!("保存客户档案失败: {}", e);
                    }
                    let fresh = VendorRuntimeState::load_from_disk();
                    *vendor_state.write().await = fresh.clone();
                    let _ = event_tx.send(BackendEvent::VendorStateUpdated(fresh)).await;
                }
                BackendCommand::ToggleRemoteAssist { alias, enable } => {
                    let sess_opt = sessions.read().await.get(&alias).cloned();
                    let prof_opt = vendor_state.read().await.active_vendor_profile().cloned();
                    let mut tx = event_tx.clone();
                    tokio::spawn(async move {
                        let Some(entry) = sess_opt else {
                            let _ = tx
                                .send(BackendEvent::RemoteAssistActionFinished {
                                    alias,
                                    ok: false,
                                    message: "服务器当前未在线，无法修改远程协助授权".into(),
                                })
                                .await;
                            return;
                        };
                        let Some(profile) = prof_opt else {
                            let _ = tx
                                .send(BackendEvent::RemoteAssistActionFinished {
                                    alias,
                                    ok: false,
                                    message: "尚未绑定服务商或配置服务商公钥".into(),
                                })
                                .await;
                            return;
                        };
                        let res = if enable {
                            enable_remote_assist(entry.handle.as_ref(), &profile).await
                        } else {
                            revoke_remote_assist(entry.handle.as_ref(), &profile.vendor_id).await
                        };
                        match res {
                            Ok(()) => {
                                let st = if enable {
                                    AssistStatus::Enabled
                                } else {
                                    AssistStatus::Disabled
                                };
                                let _ = tx
                                    .send(BackendEvent::RemoteAssistStatusUpdated {
                                        alias: alias.clone(),
                                        status: st,
                                    })
                                    .await;
                                let msg = if enable {
                                    format!(
                                        "已为 `{}` 开启服务商（{}）远程协助授权",
                                        alias, profile.vendor_name
                                    )
                                } else {
                                    format!(
                                        "已关闭 `{}` 的远程协助授权并移除服务商公钥，服务商立即失去登录权限",
                                        alias
                                    )
                                };
                                let _ = tx
                                    .send(BackendEvent::RemoteAssistActionFinished {
                                        alias,
                                        ok: true,
                                        message: msg,
                                    })
                                    .await;
                            }
                            Err(e) => {
                                let _ = tx
                                    .send(BackendEvent::RemoteAssistActionFinished {
                                        alias,
                                        ok: false,
                                        message: e,
                                    })
                                    .await;
                            }
                        }
                    });
                }
                BackendCommand::RefreshRemoteAssistStatus { alias } => {
                    let sess_opt = sessions.read().await.get(&alias).cloned();
                    let prof_opt = vendor_state.read().await.active_vendor_profile().cloned();
                    let mut tx = event_tx.clone();
                    tokio::spawn(async move {
                        if let (Some(entry), Some(profile)) = (sess_opt, prof_opt) {
                            let status = match check_remote_assist_status(
                                entry.handle.as_ref(),
                                &profile.vendor_id,
                            )
                            .await
                            {
                                Ok(true) => AssistStatus::Enabled,
                                Ok(false) => AssistStatus::Disabled,
                                Err(e) => AssistStatus::Error(e),
                            };
                            let _ = tx
                                .send(BackendEvent::RemoteAssistStatusUpdated { alias, status })
                                .await;
                        }
                    });
                }
                BackendCommand::FetchRemoteAssistAudit { alias } => {
                    let sess_opt = sessions.read().await.get(&alias).cloned();
                    let prof_opt = vendor_state.read().await.active_vendor_profile().cloned();
                    let mut tx = event_tx.clone();
                    tokio::spawn(async move {
                        let Some(entry) = sess_opt else {
                            let _ = tx
                                .send(BackendEvent::RemoteAssistActionFinished {
                                    alias,
                                    ok: false,
                                    message: "服务器当前未在线，无法读取操作记录".into(),
                                })
                                .await;
                            return;
                        };
                        let Some(profile) = prof_opt else {
                            let _ = tx
                                .send(BackendEvent::RemoteAssistActionFinished {
                                    alias,
                                    ok: false,
                                    message: "尚未绑定服务商".into(),
                                })
                                .await;
                            return;
                        };
                        match fetch_remote_assist_audit(&alias, entry.handle.as_ref(), &profile)
                            .await
                        {
                            Ok(view) => {
                                let _ = tx
                                    .send(BackendEvent::RemoteAssistStatusUpdated {
                                        alias: alias.clone(),
                                        status: view.status.clone(),
                                    })
                                    .await;
                                let _ = tx
                                    .send(BackendEvent::RemoteAssistAuditLoaded(view))
                                    .await;
                            }
                            Err(e) => {
                                let _ = tx
                                    .send(BackendEvent::RemoteAssistActionFinished {
                                        alias,
                                        ok: false,
                                        message: format!("读取服务商操作记录失败: {}", e),
                                    })
                                    .await;
                            }
                        }
                    });
                }
                BackendCommand::RefreshOnlineRelayCustomers => {
                    let vs = vendor_state.read().await.clone();
                    let relay_alias = find_relay_jump_alias(&node_tasks, &vs);
                    let sess_opt = match relay_alias {
                        Some(ref a) => sessions.read().await.get(a).cloned(),
                        None => None,
                    };
                    let mut tx = event_tx.clone();
                    tokio::spawn(async move {
                        let Some(op) = vs.operator else {
                            let _ = tx
                                .send(BackendEvent::OnlineRelayCustomersLoaded(Err(
                                    "请先启用运维模式并配置中转服务器地址".into(),
                                )))
                                .await;
                            return;
                        };
                        let Some(entry) = sess_opt else {
                            let _ = tx
                                .send(BackendEvent::OnlineRelayCustomersLoaded(Err(format!(
                                    "未找到已在线的中转服务器（{}）SSH 连接，请确保中转机已在左侧列表在线",
                                    op.profile.relay_host
                                ))))
                                .await;
                            return;
                        };
                        let res = list_online_relay_customers(
                            entry.handle.as_ref(),
                            &op.profile.relay_user,
                            &vs.customers,
                        )
                        .await;
                        let _ = tx.send(BackendEvent::OnlineRelayCustomersLoaded(res)).await;
                    });
                }
                BackendCommand::ConnectRelayCustomer {
                    customer_id,
                    customer_name,
                    remote_user,
                    relay_jump_alias,
                    socket_path,
                } => {
                    let vs = vendor_state.read().await.clone();
                    let priv_key = vs
                        .operator
                        .as_ref()
                        .map(|o| o.support_private_key_path.clone())
                        .unwrap_or_default();
                    if priv_key.trim().is_empty() {
                        let _ = event_tx
                            .send(BackendEvent::RemoteAssistActionFinished {
                                alias: customer_id,
                                ok: false,
                                message: "尚未配置服务商远程协助私钥，请在「运维模式配置」生成密钥对".into(),
                            })
                            .await;
                    } else {
                        match register_relay_customer_in_ssh_config(
                            &customer_id,
                            &customer_name,
                            &remote_user,
                            &priv_key,
                            &relay_jump_alias,
                            &socket_path,
                        ) {
                            Ok(()) => {
                                let mut reg = vs.customers.clone();
                                if reg.customers.iter().all(|c| c.id != customer_id) {
                                    let _ = reg.upsert(crate::vendor::CustomerRecord {
                                        id: customer_id.clone(),
                                        name: customer_name.clone(),
                                        contact: String::new(),
                                        server_aliases: vec![customer_id.clone()],
                                        access_mode: crate::vendor::CustomerAccessMode::Relay,
                                        notes: String::new(),
                                    });
                                } else {
                                    reg.assign_server(Some(&customer_id), &customer_id);
                                }
                                let _ = reg.save();
                                let fresh = VendorRuntimeState::load_from_disk();
                                *vendor_state.write().await = fresh.clone();
                                let _ =
                                    event_tx.send(BackendEvent::VendorStateUpdated(fresh)).await;
                                ssh_config_snapshot = std::fs::read(&ssh_config_path).ok();
                                sync_nodes_incremental(
                                    &mut node_tasks,
                                    &event_tx,
                                    &docker_clients,
                                    &tray_stats,
                                    &tray_handle,
                                    &sessions,
                                    &vendor_state,
                                    Some(&customer_id),
                                    window_visible,
                                    headless_verify,
                                )
                                .await;
                                let _ = event_tx
                                    .send(BackendEvent::RemoteAssistActionFinished {
                                        alias: customer_id.clone(),
                                        ok: true,
                                        message: format!(
                                            "已接入内网客户 `{}`（经 {} 中转），正在建立监控连接",
                                            customer_id, relay_jump_alias
                                        ),
                                    })
                                    .await;
                            }
                            Err(e) => {
                                let _ = event_tx
                                    .send(BackendEvent::RemoteAssistActionFinished {
                                        alias: customer_id,
                                        ok: false,
                                        message: e,
                                    })
                                    .await;
                            }
                        }
                    }
                }
                BackendCommand::ExecuteQuickFix(plan) => {
                    let alias = plan.alias.clone();
                    let sess_opt = sessions.read().await.get(&alias).cloned();
                    let vs = vendor_state.read().await.clone();
                    let op_vendor = if vs.mode == AppMode::Operator {
                        vs.operator
                            .map(|o| (o.profile.vendor_id, o.profile.vendor_name))
                    } else {
                        None
                    };
                    let history_c = history.clone();
                    let mut tx = event_tx.clone();
                    tokio::spawn(async move {
                        let res = match sess_opt {
                            Some(entry) => {
                                execute_quick_fix(
                                    entry.handle.as_ref(),
                                    &plan,
                                    op_vendor
                                        .as_ref()
                                        .map(|(id, name)| (id.as_str(), name.as_str())),
                                )
                                .await
                            }
                            None => QuickFixResult {
                                alias: plan.alias.clone(),
                                plan_title: plan.title.clone(),
                                ok: false,
                                is_read_only: plan.is_read_only,
                                verified_summary: "服务器当前未在线，无法执行一键修复".into(),
                                detail_output: String::new(),
                                suggest_help: true,
                                target_container: None,
                            },
                        };

                        if !res.is_read_only {
                            let now_ts = Local::now().timestamp();
                            let recent = {
                                let mut h = history_c.lock().await;
                                let id = h.next_event_id();
                                h.append_event(TimelineEvent {
                                    id,
                                    ts: now_ts,
                                    alias: res.alias.clone(),
                                    level: if res.ok {
                                        HealthLevel::Healthy
                                    } else {
                                        HealthLevel::Warning
                                    },
                                    kind: "quick_fix".into(),
                                    code: format!("quick_fix:{}", plan.id),
                                    title: format!(
                                        "一键修复：{}（{}）",
                                        res.plan_title,
                                        if res.ok { "已恢复" } else { "未完全恢复" }
                                    ),
                                    detail: res.verified_summary.clone(),
                                    resolved: res.ok,
                                });
                                h.recent_events(now_ts - 86_400, 120)
                            };
                            let _ = tx.send(BackendEvent::TimelineEventsUpdated(recent)).await;
                        }
                        let _ = tx.send(BackendEvent::QuickFixFinished(res)).await;
                    });
                }
                BackendCommand::SendHelpRequest(req) => {
                    let alias = req.alias.clone();
                    let sess_opt = sessions.read().await.get(&alias).cloned();
                    let snap_opt = snapshots.read().await.get(&alias).cloned();
                    let vs = vendor_state.read().await.clone();
                    let assist_st = assist_statuses
                        .read()
                        .await
                        .get(&alias)
                        .cloned()
                        .unwrap_or(AssistStatus::Unknown);
                    let relay_st = relay_status_cache.read().await.clone();
                    let health_rep = health_reports_cache
                        .read()
                        .await
                        .get(&alias)
                        .cloned()
                        .unwrap_or_default();
                    let history_c = history.clone();
                    let mut tx = event_tx.clone();
                    tokio::spawn(async move {
                        let now_ts = Local::now().timestamp();
                        let recent_events = history_c
                            .lock()
                            .await
                            .recent_events(now_ts - 86_400, 30);

                        let docker_opt = snap_opt
                            .as_ref()
                            .filter(|s| s.docker.available)
                            .map(|s| &s.docker);
                        let fetched_log = match req.extra_log_excerpt {
                            Some(ref s) if !s.trim().is_empty() => Some(s.clone()),
                            _ => match sess_opt {
                                Some(ref entry) => {
                                    fetch_problem_log_excerpt(
                                        entry.handle.as_ref(),
                                        req.focus_container.as_deref(),
                                        docker_opt,
                                    )
                                    .await
                                }
                                None => None,
                            },
                        };

                        let conn_fallback = ConnectionState::Offline {
                            detail: "当前未在线".into(),
                        };
                        let conn_ref = snap_opt
                            .as_ref()
                            .and_then(|s| s.connection.as_ref())
                            .unwrap_or(&conn_fallback);
                        let (title, body) = build_help_summary(&HelpContext {
                            server: snap_opt.as_ref().and_then(|s| s.config.as_ref()),
                            connection: conn_ref,
                            health: &health_rep,
                            latest: snap_opt.as_ref().and_then(|s| s.latest.as_ref()),
                            docker: docker_opt,
                            recent_events: &recent_events,
                            binding: vs.customer_binding.as_ref(),
                            assist_status: &assist_st,
                            relay_status: &relay_st,
                            log_excerpt: fetched_log.as_deref(),
                            user_note: &req.user_note,
                        });
                        let res = dispatch_help_packet(
                            &alias,
                            vs.active_vendor_profile(),
                            &title,
                            &body,
                        )
                        .await;

                        let recent = {
                            let mut h = history_c.lock().await;
                            let id = h.next_event_id();
                            let detail = if !res.sent_channels.is_empty() {
                                format!("已推送至：{}", res.sent_channels.join("、"))
                            } else {
                                "已生成脱敏求助诊断包".into()
                            };
                            h.append_event(TimelineEvent {
                                id,
                                ts: now_ts,
                                alias: alias.clone(),
                                level: HealthLevel::Warning,
                                kind: "help_sent".into(),
                                code: "help_request".into(),
                                title: "已发起一键求助".into(),
                                detail,
                                resolved: false,
                            });
                            h.recent_events(now_ts - 86_400, 120)
                        };
                        let _ = tx.send(BackendEvent::TimelineEventsUpdated(recent)).await;
                        let _ = tx.send(BackendEvent::HelpRequestFinished(res)).await;
                    });
                }
                BackendCommand::Shutdown => {
                    if let Some(prev) = active_log_abort.take() {
                        prev.abort();
                    }
                    if let Some(prev) = relay_task_abort.take() {
                        prev.abort();
                    }
                    for (_, task) in node_tasks.drain() {
                        task.abort.abort();
                    }
                    history.lock().await.flush_all();
                    tray_handle.shutdown().await;
                    cleanup_runtime_sock_dir();
                    break;
                }
            }
        }
    });
    (cmd_tx, real_event_rx)
}

async fn forward_and_snapshot(
    mut rx: futures_mpsc::Receiver<BackendEvent>,
    mut out: futures_mpsc::Sender<BackendEvent>,
    snapshots: SharedSnapshots,
    history: Arc<tokio::sync::Mutex<HistoryStore>>,
    alert_settings: Arc<RwLock<AlertSettings>>,
    tray_stats: SharedTrayStats,
    vendor_state: SharedVendorState,
    assist_statuses: Arc<RwLock<HashMap<String, AssistStatus>>>,
    relay_status_cache: Arc<RwLock<RelayTunnelStatus>>,
    health_reports_cache: Arc<RwLock<HashMap<String, NodeHealthReport>>>,
    mut reeval_rx: watch::Receiver<u64>,
    dispatch_alerts: bool,
) {
    use futures::StreamExt;

    let mut offline_since: HashMap<String, i64> = HashMap::new();
    let mut has_ever_connected: HashSet<String> = HashSet::new();
    let mut recent_oom_ts: HashMap<String, i64> = HashMap::new();
    let mut prev_restart_counts: HashMap<String, HashMap<String, u32>> = HashMap::new();
    // alias -> (container_id -> last timestamp when restart_count increased or state was "restarting")
    let mut escalating_containers: HashMap<String, HashMap<String, i64>> = HashMap::new();
    let mut disk_forecast_cache: HashMap<String, (i64, Option<f32>)> = HashMap::new();
    let mut last_health: HashMap<String, NodeHealthReport> = HashMap::new();
    let mut loaded_initial_history: HashSet<String> = HashSet::new();
    let mut alert_mgr = AlertManager::default();

    let mut periodic_tick = tokio::time::interval(Duration::from_secs(15));
    periodic_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        enum Wake {
            Event(Option<BackendEvent>),
            Periodic,
            Reeval,
        }
        let wake = tokio::select! {
            ev = rx.next() => Wake::Event(ev),
            _ = periodic_tick.tick() => Wake::Periodic,
            res = reeval_rx.changed() => {
                if res.is_err() {
                    continue;
                }
                Wake::Reeval
            }
        };

        let now_ts = Local::now().timestamp();
        let mut aliases_to_eval: Vec<String> = Vec::new();
        let mut extra_events_recorded = false;
        let mut post_forward_history: Vec<(String, Vec<crate::model::HostMetricsSample>)> =
            Vec::new();

        match wake {
            Wake::Event(None) => break,
            Wake::Event(Some(ev)) => {
                {
                    let mut snaps = snapshots.write().await;
                    match &ev {
                        BackendEvent::ServersDiscovered(list) => {
                            let keep: HashSet<&str> =
                                list.iter().map(|s| s.alias.as_str()).collect();
                            snaps.retain(|k, _| keep.contains(k.as_str()));
                            offline_since.retain(|k, _| keep.contains(k.as_str()));
                            prev_restart_counts.retain(|k, _| keep.contains(k.as_str()));
                            escalating_containers.retain(|k, _| keep.contains(k.as_str()));
                            last_health.retain(|k, _| keep.contains(k.as_str()));
                            for s in list {
                                snaps.entry(s.alias.clone()).or_default().config = Some(s.clone());
                                if loaded_initial_history.insert(s.alias.clone()) {
                                    let samples = history.lock().await.load_history(
                                        &s.alias,
                                        HistoryRange::Min30,
                                        now_ts,
                                    );
                                    if !samples.is_empty() {
                                        post_forward_history.push((s.alias.clone(), samples));
                                    }
                                }
                            }
                        }
                        BackendEvent::NodeConnectionChanged { alias, state } => {
                            snaps.entry(alias.clone()).or_default().connection =
                                Some(state.clone());
                            let is_retry_connecting = matches!(state, ConnectionState::Connecting)
                                && offline_since.contains_key(alias);
                            if state.is_online() {
                                has_ever_connected.insert(alias.clone());
                                offline_since.remove(alias);
                            } else if !matches!(state, ConnectionState::Connecting) {
                                offline_since.entry(alias.clone()).or_insert(now_ts);
                            }
                            let mut h = history.lock().await;
                            let mut next_id = || h.next_event_id();
                            if let Some(te) = alert_mgr.process_connection_change(
                                alias,
                                state,
                                now_ts,
                                &mut next_id,
                            ) {
                                h.append_event(te);
                                extra_events_recorded = true;
                            }
                            // Keep prior failure report & active alerts intact during reconnect
                            // attempts so `Timeout/HostKeyChanged -> Connecting -> ...` never
                            // resolves and re-fires desktop/webhook notifications on every retry.
                            if !is_retry_connecting {
                                aliases_to_eval.push(alias.clone());
                            }
                        }
                        BackendEvent::NodeHostUpdated {
                            alias,
                            sys_info,
                            metrics,
                            raw_sockets,
                        } => {
                            let e = snaps.entry(alias.clone()).or_default();
                            e.sys_info = sys_info.clone();
                            e.latest = Some(metrics.clone());
                            e.raw_sockets = raw_sockets.clone();
                            if metrics.oom_kill_delta > 0 {
                                recent_oom_ts.insert(alias.clone(), now_ts);
                            }
                            history.lock().await.record_sample(alias, metrics);
                            aliases_to_eval.push(alias.clone());
                        }
                        BackendEvent::NodeDockerUpdated { alias, docker } => {
                            snaps.entry(alias.clone()).or_default().docker = docker.clone();
                            if docker.available {
                                let prev_rc =
                                    prev_restart_counts.entry(alias.clone()).or_default();
                                let esc = escalating_containers.entry(alias.clone()).or_default();
                                update_restart_escalations(
                                    &docker.containers,
                                    prev_rc,
                                    esc,
                                    now_ts,
                                );
                                if esc.is_empty() {
                                    escalating_containers.remove(alias);
                                }
                            }
                            let mut h = history.lock().await;
                            let mut next_id = || h.next_event_id();
                            let evs = alert_mgr.process_docker_transitions(
                                alias,
                                docker,
                                now_ts,
                                &mut next_id,
                            );
                            for te in evs {
                                h.append_event(te);
                                extra_events_recorded = true;
                            }
                            aliases_to_eval.push(alias.clone());
                        }
                        BackendEvent::ServerDeleted {
                            alias,
                            result: Ok(_),
                        } => {
                            snaps.remove(alias);
                            offline_since.remove(alias);
                            has_ever_connected.remove(alias);
                            recent_oom_ts.remove(alias);
                            prev_restart_counts.remove(alias);
                            escalating_containers.remove(alias);
                            disk_forecast_cache.remove(alias);
                            last_health.remove(alias);
                            loaded_initial_history.remove(alias);
                            alert_mgr.remove_node(alias);
                        }
                        BackendEvent::RemoteAssistStatusUpdated { alias, status } => {
                            assist_statuses
                                .write()
                                .await
                                .insert(alias.clone(), status.clone());
                        }
                        BackendEvent::RelayTunnelStatusChanged(st) => {
                            *relay_status_cache.write().await = st.clone();
                        }
                        _ => {}
                    }
                }
                if out.send(ev).await.is_err() {
                    break;
                }
                for (alias, samples) in post_forward_history {
                    if out
                        .send(BackendEvent::NodeHistoryLoaded {
                            alias,
                            range: HistoryRange::Min30,
                            samples,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
            Wake::Periodic => {
                // Re-evaluate all offline nodes so the 60s grace timer promotes to Critical.
                for alias in offline_since.keys() {
                    aliases_to_eval.push(alias.clone());
                }
                // Prune restart-loop escalations whose cooldown expired between Docker polls.
                if !escalating_containers.is_empty() {
                    let snaps = snapshots.read().await;
                    let esc_aliases: Vec<String> = escalating_containers.keys().cloned().collect();
                    for alias in esc_aliases {
                        let cleared = match (snaps.get(&alias), escalating_containers.get_mut(&alias))
                        {
                            (Some(node), Some(esc)) if node.docker.available => {
                                prune_expired_restart_escalations(
                                    &node.docker.containers,
                                    esc,
                                    now_ts,
                                )
                            }
                            _ => false,
                        };
                        if escalating_containers
                            .get(&alias)
                            .map(|m| m.is_empty())
                            .unwrap_or(false)
                        {
                            escalating_containers.remove(&alias);
                        }
                        if cleared && !aliases_to_eval.contains(&alias) {
                            aliases_to_eval.push(alias);
                        }
                    }
                }
            }
            Wake::Reeval => {
                let snaps = snapshots.read().await;
                aliases_to_eval.extend(snaps.keys().cloned());
            }
        }

        if aliases_to_eval.is_empty() && !extra_events_recorded {
            continue;
        }

        let cfg = alert_settings.read().await.clone();
        for alias in aliases_to_eval {
            // Refresh disk forecast at most every 5 minutes per node
            let disk_days = match disk_forecast_cache.get(&alias) {
                Some(&(cached_ts, val)) if now_ts.saturating_sub(cached_ts) < 300 => val,
                _ => {
                    let val = history
                        .lock()
                        .await
                        .estimate_disk_days_to_full(&alias, now_ts);
                    disk_forecast_cache.insert(alias.clone(), (now_ts, val));
                    val
                }
            };

            let report_opt = {
                let snaps = snapshots.read().await;
                snaps.get(&alias).map(|node| {
                    let conn = node
                        .connection
                        .clone()
                        .unwrap_or(ConnectionState::Connecting);
                    let esc_vec: Vec<String> = escalating_containers
                        .get(&alias)
                        .map(|m| m.keys().cloned().collect())
                        .unwrap_or_default();
                    let docker_ref = if node.docker.available {
                        Some(&node.docker)
                    } else {
                        None
                    };
                    evaluate_node_health(
                        &HealthEvalInput {
                            connection: &conn,
                            offline_since_ts: offline_since.get(&alias).copied(),
                            has_ever_connected: has_ever_connected.contains(&alias),
                            now_ts,
                            sys_info: &node.sys_info,
                            latest: node.latest.as_ref(),
                            recent_oom_ts: recent_oom_ts.get(&alias).copied(),
                            docker: docker_ref,
                            escalating_containers: &esc_vec,
                            disk_days_to_full: disk_days,
                        },
                        &cfg.thresholds,
                    )
                })
            };

            let Some(report) = report_opt else {
                continue;
            };

            let transition = {
                let mut h = history.lock().await;
                let mut next_id = || h.next_event_id();
                let tr = alert_mgr.process_health_report(
                    &alias,
                    &report,
                    &cfg,
                    now_ts,
                    &mut next_id,
                );
                for te in &tr.events {
                    h.append_event(te.clone());
                    extra_events_recorded = true;
                }
                tr
            };

            if dispatch_alerts {
                let vs_now = vendor_state.read().await;
                // Operator Mode pushes all alerts to group webhooks; Customer Mode bound to a
                // vendor only pushes on explicit Help to avoid duplicate group alerts.
                let allow_webhooks =
                    vs_now.mode == AppMode::Operator || vs_now.customer_binding.is_none();
                drop(vs_now);
                for notif in transition.notifications {
                    let settings_c = cfg.clone();
                    tokio::spawn(async move {
                        dispatch_notification(&settings_c, &notif, allow_webhooks).await;
                    });
                }
            }

            {
                let mut guard = tray_stats.write().await;
                if let Some(entry) = guard.get_mut(&alias) {
                    entry.level = report.level;
                    if report.level != HealthLevel::Healthy {
                        entry.summary = report.headline.clone();
                    }
                }
            }

            health_reports_cache
                .write()
                .await
                .insert(alias.clone(), report.clone());

            let changed = last_health.get(&alias) != Some(&report);
            if changed {
                last_health.insert(alias.clone(), report.clone());
                if out
                    .send(BackendEvent::NodeHealthUpdated {
                        alias,
                        health: report,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }

        if extra_events_recorded {
            let recent = history.lock().await.recent_events(now_ts - 86_400, 120);
            if out
                .send(BackendEvent::TimelineEventsUpdated(recent))
                .await
                .is_err()
            {
                return;
            }
        }
    }
}

/// Finds the operator's `~/.ssh/config` alias matching `operator.profile.relay_host`.
fn find_relay_jump_alias(
    node_tasks: &HashMap<String, NodeTask>,
    vs: &VendorRuntimeState,
) -> Option<String> {
    let relay_host = vs.operator.as_ref()?.profile.relay_host.trim();
    if relay_host.is_empty() {
        return None;
    }
    node_tasks
        .iter()
        .find(|(_, t)| t.cfg.hostname == relay_host || t.cfg.alias == relay_host)
        .map(|(a, _)| a.clone())
}

fn update_relay_target(
    target_tx: &watch::Sender<Option<(String, u16)>>,
    node_tasks: &HashMap<String, NodeTask>,
    active_alias: Option<&str>,
) {
    let chosen_task = active_alias
        .and_then(|a| node_tasks.get(a))
        .or_else(|| {
            node_tasks
                .iter()
                .min_by_key(|(k, _)| *k)
                .map(|(_, v)| v)
        });
    let chosen = chosen_task.map(|t| {
        if let Some(direct) = t.cfg.routes.iter().find(|r| r.is_direct()) {
            (direct.target.hostname.clone(), direct.target.port)
        } else {
            (t.cfg.hostname.clone(), t.cfg.port)
        }
    });
    if *target_tx.borrow() != chosen {
        let _ = target_tx.send(chosen);
    }
}

async fn sync_customer_relay_supervisor(
    relay_task_abort: &mut Option<tokio::task::AbortHandle>,
    target_tx: &watch::Sender<Option<(String, u16)>>,
    target_rx: &watch::Receiver<Option<(String, u16)>>,
    node_tasks: &HashMap<String, NodeTask>,
    vendor_state: &SharedVendorState,
    active_alias: Option<&str>,
    event_tx: &futures_mpsc::Sender<BackendEvent>,
    headless_verify: bool,
) {
    if let Some(prev) = relay_task_abort.take() {
        prev.abort();
    }
    update_relay_target(target_tx, node_tasks, active_alias);
    if headless_verify {
        return;
    }

    let vs = vendor_state.read().await.clone();
    if vs.mode != AppMode::Customer {
        let mut tx = event_tx.clone();
        let _ = tx
            .send(BackendEvent::RelayTunnelStatusChanged(
                RelayTunnelStatus::Inactive,
            ))
            .await;
        return;
    }
    let Some(binding) = vs.customer_binding else {
        let mut tx = event_tx.clone();
        let _ = tx
            .send(BackendEvent::RelayTunnelStatusChanged(
                RelayTunnelStatus::Inactive,
            ))
            .await;
        return;
    };
    let Some(pem) = binding
        .profile
        .relay_private_key_pem
        .filter(|s| !s.trim().is_empty())
    else {
        let mut tx = event_tx.clone();
        let _ = tx
            .send(BackendEvent::RelayTunnelStatusChanged(
                RelayTunnelStatus::Inactive,
            ))
            .await;
        return;
    };
    if binding.profile.relay_host.trim().is_empty() {
        return;
    }

    let cfg = CustomerRelayConfig {
        customer_id: binding.customer_id,
        relay_host: binding.profile.relay_host,
        relay_port: binding.profile.relay_port,
        relay_user: binding.profile.relay_user,
        relay_private_key_pem: pem,
    };
    let rx_c = target_rx.clone();
    let tx_c = event_tx.clone();
    let join = tokio::spawn(run_customer_relay_supervisor(cfg, rx_c, move |st| {
        let mut t = tx_c.clone();
        let _ = t.try_send(BackendEvent::RelayTunnelStatusChanged(st));
    }));
    *relay_task_abort = Some(join.abort_handle());
}

async fn desired_polling_mode(
    alias: &str,
    vendor_state: &SharedVendorState,
    active_alias: Option<&str>,
    window_visible: bool,
    headless_verify: bool,
) -> NodePollingMode {
    if headless_verify {
        return NodePollingMode::Realtime;
    }
    if !window_visible {
        return NodePollingMode::LowFreq;
    }
    let vs = vendor_state.read().await;
    let use_fleet_lowfreq = vs.mode == AppMode::Operator
        && vs
            .operator
            .as_ref()
            .map(|o| o.low_freq_polling_enabled)
            .unwrap_or(true);
    if !use_fleet_lowfreq {
        return NodePollingMode::Realtime;
    }
    if active_alias == Some(alias) {
        NodePollingMode::Realtime
    } else {
        NodePollingMode::LowFreq
    }
}

async fn apply_fleet_polling_modes(
    node_tasks: &HashMap<String, NodeTask>,
    vendor_state: &SharedVendorState,
    active_alias: Option<&str>,
    window_visible: bool,
    headless_verify: bool,
) {
    for (alias, task) in node_tasks {
        let target = desired_polling_mode(
            alias,
            vendor_state,
            active_alias,
            window_visible,
            headless_verify,
        )
        .await;
        if *task.polling_mode.borrow() != target {
            let _ = task.polling_mode.send(target);
        }
    }
}

async fn refresh_all_assist_statuses(
    sessions: &SharedSessions,
    vendor_state: &SharedVendorState,
    event_tx: &futures_mpsc::Sender<BackendEvent>,
) {
    let Some(profile) = vendor_state.read().await.active_vendor_profile().cloned() else {
        return;
    };
    let entries: Vec<(String, SessionEntry)> = sessions
        .read()
        .await
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (alias, entry) in entries {
        let mut tx = event_tx.clone();
        let vid = profile.vendor_id.clone();
        tokio::spawn(async move {
            let status = match check_remote_assist_status(entry.handle.as_ref(), &vid).await {
                Ok(true) => AssistStatus::Enabled,
                Ok(false) => AssistStatus::Disabled,
                Err(e) => AssistStatus::Error(e),
            };
            let _ = tx
                .send(BackendEvent::RemoteAssistStatusUpdated { alias, status })
                .await;
        });
    }
}

async fn sync_nodes_incremental(
    node_tasks: &mut HashMap<String, NodeTask>,
    event_tx: &futures_mpsc::Sender<BackendEvent>,
    docker_clients: &SharedDockerClients,
    tray_stats: &SharedTrayStats,
    tray_handle: &PlatformTrayHandle,
    sessions: &SharedSessions,
    vendor_state: &SharedVendorState,
    active_alias: Option<&str>,
    window_visible: bool,
    headless_verify: bool,
) {
    let servers = discover_servers_from_default();
    let active_aliases: HashSet<String> = servers.iter().map(|s| s.alias.clone()).collect();

    // Drop nodes that disappeared, and restart nodes whose resolved config/routes changed.
    let stale: Vec<String> = node_tasks
        .iter()
        .filter(|(k, task)| {
            !active_aliases.contains(*k)
                || servers
                    .iter()
                    .any(|s| &s.alias == *k && s != &task.cfg)
        })
        .map(|(k, _)| k.clone())
        .collect();
    for alias in stale {
        if active_aliases.contains(&alias) {
            tracing::info!("节点 `{}` 配置或线路已变化，重建连接", alias);
        }
        if let Some(task) = node_tasks.remove(&alias) {
            task.abort.abort();
        }
        docker_clients.write().await.remove(&alias);
        tray_stats.write().await.remove(&alias);
        sessions.write().await.remove(&alias);
    }

    let mut tx = event_tx.clone();
    let _ = tx
        .send(BackendEvent::ServersDiscovered(servers.clone()))
        .await;

    for server in servers {
        if node_tasks.contains_key(&server.alias) {
            continue;
        }
        let alias = server.alias.clone();
        {
            let mut guard = tray_stats.write().await;
            guard.insert(
                alias.clone(),
                TrayNodeSummary {
                    alias: alias.clone(),
                    online: false,
                    level: HealthLevel::Healthy,
                    summary: "连接中...".to_string(),
                },
            );
        }
        let (wake_tx, wake_rx) = watch::channel(0u64);
        let init_mode = desired_polling_mode(
            &alias,
            vendor_state,
            active_alias,
            window_visible,
            headless_verify,
        )
        .await;
        let (mode_tx, mode_rx) = watch::channel(init_mode);
        let tx_clone = event_tx.clone();
        let dc_clone = docker_clients.clone();
        let ts_clone = tray_stats.clone();
        let sess_clone = sessions.clone();
        let vs_clone = vendor_state.clone();
        let task_cfg = server.clone();
        let join = tokio::spawn(run_node_supervisor(
            server, tx_clone, dc_clone, ts_clone, sess_clone, vs_clone, wake_rx, mode_rx,
        ));
        node_tasks.insert(
            alias,
            NodeTask {
                abort: join.abort_handle(),
                wake: wake_tx,
                polling_mode: mode_tx,
                cfg: task_cfg,
            },
        );
    }

    let snapshot: Vec<TrayNodeSummary> = {
        let guard = tray_stats.read().await;
        guard.values().cloned().collect()
    };
    let total = snapshot.len();
    let online = snapshot.iter().filter(|n| n.online).count();
    tray_handle.update_stats(online, total, snapshot).await;
}

async fn run_node_supervisor(
    cfg: ServerConfig,
    mut event_tx: futures_mpsc::Sender<BackendEvent>,
    docker_clients: SharedDockerClients,
    tray_stats: SharedTrayStats,
    sessions: SharedSessions,
    vendor_state: SharedVendorState,
    mut wake_rx: watch::Receiver<u64>,
    mut mode_rx: watch::Receiver<NodePollingMode>,
) {
    let mut backoff_secs = 2_u64;
    // Already-authenticated link handed over by the preferred-route probe (no reconnect gap).
    let mut pending_link: Option<SshLink> = None;

    loop {
        let link_res = match pending_link.take() {
            Some(link) => Ok(link),
            None => {
                update_node_status(
                    &cfg.alias,
                    ConnectionState::Connecting,
                    &mut event_tx,
                    &tray_stats,
                )
                .await;
                connect_and_authenticate(&cfg).await
            }
        };

        match link_res {
            Ok(link) => {
                backoff_secs = 2;
                let SshLink {
                    handle,
                    rtt_ms,
                    route_idx,
                    jumps,
                } = link;
                let routes = cfg.route_list();
                let route = cfg
                    .shows_route()
                    .then(|| routes.get(route_idx).map(|r| r.label()))
                    .flatten();
                if let Some(ref r) = route {
                    tracing::info!("节点 `{}` 已连接，线路: {}", cfg.alias, r);
                }
                let connected_at = Local::now().format("%H:%M:%S").to_string();
                update_node_status(
                    &cfg.alias,
                    ConnectionState::Online {
                        rtt_ms,
                        connected_at,
                        route,
                    },
                    &mut event_tx,
                    &tray_stats,
                )
                .await;

                let session = Arc::new(handle);
                sessions.write().await.insert(
                    cfg.alias.clone(),
                    SessionEntry {
                        handle: session.clone(),
                        user: cfg.user.clone(),
                    },
                );

                // Best-effort check of vendor remote-assistance authorization once connected.
                if let Some(profile) = vendor_state.read().await.active_vendor_profile().cloned() {
                    let sess_c = session.clone();
                    let alias_c = cfg.alias.clone();
                    let mut tx_c = event_tx.clone();
                    tokio::spawn(async move {
                        let status = match check_remote_assist_status(
                            sess_c.as_ref(),
                            &profile.vendor_id,
                        )
                        .await
                        {
                            Ok(true) => AssistStatus::Enabled,
                            Ok(false) => AssistStatus::Disabled,
                            Err(e) => AssistStatus::Error(e),
                        };
                        let _ = tx_c
                            .send(BackendEvent::RemoteAssistStatusUpdated {
                                alias: alias_c,
                                status,
                            })
                            .await;
                    });
                }

                let exit = run_connected_node_session(
                    &cfg,
                    session,
                    route_idx,
                    &mut event_tx,
                    &docker_clients,
                    &tray_stats,
                    &mut wake_rx,
                    &mut mode_rx,
                )
                .await;
                sessions.write().await.remove(&cfg.alias);
                docker_clients.write().await.remove(&cfg.alias);
                // Target session is gone; now the jump sessions can be released.
                drop(jumps);

                match exit {
                    SessionExit::Switch(better) => {
                        tracing::info!(
                            "节点 `{}` 首选线路已恢复，切换到: {}",
                            cfg.alias,
                            routes
                                .get(better.route_idx)
                                .map(|r| r.label())
                                .unwrap_or_default()
                        );
                        pending_link = Some(better);
                        continue;
                    }
                    SessionExit::Lost(reason) => {
                        update_node_status(
                            &cfg.alias,
                            ConnectionState::Offline { detail: reason },
                            &mut event_tx,
                            &tray_stats,
                        )
                        .await;
                    }
                }
            }
            Err(
                conn_state @ (ConnectionState::MissingKey { .. }
                | ConnectionState::HostKeyChanged { .. }),
            ) => {
                // Retrying cannot help until the user fixes the key / confirms the new fingerprint.
                update_node_status(&cfg.alias, conn_state, &mut event_tx, &tray_stats).await;
                if wake_rx.changed().await.is_err() {
                    return;
                }
                continue;
            }
            Err(conn_state) => {
                update_node_status(&cfg.alias, conn_state, &mut event_tx, &tray_stats).await;
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {
                backoff_secs = (backoff_secs * 2).min(30);
            }
            res = wake_rx.changed() => {
                if res.is_err() {
                    return;
                }
                backoff_secs = 2;
            }
        }
    }
}

async fn update_node_status(
    alias: &str,
    state: ConnectionState,
    event_tx: &mut futures_mpsc::Sender<BackendEvent>,
    tray_stats: &SharedTrayStats,
) {
    {
        let mut guard = tray_stats.write().await;
        // Preserve existing abnormal tray badge during transient reconnect attempts
        let preserve_abnormal = matches!(state, ConnectionState::Connecting)
            && guard
                .get(alias)
                .map(|prev| prev.level != HealthLevel::Healthy)
                .unwrap_or(false);
        if !preserve_abnormal {
            let level = match &state {
                ConnectionState::Online { .. } | ConnectionState::Connecting => {
                    HealthLevel::Healthy
                }
                ConnectionState::HostKeyChanged { .. }
                | ConnectionState::MissingKey { .. }
                | ConnectionState::AuthFailed { .. } => HealthLevel::Critical,
                ConnectionState::Timeout { .. } | ConnectionState::Offline { .. } => {
                    HealthLevel::Warning
                }
            };
            guard.insert(
                alias.to_string(),
                TrayNodeSummary {
                    alias: alias.to_string(),
                    online: state.is_online(),
                    level,
                    summary: state.short_label(),
                },
            );
        }
    }
    let _ = event_tx
        .send(BackendEvent::NodeConnectionChanged {
            alias: alias.to_string(),
            state,
        })
        .await;
}

fn ssh_client_config(kh_host: &str, kh_port: u16) -> Arc<russh::client::Config> {
    let mut ssh_cfg = russh::client::Config::default();
    ssh_cfg.nodelay = true;
    ssh_cfg.inactivity_timeout = Some(Duration::from_secs(50));
    ssh_cfg.keepalive_interval = Some(Duration::from_secs(10));
    ssh_cfg.keepalive_max = 4;
    prefer_known_host_key_algorithms(&mut ssh_cfg, kh_host, kh_port);
    Arc::new(ssh_cfg)
}

/// Connects to a node trying its routes in priority order (direct first, then `ProxyJump` /
/// `HostKeyAlias` fallbacks) and returns the first link that authenticates.
pub(crate) async fn connect_and_authenticate(cfg: &ServerConfig) -> Result<SshLink, ConnectionState> {
    let routes = cfg.route_list();
    connect_routes(&cfg.alias, &routes, routes.len()).await
}

/// Tries `routes[..limit]` in order. Every route except the node's last candidate uses the 3s
/// fast-fail timeout so an unreachable LAN address does not delay the jump-host fallback.
async fn connect_routes(
    alias: &str,
    routes: &[SshRoute],
    limit: usize,
) -> Result<SshLink, ConnectionState> {
    let multi = routes.len() > 1;
    let mut failures: Vec<(String, ConnectionState)> = Vec::new();

    for (idx, route) in routes.iter().enumerate().take(limit) {
        let is_last_candidate = idx + 1 == routes.len();
        let first_hop_timeout = if multi && !is_last_candidate {
            FAST_ROUTE_TIMEOUT
        } else {
            CONNECT_TIMEOUT
        };
        match connect_route(route, first_hop_timeout).await {
            Ok((handle, rtt_ms, jumps)) => {
                return Ok(SshLink {
                    handle,
                    rtt_ms,
                    route_idx: idx,
                    jumps,
                });
            }
            Err(state) => {
                tracing::debug!(
                    "节点 `{}` 线路 [{}] 不可用: {}",
                    alias,
                    route.label(),
                    state.detail_message().unwrap_or_default()
                );
                failures.push((route.label(), state));
            }
        }
    }

    if failures.len() <= 1 {
        return Err(failures
            .pop()
            .map(|(_, s)| s)
            .unwrap_or_else(|| ConnectionState::Offline {
                detail: "没有可用的连接线路".to_string(),
            }));
    }

    // Multi-route: keep every route's reason so the diagnostic panel explains each attempt.
    let combined = failures
        .iter()
        .map(|(label, s)| {
            format!(
                "[{}] {}",
                label,
                s.detail_message()
                    .map(str::to_string)
                    .unwrap_or_else(|| s.short_label())
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let all_missing_key = failures
        .iter()
        .all(|(_, s)| matches!(s, ConnectionState::MissingKey { .. }));
    let host_key_changed = failures
        .iter()
        .rev()
        .find(|(_, s)| matches!(s, ConnectionState::HostKeyChanged { .. }))
        .map(|(_, s)| s.clone());
    let last = failures.pop().map(|(_, s)| s).expect("non-empty");
    Err(if let Some(hkc) = host_key_changed {
        replace_detail(hkc, combined)
    } else if all_missing_key {
        ConnectionState::MissingKey {
            missing_path: combined,
        }
    } else {
        replace_detail(last, combined)
    })
}

fn replace_detail(state: ConnectionState, detail: String) -> ConnectionState {
    match state {
        ConnectionState::MissingKey { .. } => ConnectionState::MissingKey {
            missing_path: detail,
        },
        ConnectionState::HostKeyChanged {
            host,
            port,
            fingerprint,
            ..
        } => ConnectionState::HostKeyChanged {
            detail,
            host,
            port,
            fingerprint,
        },
        ConnectionState::AuthFailed { .. } => ConnectionState::AuthFailed { detail },
        ConnectionState::Timeout { .. } => ConnectionState::Timeout { detail },
        ConnectionState::Offline { .. } => ConnectionState::Offline { detail },
        other => other,
    }
}

fn prefix_detail(state: ConnectionState, prefix: &str) -> ConnectionState {
    if prefix.is_empty() {
        return state;
    }
    match state.detail_message() {
        Some(d) => {
            let detail = format!("{}{}", prefix, d);
            replace_detail(state, detail)
        }
        None => state,
    }
}

/// Establishes one route hop by hop: TCP to the first hop, then a `direct-tcpip` channel through
/// each authenticated hop to the next (same as `ssh -J`). Returns the target session, the measured
/// RTT to the target's SSH banner, and the jump sessions that must stay alive.
async fn connect_route(
    route: &SshRoute,
    first_hop_timeout: Duration,
) -> Result<
    (
        russh::client::Handle<SshClientHandler>,
        u32,
        Vec<russh::client::Handle<SshClientHandler>>,
    ),
    ConnectionState,
> {
    let hops: Vec<&SshHop> = route
        .jumps
        .iter()
        .chain(std::iter::once(&route.target))
        .collect();
    let mut jumps: Vec<russh::client::Handle<SshClientHandler>> = Vec::new();

    for (i, hop) in hops.iter().enumerate() {
        let is_target = i + 1 == hops.len();
        let prefix = if is_target {
            String::new()
        } else {
            format!("跳板 {}: ", hop.alias)
        };

        if let Some(missing) = missing_identity_file(hop) {
            return Err(prefix_detail(
                ConnectionState::MissingKey {
                    missing_path: format!("私钥不存在: {}", missing),
                },
                &prefix,
            ));
        }

        let t0 = Instant::now();
        let target_relay_sock = if is_target {
            route.relay_socket.as_deref()
        } else {
            None
        };
        let opened = match jumps.last() {
            None => open_tcp_session(hop, first_hop_timeout).await,
            Some(via) => open_tunneled_session(via, hop, target_relay_sock).await,
        };
        let mut session = opened.map_err(|s| prefix_detail(s, &prefix))?;
        let rtt_ms = t0.elapsed().as_millis().min(9999) as u32;

        authenticate_hop(&mut session, hop)
            .await
            .map_err(|s| prefix_detail(s, &prefix))?;

        if is_target {
            return Ok((session, rtt_ms, jumps));
        }
        jumps.push(session);
    }
    unreachable!("route always contains a target hop")
}

/// With `IdentitiesOnly yes` and only missing key files, authentication can never succeed.
fn missing_identity_file(hop: &SshHop) -> Option<String> {
    if hop.identities_only
        && !hop.identity_files.is_empty()
        && !hop.identity_files.iter().any(|p| p.exists())
    {
        return hop.identity_files.first().map(|p| p.display().to_string());
    }
    None
}

async fn open_tcp_session(
    hop: &SshHop,
    timeout: Duration,
) -> Result<russh::client::Handle<SshClientHandler>, ConnectionState> {
    let (kh_host, kh_port) = lookup_target_for_hop(hop);
    let ssh_cfg = ssh_client_config(&kh_host, kh_port);
    let (handler, mismatch_slot) = SshClientHandler::new(kh_host, kh_port, true);
    let connect_fut = russh::client::connect(ssh_cfg, (hop.hostname.as_str(), hop.port), handler);
    match tokio::time::timeout(timeout, connect_fut).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => {
            if let Some(m) = mismatch_slot.lock().ok().and_then(|mut g| g.take()) {
                return Err(ConnectionState::HostKeyChanged {
                    detail: m.detail_message(),
                    host: m.host,
                    port: m.port,
                    fingerprint: m.presented_fingerprint,
                });
            }
            Err(ConnectionState::Offline {
                detail: format!("连接被拒绝或网络不可达: {}", e),
            })
        }
        Err(_) => Err(ConnectionState::Timeout {
            detail: format!(
                "连接 {}:{} 超时 ({}s TCP/SSH Banner 握手未完成)",
                hop.hostname,
                hop.port,
                timeout.as_secs()
            ),
        }),
    }
}

/// Opens `direct-tcpip` (or `direct-streamlocal` for intranet customer relay sockets) through an
/// authenticated jump session and runs the SSH handshake over it.
async fn open_tunneled_session(
    via: &russh::client::Handle<SshClientHandler>,
    hop: &SshHop,
    relay_socket: Option<&str>,
) -> Result<russh::client::Handle<SshClientHandler>, ConnectionState> {
    let (kh_host, kh_port) = lookup_target_for_hop(hop);
    let ssh_cfg = ssh_client_config(&kh_host, kh_port);
    let (handler, mismatch_slot) = SshClientHandler::new(kh_host, kh_port, true);
    let fut = async {
        let channel = match relay_socket {
            Some(sock_path) => via
                .channel_open_direct_streamlocal(sock_path)
                .await
                .map_err(|e| ConnectionState::Offline {
                    detail: format!("客户内网中转通道未在线或不可达 ({}): {}", sock_path, e),
                })?,
            None => via
                .channel_open_direct_tcpip(
                    hop.hostname.clone(),
                    u32::from(hop.port),
                    "127.0.0.1",
                    0,
                )
                .await
                .map_err(|e| ConnectionState::Offline {
                    detail: format!("跳板无法转发到 {}:{}: {}", hop.hostname, hop.port, e),
                })?,
        };
        russh::client::connect_stream(ssh_cfg, channel.into_stream(), handler)
            .await
            .map_err(|e| {
                if let Some(m) = mismatch_slot.lock().ok().and_then(|mut g| g.take()) {
                    return ConnectionState::HostKeyChanged {
                        detail: m.detail_message(),
                        host: m.host,
                        port: m.port,
                        fingerprint: m.presented_fingerprint,
                    };
                }
                ConnectionState::Offline {
                    detail: format!("经跳板与 {}:{} 握手失败: {}", hop.hostname, hop.port, e),
                }
            })
    };
    match tokio::time::timeout(CONNECT_TIMEOUT, fut).await {
        Ok(res) => res,
        Err(_) => Err(ConnectionState::Timeout {
            detail: format!(
                "经跳板连接 {}:{} 超时 ({}s SSH Banner 握手未完成)",
                hop.hostname,
                hop.port,
                CONNECT_TIMEOUT.as_secs()
            ),
        }),
    }
}

async fn authenticate_hop(
    session: &mut russh::client::Handle<SshClientHandler>,
    hop: &SshHop,
) -> Result<(), ConnectionState> {
    let rsa_hash = session
        .best_supported_rsa_hash()
        .await
        .ok()
        .flatten()
        .flatten();

    let mut candidate_files = hop.identity_files.clone();
    if candidate_files.is_empty() && !hop.identities_only {
        let ssh_dir = user_home_dir().join(".ssh");
        for def in ["id_ed25519", "id_rsa", "id_ecdsa"] {
            let p = ssh_dir.join(def);
            if p.exists() {
                candidate_files.push(p);
            }
        }
    }

    // 1. Direct unencrypted key files
    for key_path in &candidate_files {
        if !key_path.exists() {
            continue;
        }
        if let Ok(secret_key) = load_secret_key(key_path, None) {
            let hash_for_key = if secret_key.algorithm().is_rsa() {
                rsa_hash
            } else {
                None
            };
            let key_with_alg = PrivateKeyWithHashAlg::new(Arc::new(secret_key), hash_for_key);
            if let Ok(res) = session
                .authenticate_publickey(&hop.user, key_with_alg)
                .await
            {
                if res.success() {
                    return Ok(());
                }
            }
        }
    }

    // 2. OS SSH Agent (Unix `$SSH_AUTH_SOCK` or Windows OpenSSH Named Pipe `\\.\pipe\openssh-ssh-agent`)
    let allowed_pubkeys: Vec<_> = if hop.identities_only && !candidate_files.is_empty() {
        candidate_files
            .iter()
            .filter_map(|p| {
                let pub_path = PathBuf::from(format!("{}.pub", p.display()));
                load_public_key(&pub_path).ok()
            })
            .collect()
    } else {
        Vec::new()
    };

    if try_ssh_agent_auth(session, &hop.user, &allowed_pubkeys, rsa_hash).await {
        return Ok(());
    }

    Err(ConnectionState::AuthFailed {
        detail: format!("SSH 公钥认证未通过 ({}@{})", hop.user, hop.hostname),
    })
}

#[cfg(unix)]
async fn try_ssh_agent_auth(
    session: &mut russh::client::Handle<SshClientHandler>,
    user: &str,
    allowed_pubkeys: &[russh::keys::PublicKey],
    rsa_hash: Option<russh::keys::HashAlg>,
) -> bool {
    let Ok(sock_path) = std::env::var("SSH_AUTH_SOCK") else {
        return false;
    };
    let Ok(stream) = tokio::net::UnixStream::connect(&sock_path).await else {
        return false;
    };
    authenticate_via_agent_stream(session, stream, user, allowed_pubkeys, rsa_hash).await
}

#[cfg(windows)]
async fn try_ssh_agent_auth(
    session: &mut russh::client::Handle<SshClientHandler>,
    user: &str,
    allowed_pubkeys: &[russh::keys::PublicKey],
    rsa_hash: Option<russh::keys::HashAlg>,
) -> bool {
    let Ok(pipe) = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(r"\\.\pipe\openssh-ssh-agent")
    else {
        return false;
    };
    authenticate_via_agent_stream(session, pipe, user, allowed_pubkeys, rsa_hash).await
}

async fn authenticate_via_agent_stream<S>(
    session: &mut russh::client::Handle<SshClientHandler>,
    stream: S,
    user: &str,
    allowed_pubkeys: &[russh::keys::PublicKey],
    rsa_hash: Option<russh::keys::HashAlg>,
) -> bool
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let mut agent = russh::keys::agent::client::AgentClient::connect(stream);
    let Ok(identities) = agent.request_identities().await else {
        return false;
    };
    for id in identities {
        let pubkey = id.public_key().into_owned();
        if !allowed_pubkeys.is_empty() && !allowed_pubkeys.iter().any(|ap| ap == &pubkey) {
            continue;
        }
        let hash_for_key = if pubkey.algorithm().is_rsa() {
            rsa_hash
        } else {
            None
        };
        if let Ok(res) = session
            .authenticate_publickey_with(user, pubkey, hash_for_key, &mut agent)
            .await
        {
            if res.success() {
                return true;
            }
        }
    }
    false
}

/// Cross-platform local tunnel guard forwarding to remote `/var/run/docker.sock` over SSH `direct-streamlocal`.
struct LocalDockerTunnel {
    endpoint: String,
    abort_handle: Option<tokio::task::AbortHandle>,
    #[cfg(unix)]
    unix_sock_path: PathBuf,
}

impl LocalDockerTunnel {
    #[cfg(unix)]
    async fn start(
        alias: &str,
        session: Arc<russh::client::Handle<SshClientHandler>>,
    ) -> Option<Self> {
        let sock_path = prepare_node_unix_socket_path(alias);
        let _ = std::fs::remove_file(&sock_path);
        match tokio::net::UnixListener::bind(&sock_path) {
            Ok(listener) => {
                let join = tokio::spawn(async move {
                    while let Ok((mut local_stream, _)) = listener.accept().await {
                        let sess = session.clone();
                        tokio::spawn(async move {
                            if let Ok(ch) = sess
                                .channel_open_direct_streamlocal("/var/run/docker.sock")
                                .await
                            {
                                let mut remote = ch.into_stream();
                                let _ =
                                    tokio::io::copy_bidirectional(&mut local_stream, &mut remote)
                                        .await;
                            }
                        });
                    }
                });
                Some(Self {
                    endpoint: sock_path.to_string_lossy().to_string(),
                    abort_handle: Some(join.abort_handle()),
                    unix_sock_path: sock_path,
                })
            }
            Err(e) => {
                tracing::warn!("创建本地 Unix Socket {:?} 失败: {}", sock_path, e);
                None
            }
        }
    }

    #[cfg(windows)]
    async fn start(
        _alias: &str,
        session: Arc<russh::client::Handle<SshClientHandler>>,
    ) -> Option<Self> {
        match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => {
                let local_addr = listener.local_addr().ok()?;
                let endpoint = format!("http://127.0.0.1:{}", local_addr.port());
                let join = tokio::spawn(async move {
                    while let Ok((mut local_stream, _)) = listener.accept().await {
                        let sess = session.clone();
                        tokio::spawn(async move {
                            if let Ok(ch) = sess
                                .channel_open_direct_streamlocal("/var/run/docker.sock")
                                .await
                            {
                                let mut remote = ch.into_stream();
                                let _ =
                                    tokio::io::copy_bidirectional(&mut local_stream, &mut remote)
                                        .await;
                            }
                        });
                    }
                });
                Some(Self {
                    endpoint,
                    abort_handle: Some(join.abort_handle()),
                })
            }
            Err(e) => {
                tracing::warn!("创建本地回环 Docker 隧道失败: {}", e);
                None
            }
        }
    }

}

/// Dropping the tunnel (including when the node task is cancelled) stops the listener and removes
/// the local socket file.
impl Drop for LocalDockerTunnel {
    fn drop(&mut self) {
        if let Some(ab) = self.abort_handle.take() {
            ab.abort();
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.unix_sock_path);
        }
    }
}

async fn run_connected_node_session(
    cfg: &ServerConfig,
    session: Arc<russh::client::Handle<SshClientHandler>>,
    route_idx: usize,
    event_tx: &mut futures_mpsc::Sender<BackendEvent>,
    docker_clients: &SharedDockerClients,
    tray_stats: &SharedTrayStats,
    wake_rx: &mut watch::Receiver<u64>,
    mode_rx: &mut watch::Receiver<NodePollingMode>,
) -> SessionExit {
    // On a fallback route, periodically retry the preferred routes; a successful probe hands over
    // its authenticated link so the switch has no offline gap.
    let (probe_tx, mut probe_rx) = oneshot::channel::<SshLink>();
    let mut probe_pending = route_idx > 0;
    let _probe_guard = probe_pending.then(|| {
        let alias = cfg.alias.clone();
        let routes = cfg.route_list();
        let join = tokio::spawn(async move {
            let start = tokio::time::Instant::now() + PREFERRED_ROUTE_PROBE_INTERVAL;
            let mut tick = tokio::time::interval_at(start, PREFERRED_ROUTE_PROBE_INTERVAL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                if let Ok(link) = connect_routes(&alias, &routes, route_idx).await {
                    let _ = probe_tx.send(link);
                    break;
                }
            }
        });
        AbortOnDrop(join.abort_handle())
    });

    let tunnel = LocalDockerTunnel::start(&cfg.alias, session.clone()).await;

    let shared_sockets = Arc::new(RwLock::new(Vec::new()));
    let alias_for_docker = cfg.alias.clone();
    let mut docker_event_tx = event_tx.clone();
    let dc_map_clone = docker_clients.clone();
    let sockets_for_docker = shared_sockets.clone();
    let endpoint_opt = tunnel.as_ref().map(|t| t.endpoint.clone());
    let mut docker_mode_rx = mode_rx.clone();

    let docker_task_join = tokio::spawn(async move {
        let Some(endpoint) = endpoint_opt else {
            return;
        };
        let connect_fn = |ep: &str| {
            let ep = ep.to_string();
            async move {
                #[cfg(unix)]
                {
                    crate::collector_docker::connect_docker_over_unix(&ep).await
                }
                #[cfg(windows)]
                {
                    crate::collector_docker::connect_docker_over_http(&ep).await
                }
            }
        };

        let mut docker_client: Option<Docker> = match connect_fn(&endpoint).await {
            Ok(d) => {
                dc_map_clone
                    .write()
                    .await
                    .insert(alias_for_docker.clone(), d.clone());
                Some(d)
            }
            Err(err_msg) => {
                let _ = docker_event_tx
                    .send(BackendEvent::NodeDockerUpdated {
                        alias: alias_for_docker.clone(),
                        docker: DockerSnapshot {
                            available: false,
                            version: None,
                            error: Some(err_msg),
                            containers: Vec::new(),
                        },
                    })
                    .await;
                None
            }
        };

        let mut docker_state = DockerCollectorState::default();

        loop {
            let mode = *docker_mode_rx.borrow_and_update();
            if let Some(ref docker) = docker_client {
                let (raw_snap, pids_map) = match mode {
                    NodePollingMode::Realtime => {
                        poll_docker_snapshot(docker, &mut docker_state).await
                    }
                    NodePollingMode::LowFreq => poll_docker_lowfreq(docker, &mut docker_state).await,
                };
                let host_socks = sockets_for_docker.read().await.clone();
                let topo = correlate_topology(&raw_snap.containers, &pids_map, &host_socks);
                let mut enriched = raw_snap;
                enriched.containers = topo.containers;
                if docker_event_tx
                    .send(BackendEvent::NodeDockerUpdated {
                        alias: alias_for_docker.clone(),
                        docker: enriched,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            } else {
                if docker_state.tick_count % 6 == 5 {
                    if let Ok(d) = connect_fn(&endpoint).await {
                        dc_map_clone
                            .write()
                            .await
                            .insert(alias_for_docker.clone(), d.clone());
                        docker_client = Some(d);
                    }
                }
                docker_state.tick_count = docker_state.tick_count.wrapping_add(1);
            }

            let delay = match mode {
                NodePollingMode::Realtime => Duration::from_millis(2500),
                NodePollingMode::LowFreq => Duration::from_secs(60),
            };
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                res = docker_mode_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
            }
        }
    });
    let _docker_guard = AbortOnDrop(docker_task_join.abort_handle());

    let mut host_parser = HostStreamStatefulParser::new();

    // Outer loop allows seamlessly switching between Realtime (2s) and LowFreq (60s) host scripts
    // on the same SSH session without dropping the connection or jump tunnel.
    let exit_res = 'mode_loop: loop {
        let mode = *mode_rx.borrow_and_update();
        let _ = event_tx
            .send(BackendEvent::NodePollingModeChanged {
                alias: cfg.alias.clone(),
                mode,
            })
            .await;

        let script = match mode {
            NodePollingMode::Realtime => REMOTE_STREAM_SCRIPT,
            NodePollingMode::LowFreq => REMOTE_LOWFREQ_SCRIPT,
        };
        let read_timeout = match mode {
            NodePollingMode::Realtime => Duration::from_secs(35),
            NodePollingMode::LowFreq => Duration::from_secs(95),
        };

        let host_channel = match session.channel_open_session().await {
            Ok(ch) => ch,
            Err(e) => break 'mode_loop SessionExit::Lost(format!("打开采集通道失败: {}", e)),
        };
        if let Err(e) = host_channel.exec(true, script).await {
            break 'mode_loop SessionExit::Lost(format!("启动远端只读采集流失败: {}", e));
        }

        let mut host_reader = BufReader::new(host_channel.into_stream());
        let mut frame_buf = String::with_capacity(16 * 1024);
        let mut line_buf = String::with_capacity(1024);

        loop {
            tokio::select! {
                read_res = tokio::time::timeout(read_timeout, host_reader.read_line(&mut line_buf)) => {
                    match read_res {
                        Ok(Ok(0)) => break 'mode_loop SessionExit::Lost("远端 SSH 采集流已关闭".to_string()),
                        Ok(Ok(_)) => {
                            if line_buf.trim() == FRAME_END_MARKER {
                                let (sys_info, metrics, raw_sockets) = host_parser.parse_frame(&frame_buf);
                                frame_buf.clear();
                                *shared_sockets.write().await = raw_sockets.clone();

                                {
                                    let mut guard = tray_stats.write().await;
                                    let prev_level = guard
                                        .get(&cfg.alias)
                                        .map(|e| e.level)
                                        .unwrap_or(HealthLevel::Healthy);
                                    let summary = if prev_level == HealthLevel::Healthy {
                                        format!(
                                            "CPU {:.0}% · RAM {:.0}%",
                                            metrics.cpu_total_pct,
                                            metrics.mem_pct()
                                        )
                                    } else {
                                        guard
                                            .get(&cfg.alias)
                                            .map(|e| e.summary.clone())
                                            .unwrap_or_else(|| {
                                                format!(
                                                    "CPU {:.0}% · RAM {:.0}%",
                                                    metrics.cpu_total_pct,
                                                    metrics.mem_pct()
                                                )
                                            })
                                    };
                                    guard.insert(
                                        cfg.alias.clone(),
                                        TrayNodeSummary {
                                            alias: cfg.alias.clone(),
                                            online: true,
                                            level: prev_level,
                                            summary,
                                        },
                                    );
                                }

                                let _ = event_tx
                                    .send(BackendEvent::NodeHostUpdated {
                                        alias: cfg.alias.clone(),
                                        sys_info,
                                        metrics,
                                        raw_sockets,
                                    })
                                    .await;
                            } else {
                                frame_buf.push_str(&line_buf);
                            }
                            line_buf.clear();
                        }
                        Ok(Err(e)) => break 'mode_loop SessionExit::Lost(format!("读取 SSH 流出错: {}", e)),
                        Err(_) => break 'mode_loop SessionExit::Lost(format!("远端采集流心跳超时 ({}s)", read_timeout.as_secs())),
                    }
                }
                res = mode_rx.changed() => {
                    if res.is_err() {
                        break 'mode_loop SessionExit::Lost("节点调度通道已关闭".to_string());
                    }
                    let next_mode = *mode_rx.borrow();
                    tracing::info!("节点 `{}` 切换采集模式: {}", cfg.alias, next_mode.label_cn());
                    continue 'mode_loop;
                }
                _ = wake_rx.changed() => {
                    break 'mode_loop SessionExit::Lost("手动触发重新连接".to_string());
                }
                probe = &mut probe_rx, if probe_pending => {
                    match probe {
                        Ok(link) => break 'mode_loop SessionExit::Switch(link),
                        Err(_) => probe_pending = false,
                    }
                }
            }
        }
    };

    drop(_docker_guard);
    drop(tunnel);
    exit_res
}

#[cfg(unix)]
fn runtime_sock_dir() -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("prism-dock-{}", std::process::id()));
    if !dir.exists() {
        let _ = std::fs::create_dir_all(&dir);
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    dir
}

#[cfg(unix)]
fn prepare_node_unix_socket_path(alias: &str) -> PathBuf {
    // Unique per connection so a cancelled old session's cleanup can never delete the socket of
    // a freshly restarted one for the same alias.
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let safe: String = alias
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    runtime_sock_dir().join(format!("docker-{}-{}.sock", safe, seq))
}

pub fn cleanup_runtime_sock_dir() {
    #[cfg(unix)]
    {
        let base = std::env::var("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir());
        let dir = base.join(format!("prism-dock-{}", std::process::id()));
        if dir.exists() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Clear a container's "restarting repeatedly" escalation after it stays running and
/// non-unhealthy for this many seconds without `restart_count` increasing again.
/// Docker Engine never resets `RestartCount` to 0 automatically after auto-restart recovery.
const RESTART_ESCALATION_COOLDOWN_SECS: i64 = 180;

fn update_restart_escalations(
    containers: &[crate::model::ContainerServiceInfo],
    prev_rc: &mut HashMap<String, u32>,
    esc: &mut HashMap<String, i64>,
    now_ts: i64,
) {
    for c in containers {
        let bumped = prev_rc
            .get(&c.id)
            .map(|&old_rc| c.restart_count > old_rc)
            .unwrap_or(false);
        prev_rc.insert(c.id.clone(), c.restart_count);

        if bumped || c.state == "restarting" {
            esc.insert(c.id.clone(), now_ts);
        } else if matches!(c.state.as_str(), "exited" | "dead") {
            // Stopped containers are reported by stopped/OOM rules, not "restarting repeatedly".
            esc.remove(&c.id);
        } else if c.is_running() && c.health.as_deref() != Some("unhealthy") {
            let should_clear = c.restart_count == 0
                || esc
                    .get(&c.id)
                    .map(|&last_ts| {
                        now_ts.saturating_sub(last_ts) >= RESTART_ESCALATION_COOLDOWN_SECS
                    })
                    .unwrap_or(false);
            if should_clear {
                esc.remove(&c.id);
            }
        }
    }
    let active_ids: HashSet<&str> = containers.iter().map(|c| c.id.as_str()).collect();
    prev_rc.retain(|id, _| active_ids.contains(id.as_str()));
    esc.retain(|id, _| active_ids.contains(id.as_str()));
}

fn prune_expired_restart_escalations(
    containers: &[crate::model::ContainerServiceInfo],
    esc: &mut HashMap<String, i64>,
    now_ts: i64,
) -> bool {
    let before = esc.len();
    let by_id: HashMap<&str, &crate::model::ContainerServiceInfo> =
        containers.iter().map(|c| (c.id.as_str(), c)).collect();
    esc.retain(|id, &mut last_ts| {
        let Some(c) = by_id.get(id.as_str()) else {
            return false;
        };
        if c.is_running() && c.health.as_deref() != Some("unhealthy") {
            c.restart_count > 0
                && now_ts.saturating_sub(last_ts) < RESTART_ESCALATION_COOLDOWN_SECS
        } else {
            !matches!(c.state.as_str(), "exited" | "dead")
        }
    });
    esc.len() != before
}

#[cfg(test)]
mod restart_escalation_tests {
    use super::*;
    use crate::model::ContainerServiceInfo;

    fn make_container(
        id: &str,
        state: &str,
        health: Option<&str>,
        restart_count: u32,
    ) -> ContainerServiceInfo {
        ContainerServiceInfo {
            id: id.into(),
            short_id: id.chars().take(12).collect(),
            name: id.into(),
            image: "app:latest".into(),
            compose_project: None,
            compose_service: None,
            state: state.into(),
            status_text: state.into(),
            health: health.map(str::to_string),
            network_mode: "bridge".into(),
            root_pid: None,
            service_role: "Web".into(),
            main_process: "node".into(),
            cpu_pct: 0.0,
            mem_usage_bytes: 0,
            mem_limit_bytes: 0,
            mem_pct: 0.0,
            net_rx_bytes: 0,
            net_tx_bytes: 0,
            blk_read_bytes: 0,
            blk_write_bytes: 0,
            ports: vec![],
            restart_count,
            exit_code: Some(0),
            oom_killed: false,
            finished_at: None,
            restart_policy: Some("unless-stopped".into()),
        }
    }

    #[test]
    fn clears_escalation_after_stable_cooldown_even_when_docker_restart_count_stays_nonzero() {
        let mut prev_rc = HashMap::new();
        let mut esc = HashMap::new();

        // Baseline: running with 0 restarts
        let c0 = vec![make_container("hubei-cs-api", "running", Some("healthy"), 0)];
        update_restart_escalations(&c0, &mut prev_rc, &mut esc, 1_000);
        assert!(esc.is_empty());

        // Host boot race: restarts jump to 6, then container stabilizes healthy (Docker keeps RestartCount=6)
        let c1 = vec![make_container("hubei-cs-api", "running", Some("healthy"), 6)];
        update_restart_escalations(&c1, &mut prev_rc, &mut esc, 1_030);
        assert!(esc.contains_key("hubei-cs-api"));

        // Still within 180s stability window -> stays escalating
        update_restart_escalations(&c1, &mut prev_rc, &mut esc, 1_209);
        assert!(esc.contains_key("hubei-cs-api"));

        // Reaches 180s without further restarts -> automatically clears despite restart_count == 6
        update_restart_escalations(&c1, &mut prev_rc, &mut esc, 1_210);
        assert!(esc.is_empty());
    }

    #[test]
    fn resets_cooldown_on_continued_restarts_and_holds_while_unhealthy() {
        let mut prev_rc = HashMap::new();
        let mut esc = HashMap::new();

        update_restart_escalations(
            &[make_container("api", "running", Some("healthy"), 0)],
            &mut prev_rc,
            &mut esc,
            1_000,
        );
        update_restart_escalations(
            &[make_container("api", "running", Some("healthy"), 2)],
            &mut prev_rc,
            &mut esc,
            1_010,
        );
        assert_eq!(esc.get("api"), Some(&1_010));

        // Another crash at t=1110 refreshes the timer
        update_restart_escalations(
            &[make_container("api", "running", Some("unhealthy"), 3)],
            &mut prev_rc,
            &mut esc,
            1_110,
        );
        assert_eq!(esc.get("api"), Some(&1_110));

        // Even 200s later, while still unhealthy, escalation must NOT clear
        update_restart_escalations(
            &[make_container("api", "running", Some("unhealthy"), 3)],
            &mut prev_rc,
            &mut esc,
            1_350,
        );
        assert!(esc.contains_key("api"));

        // Once healthy again with >= 180s since last restart bump, it clears
        update_restart_escalations(
            &[make_container("api", "running", Some("healthy"), 3)],
            &mut prev_rc,
            &mut esc,
            1_360,
        );
        assert!(esc.is_empty());
    }

    #[test]
    fn clears_immediately_on_manual_stop_or_zero_count_and_via_periodic_prune() {
        let mut prev_rc = HashMap::new();
        let mut esc = HashMap::new();

        update_restart_escalations(
            &[make_container("a", "running", Some("healthy"), 0), make_container("b", "running", None, 0)],
            &mut prev_rc,
            &mut esc,
            100,
        );
        update_restart_escalations(
            &[make_container("a", "running", Some("healthy"), 4), make_container("b", "running", None, 2)],
            &mut prev_rc,
            &mut esc,
            110,
        );
        assert_eq!(esc.len(), 2);

        // Container "a" is manually stopped -> removed so stopped-container rule applies instead
        let snap = vec![
            make_container("a", "exited", None, 4),
            make_container("b", "running", None, 2),
        ];
        update_restart_escalations(&snap, &mut prev_rc, &mut esc, 120);
        assert!(!esc.contains_key("a"));
        assert!(esc.contains_key("b"));

        // Periodic tick before cooldown expires changes nothing
        assert!(!prune_expired_restart_escalations(&snap, &mut esc, 289));
        assert!(esc.contains_key("b"));

        // Periodic tick once cooldown expires clears "b"
        assert!(prune_expired_restart_escalations(&snap, &mut esc, 290));
        assert!(esc.is_empty());
    }
}
