use crate::agent::runtime::{spawn_agent_runtime, AgentDeps, SessionEntry, SharedSessions};
use crate::agent::snapshot::SharedSnapshots;
use crate::collector_docker::{
    poll_docker_snapshot, stream_container_logs_task, DockerCollectorState,
};
use crate::collector_host::{HostStreamStatefulParser, FRAME_END_MARKER, REMOTE_STREAM_SCRIPT};
use crate::correlator::correlate_topology;
use crate::model::{BackendCommand, BackendEvent, ConnectionState, DockerSnapshot, ServerConfig};
use crate::ssh_config::{discover_servers_from_default, user_home_dir};
use crate::ssh_manage::{execute_server_deletion, provision_new_server_pipeline};
use crate::tray::{PlatformTrayHandle, TrayNodeSummary};
use bollard::Docker;
use chrono::Local;
use futures::channel::mpsc as futures_mpsc;
use futures::{SinkExt, Stream};
use russh::keys::{
    key::PrivateKeyWithHashAlg, load_public_key, load_secret_key, PublicKeyOrCertificate,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, watch, RwLock};

pub(crate) struct SshClientHandler;

impl russh::client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

type SharedDockerClients = Arc<RwLock<HashMap<String, Docker>>>;
type SharedTrayStats = Arc<RwLock<HashMap<String, TrayNodeSummary>>>;

/// Entry stream for `iced::Subscription::run(start_backend_stream)`.
pub fn start_backend_stream() -> impl Stream<Item = BackendEvent> {
    iced::stream::channel(256, async move |real_event_tx: futures_mpsc::Sender<BackendEvent>| {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();

        // Tap every backend event to keep the agent's node snapshots current.
        let snapshots: SharedSnapshots = Arc::new(RwLock::new(Default::default()));
        let sessions: SharedSessions = Arc::new(RwLock::new(HashMap::new()));
        let (tap_tx, tap_rx) = futures_mpsc::channel::<BackendEvent>(256);
        tokio::spawn(forward_and_snapshot(tap_rx, real_event_tx, snapshots.clone()));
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

        let _ = event_tx.send(BackendEvent::Ready(cmd_tx.clone())).await;

        let tray_handle = PlatformTrayHandle::spawn(event_tx.clone()).await;
        let docker_clients: SharedDockerClients = Arc::new(RwLock::new(HashMap::new()));
        let tray_stats: SharedTrayStats = Arc::new(RwLock::new(HashMap::new()));

        let mut node_tasks: HashMap<String, (tokio::task::AbortHandle, watch::Sender<u64>)> =
            HashMap::new();
        let mut active_log_abort: Option<tokio::task::AbortHandle> = None;

        let ssh_config_path = user_home_dir().join(".ssh").join("config");
        let mut ssh_config_snapshot = std::fs::read(&ssh_config_path).ok();

        sync_nodes_incremental(
            &mut node_tasks,
            &event_tx,
            &docker_clients,
            &tray_stats,
            &tray_handle,
            &sessions,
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
                        )
                        .await;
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
                    )
                    .await;
                }
                BackendCommand::ReconnectNode { alias } => {
                    if let Some((_, trigger)) = node_tasks.get(&alias) {
                        let next = *trigger.borrow() + 1;
                        let _ = trigger.send(next);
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
                BackendCommand::DeleteServer { alias } => {
                    if let Some((ab, _)) = node_tasks.remove(&alias) {
                        ab.abort();
                    }
                    docker_clients.write().await.remove(&alias);
                    tray_stats.write().await.remove(&alias);
                    sessions.write().await.remove(&alias);

                    let del_res = execute_server_deletion(&alias).await;
                    let mut tx_ev = event_tx.clone();
                    let _ = tx_ev
                        .send(BackendEvent::ServerDeleted {
                            alias,
                            result: del_res,
                        })
                        .await;

                    sync_nodes_incremental(
                        &mut node_tasks,
                        &event_tx,
                        &docker_clients,
                        &tray_stats,
                        &tray_handle,
                        &sessions,
                    )
                    .await;
                }
                BackendCommand::Shutdown => {
                    if let Some(prev) = active_log_abort.take() {
                        prev.abort();
                    }
                    for (_, (ab, _)) in node_tasks.drain() {
                        ab.abort();
                    }
                    tray_handle.shutdown().await;
                    cleanup_runtime_sock_dir();
                    break;
                }
            }
        }
    })
}

async fn forward_and_snapshot(
    mut rx: futures_mpsc::Receiver<BackendEvent>,
    mut out: futures_mpsc::Sender<BackendEvent>,
    snapshots: SharedSnapshots,
) {
    use futures::StreamExt;
    while let Some(ev) = rx.next().await {
        {
            let mut snaps = snapshots.write().await;
            match &ev {
                BackendEvent::ServersDiscovered(list) => {
                    let keep: HashSet<&str> = list.iter().map(|s| s.alias.as_str()).collect();
                    snaps.retain(|k, _| keep.contains(k.as_str()));
                    for s in list {
                        snaps.entry(s.alias.clone()).or_default().config = Some(s.clone());
                    }
                }
                BackendEvent::NodeConnectionChanged { alias, state } => {
                    snaps.entry(alias.clone()).or_default().connection = Some(state.clone());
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
                }
                BackendEvent::NodeDockerUpdated { alias, docker } => {
                    snaps.entry(alias.clone()).or_default().docker = docker.clone();
                }
                BackendEvent::ServerDeleted { alias, result: Ok(_) } => {
                    snaps.remove(alias);
                }
                _ => {}
            }
        }
        if out.send(ev).await.is_err() {
            break;
        }
    }
}

async fn sync_nodes_incremental(
    node_tasks: &mut HashMap<String, (tokio::task::AbortHandle, watch::Sender<u64>)>,
    event_tx: &futures_mpsc::Sender<BackendEvent>,
    docker_clients: &SharedDockerClients,
    tray_stats: &SharedTrayStats,
    tray_handle: &PlatformTrayHandle,
    sessions: &SharedSessions,
) {
    let servers = discover_servers_from_default();
    let active_aliases: HashSet<String> = servers.iter().map(|s| s.alias.clone()).collect();

    let stale: Vec<String> = node_tasks
        .keys()
        .filter(|k| !active_aliases.contains(*k))
        .cloned()
        .collect();
    for alias in stale {
        if let Some((ab, _)) = node_tasks.remove(&alias) {
            ab.abort();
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
                    summary: "连接中...".to_string(),
                },
            );
        }
        let (wake_tx, wake_rx) = watch::channel(0u64);
        let tx_clone = event_tx.clone();
        let dc_clone = docker_clients.clone();
        let ts_clone = tray_stats.clone();
        let sess_clone = sessions.clone();
        let join = tokio::spawn(run_node_supervisor(
            server, tx_clone, dc_clone, ts_clone, sess_clone, wake_rx,
        ));
        node_tasks.insert(alias, (join.abort_handle(), wake_tx));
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
    mut wake_rx: watch::Receiver<u64>,
) {
    let mut backoff_secs = 2_u64;

    loop {
        if cfg.identities_only && !cfg.identity_files.is_empty() {
            let any_exists = cfg.identity_files.iter().any(|p| p.exists());
            if !any_exists {
                let missing = cfg
                    .identity_files
                    .first()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let st = ConnectionState::MissingKey {
                    missing_path: format!("私钥不存在: {}", missing),
                };
                update_node_status(&cfg.alias, st, &mut event_tx, &tray_stats).await;
                if wake_rx.changed().await.is_err() {
                    return;
                }
                continue;
            }
        }

        update_node_status(
            &cfg.alias,
            ConnectionState::Connecting,
            &mut event_tx,
            &tray_stats,
        )
        .await;

        match connect_and_authenticate(&cfg).await {
            Ok((session, rtt_ms)) => {
                backoff_secs = 2;
                let connected_at = Local::now().format("%H:%M:%S").to_string();
                update_node_status(
                    &cfg.alias,
                    ConnectionState::Online {
                        rtt_ms,
                        connected_at,
                    },
                    &mut event_tx,
                    &tray_stats,
                )
                .await;

                let session = Arc::new(session);
                sessions.write().await.insert(
                    cfg.alias.clone(),
                    SessionEntry {
                        handle: session.clone(),
                        user: cfg.user.clone(),
                    },
                );
                let session_res = run_connected_node_session(
                    &cfg,
                    session,
                    &mut event_tx,
                    &docker_clients,
                    &tray_stats,
                    &mut wake_rx,
                )
                .await;
                sessions.write().await.remove(&cfg.alias);

                docker_clients.write().await.remove(&cfg.alias);

                if let Err(reason) = session_res {
                    update_node_status(
                        &cfg.alias,
                        ConnectionState::Offline { detail: reason },
                        &mut event_tx,
                        &tray_stats,
                    )
                    .await;
                }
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
        guard.insert(
            alias.to_string(),
            TrayNodeSummary {
                alias: alias.to_string(),
                online: state.is_online(),
                summary: state.short_label(),
            },
        );
    }
    let _ = event_tx
        .send(BackendEvent::NodeConnectionChanged {
            alias: alias.to_string(),
            state,
        })
        .await;
}

pub(crate) async fn connect_and_authenticate(
    cfg: &ServerConfig,
) -> Result<(russh::client::Handle<SshClientHandler>, u32), ConnectionState> {
    let mut ssh_cfg = russh::client::Config::default();
    ssh_cfg.nodelay = true;
    ssh_cfg.inactivity_timeout = Some(Duration::from_secs(50));
    ssh_cfg.keepalive_interval = Some(Duration::from_secs(10));
    ssh_cfg.keepalive_max = 4;
    let ssh_cfg = Arc::new(ssh_cfg);

    let t0 = Instant::now();
    let connect_fut = russh::client::connect(
        ssh_cfg,
        (cfg.hostname.as_str(), cfg.port),
        SshClientHandler,
    );

    let mut session = match tokio::time::timeout(Duration::from_secs(15), connect_fut).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            return Err(ConnectionState::Offline {
                detail: format!("连接被拒绝或网络不可达: {}", e),
            });
        }
        Err(_) => {
            return Err(ConnectionState::Timeout {
                detail: format!(
                    "连接 {}:{} 超时 (15s TCP/SSH Banner 握手未完成)",
                    cfg.hostname, cfg.port
                ),
            });
        }
    };
    let rtt_ms = t0.elapsed().as_millis().min(9999) as u32;

    let rsa_hash = session
        .best_supported_rsa_hash()
        .await
        .ok()
        .flatten()
        .flatten();

    let mut candidate_files = cfg.identity_files.clone();
    if candidate_files.is_empty() && !cfg.identities_only {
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
                .authenticate_publickey(&cfg.user, key_with_alg)
                .await
            {
                if res.success() {
                    return Ok((session, rtt_ms));
                }
            }
        }
    }

    // 2. OS SSH Agent (Unix `$SSH_AUTH_SOCK` or Windows OpenSSH Named Pipe `\\.\pipe\openssh-ssh-agent`)
    let allowed_pubkeys: Vec<_> = if cfg.identities_only && !candidate_files.is_empty() {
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

    if try_ssh_agent_auth(&mut session, &cfg.user, &allowed_pubkeys, rsa_hash).await {
        return Ok((session, rtt_ms));
    }

    Err(ConnectionState::AuthFailed {
        detail: format!("SSH 公钥认证未通过 ({}@{})", cfg.user, cfg.hostname),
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

    fn cleanup(self) {
        if let Some(ab) = self.abort_handle {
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
    event_tx: &mut futures_mpsc::Sender<BackendEvent>,
    docker_clients: &SharedDockerClients,
    tray_stats: &SharedTrayStats,
    wake_rx: &mut watch::Receiver<u64>,
) -> Result<(), String> {
    let host_channel = session
        .channel_open_session()
        .await
        .map_err(|e| format!("打开采集通道失败: {}", e))?;
    host_channel
        .exec(true, REMOTE_STREAM_SCRIPT)
        .await
        .map_err(|e| format!("启动远端只读采集流失败: {}", e))?;

    let mut host_reader = BufReader::new(host_channel.into_stream());
    let tunnel = LocalDockerTunnel::start(&cfg.alias, session.clone()).await;

    let shared_sockets = Arc::new(RwLock::new(Vec::new()));
    let alias_for_docker = cfg.alias.clone();
    let mut docker_event_tx = event_tx.clone();
    let dc_map_clone = docker_clients.clone();
    let sockets_for_docker = shared_sockets.clone();
    let endpoint_opt = tunnel.as_ref().map(|t| t.endpoint.clone());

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
        let mut docker_tick = tokio::time::interval(Duration::from_millis(2500));
        docker_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            docker_tick.tick().await;
            if let Some(ref docker) = docker_client {
                let (raw_snap, pids_map) = poll_docker_snapshot(docker, &mut docker_state).await;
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
        }
    });

    let mut host_parser = HostStreamStatefulParser::new();
    let mut frame_buf = String::with_capacity(16 * 1024);
    let mut line_buf = String::with_capacity(1024);

    let exit_res = loop {
        tokio::select! {
            read_res = tokio::time::timeout(Duration::from_secs(35), host_reader.read_line(&mut line_buf)) => {
                match read_res {
                    Ok(Ok(0)) => break Err("远端 SSH 采集流已关闭".to_string()),
                    Ok(Ok(_)) => {
                        if line_buf.trim() == FRAME_END_MARKER {
                            let (sys_info, metrics, raw_sockets) = host_parser.parse_frame(&frame_buf);
                            frame_buf.clear();
                            *shared_sockets.write().await = raw_sockets.clone();

                            {
                                let mut guard = tray_stats.write().await;
                                guard.insert(
                                    cfg.alias.clone(),
                                    TrayNodeSummary {
                                        alias: cfg.alias.clone(),
                                        online: true,
                                        summary: format!(
                                            "CPU {:.0}% · RAM {:.0}%",
                                            metrics.cpu_total_pct,
                                            metrics.mem_pct()
                                        ),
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
                    Ok(Err(e)) => break Err(format!("读取 SSH 流出错: {}", e)),
                    Err(_) => break Err("远端采集流心跳超时 (35s)".to_string()),
                }
            }
            _ = wake_rx.changed() => {
                break Err("手动触发重新连接".to_string());
            }
        }
    };

    docker_task_join.abort();
    if let Some(t) = tunnel {
        t.cleanup();
    }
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
    runtime_sock_dir().join(format!("docker-{}.sock", safe))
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
