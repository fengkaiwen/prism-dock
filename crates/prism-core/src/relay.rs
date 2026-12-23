//! Intranet reverse relay tunnel (Customer PC -> Relay Server <- Operator PC).
//!
//! Zero software is installed on the customer's server:
//! 1. While the customer's PrismDock client is open, it establishes an outbound SSH connection to
//!    the vendor's relay host (`prism-relay`) and requests a reverse Unix socket
//!    `/home/<relay_user>/c/<customer_id>.sock` via `streamlocal-forward@openssh.com`.
//! 2. Incoming `forwarded-streamlocal@openssh.com` channels on that socket are bridged directly to
//!    the customer's LAN server TCP port (`target_host:target_port`).
//! 3. On the operator's PC, PrismDock discovers online `.sock` files on the relay host and tunnels
//!    end-to-end SSH via `direct-streamlocal@openssh.com`, authenticating directly against the
//!    customer's server with the revocable vendor remote-assist key.

use crate::agent::exec::run_remote;
use crate::agent::runtime::SshHandle;
use crate::ssh_config::user_home_dir;
use crate::ssh_host_key::{
    format_known_hosts_entry, prefer_known_host_key_algorithms, verify_or_learn_host_key,
    HostKeyDecision, HostKeyMismatch,
};
use crate::vendor::{is_safe_customer_id, CustomerRegistry};
use russh::client::{ChannelOpenHandle, Msg, Session};
use russh::keys::{
    decode_secret_key,
    key::PrivateKeyWithHashAlg,
    ssh_key::{Algorithm, LineEnding, PrivateKey},
    PublicKeyOrCertificate,
};
use russh::{Channel, ChannelOpenFailure};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum RelayTunnelStatus {
    #[default]
    Inactive,
    Connecting {
        relay_host: String,
    },
    Online {
        relay_host: String,
        socket_path: String,
        target_addr: String,
    },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnlineRelayCustomer {
    pub customer_id: String,
    pub socket_path: String,
    pub customer_name: Option<String>,
    pub mapped_alias: Option<String>,
}

/// Validates `customer_id` and returns the canonical reverse Unix socket path on the relay host.
pub fn relay_socket_path(relay_user: &str, customer_id: &str) -> Result<String, String> {
    let user = relay_user.trim();
    if user.is_empty()
        || !user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("中转账号名含非法字符".into());
    }
    if !is_safe_customer_id(customer_id) {
        return Err("客户 ID 非法，无法构造中转套接字路径".into());
    }
    Ok(format!("/home/{}/c/{}.sock", user, customer_id.trim()))
}

/// Generates (or reuses) a dedicated Ed25519 keypair for the restricted `prism-relay` account.
/// Returns `(priv_path, priv_pem, pub_openssh)`.
pub fn generate_relay_keypair() -> Result<(PathBuf, String, String), String> {
    let ssh_dir = user_home_dir().join(".ssh");
    fs::create_dir_all(&ssh_dir).map_err(|e| format!("创建 ~/.ssh 失败: {}", e))?;
    set_unix_mode(&ssh_dir, 0o700);

    let priv_path = ssh_dir.join("id_ed25519_prismdock_relay");
    let pub_path = PathBuf::from(format!("{}.pub", priv_path.display()));

    if priv_path.exists() && pub_path.exists() {
        let pem = fs::read_to_string(&priv_path)
            .map_err(|e| format!("读取现有中转私钥失败: {}", e))?;
        let pub_line = fs::read_to_string(&pub_path)
            .map_err(|e| format!("读取现有中转公钥失败: {}", e))?;
        return Ok((priv_path, pem, pub_line.trim().to_string()));
    }

    let mut private_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
        .map_err(|e| format!("生成中转密钥失败: {}", e))?;
    private_key.set_comment("prismdock-relay");
    private_key
        .write_openssh_file(&priv_path, LineEnding::LF)
        .map_err(|e| format!("写入中转私钥失败: {}", e))?;
    set_unix_mode(&priv_path, 0o600);

    let pem = fs::read_to_string(&priv_path)
        .map_err(|e| format!("读取中转私钥失败: {}", e))?;
    let mut pub_key = private_key.public_key().clone();
    pub_key.set_comment("prismdock-relay");
    let pub_line = pub_key
        .to_openssh()
        .map_err(|e| format!("编码中转公钥失败: {}", e))?;
    fs::write(&pub_path, format!("{}\n", pub_line))
        .map_err(|e| format!("写入中转公钥失败: {}", e))?;
    set_unix_mode(&pub_path, 0o644);

    Ok((priv_path, pem, pub_line))
}

#[derive(Debug, Clone)]
pub struct CustomerRelayConfig {
    pub customer_id: String,
    pub relay_host: String,
    pub relay_port: u16,
    pub relay_user: String,
    pub relay_private_key_pem: String,
}

pub struct CustomerRelayHandler {
    relay_host: String,
    relay_port: u16,
    expected_socket: String,
    target_rx: watch::Receiver<Option<(String, u16)>>,
    mismatch: Arc<Mutex<Option<HostKeyMismatch>>>,
}

impl russh::client::Handler for CustomerRelayHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pubkey = server_public_key.public_key();
        match verify_or_learn_host_key(&self.relay_host, self.relay_port, &pubkey, true) {
            Ok(HostKeyDecision::Verified) => Ok(true),
            Ok(HostKeyDecision::LearnedNew { fingerprint }) => {
                tracing::info!(
                    "首次连接中转服务器 {}，已记录主机指纹 (TOFU): {}",
                    format_known_hosts_entry(&self.relay_host, self.relay_port),
                    fingerprint
                );
                Ok(true)
            }
            Err(m) => {
                tracing::warn!("中转服务器主机密钥校验失败: {}", m.detail_message());
                if let Ok(mut g) = self.mismatch.lock() {
                    *g = Some(m);
                }
                Ok(false)
            }
        }
    }

    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        channel: Channel<Msg>,
        socket_path: &str,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if socket_path != self.expected_socket {
            tracing::warn!(
                "中转通道拒绝未知套接字转发请求: {} (期望 {})",
                socket_path,
                self.expected_socket
            );
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }

        let target = self.target_rx.borrow().clone();
        let Some((target_host, target_port)) = target else {
            tracing::warn!("收到服务商中转连接，但当前未配置本地目标服务器");
            reply.reject(ChannelOpenFailure::ConnectFailed).await;
            return Ok(());
        };

        reply.accept().await;
        tokio::spawn(async move {
            match tokio::time::timeout(
                Duration::from_secs(8),
                TcpStream::connect((target_host.as_str(), target_port)),
            )
            .await
            {
                Ok(Ok(mut tcp)) => {
                    let _ = tcp.set_nodelay(true);
                    let mut ssh_stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut ssh_stream, &mut tcp).await;
                }
                Ok(Err(e)) => {
                    tracing::warn!(
                        "中转桥接本地目标 {}:{} 失败: {}",
                        target_host,
                        target_port,
                        e
                    );
                }
                Err(_) => {
                    tracing::warn!(
                        "中转桥接本地目标 {}:{} 超时",
                        target_host,
                        target_port
                    );
                }
            }
        });
        Ok(())
    }
}

/// Opens a single reverse Unix socket tunnel from the customer's PC to the relay host.
/// Returns the live SSH handle (which keeps the reverse socket alive while held) and socket path.
pub async fn connect_customer_relay_once(
    cfg: &CustomerRelayConfig,
    target_rx: watch::Receiver<Option<(String, u16)>>,
) -> Result<(russh::client::Handle<CustomerRelayHandler>, String), String> {
    let socket_path = relay_socket_path(&cfg.relay_user, &cfg.customer_id)?;
    let secret_key = decode_secret_key(&cfg.relay_private_key_pem, None)
        .map_err(|e| format!("解析中转私钥失败: {}", e))?;

    let mut ssh_cfg = russh::client::Config::default();
    ssh_cfg.nodelay = true;
    ssh_cfg.inactivity_timeout = Some(Duration::from_secs(60));
    ssh_cfg.keepalive_interval = Some(Duration::from_secs(12));
    ssh_cfg.keepalive_max = 4;
    prefer_known_host_key_algorithms(&mut ssh_cfg, &cfg.relay_host, cfg.relay_port);

    let mismatch = Arc::new(Mutex::new(None));
    let handler = CustomerRelayHandler {
        relay_host: cfg.relay_host.clone(),
        relay_port: cfg.relay_port,
        expected_socket: socket_path.clone(),
        target_rx,
        mismatch: mismatch.clone(),
    };

    let mut handle = tokio::time::timeout(
        Duration::from_secs(15),
        russh::client::connect(
            Arc::new(ssh_cfg),
            (cfg.relay_host.as_str(), cfg.relay_port),
            handler,
        ),
    )
    .await
    .map_err(|_| format!("连接中转服务器 {}:{} 超时", cfg.relay_host, cfg.relay_port))?
    .map_err(|e| {
        if let Some(m) = mismatch.lock().ok().and_then(|mut g| g.take()) {
            return m.detail_message();
        }
        format!("连接中转服务器失败: {}", e)
    })?;

    let rsa_hash = handle
        .best_supported_rsa_hash()
        .await
        .ok()
        .flatten()
        .flatten();
    let hash_for_key = if secret_key.algorithm().is_rsa() {
        rsa_hash
    } else {
        None
    };
    let auth = handle
        .authenticate_publickey(
            &cfg.relay_user,
            PrivateKeyWithHashAlg::new(Arc::new(secret_key), hash_for_key),
        )
        .await
        .map_err(|e| format!("中转服务器公钥认证出错: {}", e))?;
    if !auth.success() {
        return Err(format!(
            "中转服务器拒绝登录（{}@{}）",
            cfg.relay_user, cfg.relay_host
        ));
    }

    handle
        .streamlocal_forward(&socket_path)
        .await
        .map_err(|e| {
            format!(
                "中转服务器拒绝建立反向套接字 {}（请确认已执行 setup-relay-server.sh）: {}",
                socket_path, e
            )
        })?;

    Ok((handle, socket_path))
}

/// Long-running supervisor maintaining the customer's outbound reverse relay tunnel while
/// PrismDock is open, reconnecting with backoff if network drops.
pub async fn run_customer_relay_supervisor(
    cfg: CustomerRelayConfig,
    mut target_rx: watch::Receiver<Option<(String, u16)>>,
    mut on_status: impl FnMut(RelayTunnelStatus) + Send + 'static,
) {
    let mut backoff_secs = 2u64;
    loop {
        let target_opt = target_rx.borrow().clone();
        let target_str = match target_opt {
            Some((h, p)) => format!("{}:{}", h, p),
            None => {
                on_status(RelayTunnelStatus::Inactive);
                if target_rx.changed().await.is_err() {
                    return;
                }
                continue;
            }
        };

        on_status(RelayTunnelStatus::Connecting {
            relay_host: cfg.relay_host.clone(),
        });

        match connect_customer_relay_once(&cfg, target_rx.clone()).await {
            Ok((handle, socket_path)) => {
                backoff_secs = 2;
                tracing::info!(
                    "客户内网中转通道已建立: {}:{} -> {} (本地目标 {})",
                    cfg.relay_host,
                    cfg.relay_port,
                    socket_path,
                    target_str
                );
                on_status(RelayTunnelStatus::Online {
                    relay_host: cfg.relay_host.clone(),
                    socket_path: socket_path.clone(),
                    target_addr: target_str.clone(),
                });

                // Wait until the relay session closes or target disappears.
                let mut check = tokio::time::interval(Duration::from_secs(5));
                check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        _ = check.tick() => {
                            if handle.is_closed() {
                                break;
                            }
                        }
                        res = target_rx.changed() => {
                            if res.is_err() {
                                let _ = handle.cancel_streamlocal_forward(&socket_path).await;
                                return;
                            }
                            let next_target = target_rx.borrow().clone();
                            match next_target {
                                Some((h, p)) => {
                                    on_status(RelayTunnelStatus::Online {
                                        relay_host: cfg.relay_host.clone(),
                                        socket_path: socket_path.clone(),
                                        target_addr: format!("{}:{}", h, p),
                                    });
                                }
                                None => {
                                    let _ = handle.cancel_streamlocal_forward(&socket_path).await;
                                    break;
                                }
                            }
                        }
                    }
                }
                on_status(RelayTunnelStatus::Error("中转连接已断开，正在自动重连...".into()));
            }
            Err(err) => {
                tracing::warn!("建立客户内网中转通道失败: {}", err);
                on_status(RelayTunnelStatus::Error(err));
            }
        }

        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
        backoff_secs = (backoff_secs * 2).min(30);
    }
}

/// Lists active customer `.sock` sockets on the relay server using the operator's SSH session.
pub async fn list_online_relay_customers(
    relay_handle: &SshHandle,
    relay_user: &str,
    customers: &CustomerRegistry,
) -> Result<Vec<OnlineRelayCustomer>, String> {
    let user = relay_user.trim();
    if user.is_empty()
        || !user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("中转账号名含非法字符".into());
    }
    let dir = format!("/home/{}/c", user);
    // Use `ss -xln` / `find -type s` so only sockets that are actually listening (or active files)
    // are returned; fallback to listing `.sock` files if `ss` isn't available.
    let cmd = format!(
        "if command -v ss >/dev/null 2>&1; then \
           ss -xlnH 2>/dev/null | grep -oE '{dir}/[A-Za-z0-9_-]+\\.sock' | sort -u; \
         else \
           ls -1 '{dir}'/*.sock 2>/dev/null || true; \
         fi",
        dir = dir
    );
    let (_tx, rx) = watch::channel(false);
    let out = run_remote(relay_handle, &cmd, 15, rx).await?;
    Ok(parse_online_relay_sockets(&out.stdout, &dir, customers))
}

pub fn parse_online_relay_sockets(
    stdout: &str,
    sock_dir: &str,
    customers: &CustomerRegistry,
) -> Vec<OnlineRelayCustomer> {
    let prefix = format!("{}/", sock_dir.trim_end_matches('/'));
    let mut results = Vec::new();
    for raw in stdout.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Some(rest) = line.strip_prefix(&prefix) else {
            continue;
        };
        let Some(cid) = rest.strip_suffix(".sock") else {
            continue;
        };
        if !is_safe_customer_id(cid) {
            continue;
        }
        let cust = customers.customers.iter().find(|c| c.id == cid);
        results.push(OnlineRelayCustomer {
            customer_id: cid.to_string(),
            socket_path: line.to_string(),
            customer_name: cust.map(|c| c.name.clone()),
            mapped_alias: cust.and_then(|c| c.server_aliases.first().cloned()),
        });
    }
    results
}

/// Appends an OpenSSH-safe relay customer Host block into `~/.ssh/config` using
/// `# prism-relay-socket: <socket_path>` + `ProxyJump <relay_jump_alias>` + `HostKeyAlias <alias>`.
pub fn build_relay_host_block(
    alias: &str,
    customer_name: &str,
    remote_user: &str,
    identity_file: &str,
    relay_jump_alias: &str,
    socket_path: &str,
) -> String {
    let clean = |s: &str| -> String { s.chars().filter(|c| !c.is_control()).collect() };
    let (alias, customer_name, remote_user, identity_file, relay_jump_alias, socket_path) = (
        clean(alias),
        clean(customer_name),
        clean(remote_user),
        clean(identity_file),
        clean(relay_jump_alias),
        clean(socket_path),
    );
    format!(
        "# ── 客户：{} (内网中转) ──────────────────────\n\
         # prism-relay-socket: {}\n\
         Host {}\n\
             HostName 127.0.0.1\n\
             Port 22\n\
             User {}\n\
             IdentityFile {}\n\
             IdentitiesOnly yes\n\
             ProxyJump {}\n\
             HostKeyAlias {}\n\
             ServerAliveInterval 30\n\
             StrictHostKeyChecking accept-new\n",
        customer_name, socket_path, alias, remote_user, identity_file, relay_jump_alias, alias
    )
}

/// Writes a relay customer entry into `~/.ssh/config` (idempotent if alias already exists).
pub fn register_relay_customer_in_ssh_config(
    alias: &str,
    customer_name: &str,
    remote_user: &str,
    identity_file: &str,
    relay_jump_alias: &str,
    socket_path: &str,
) -> Result<(), String> {
    let ssh_dir = user_home_dir().join(".ssh");
    fs::create_dir_all(&ssh_dir).map_err(|e| format!("创建 ~/.ssh 失败: {}", e))?;
    set_unix_mode(&ssh_dir, 0o700);
    let config_path = ssh_dir.join("config");
    let existing = fs::read_to_string(&config_path).unwrap_or_default();

    if crate::ssh_manage::host_alias_exists_in_config(&existing, alias) {
        return Ok(());
    }

    let mut out = existing.trim_end().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&build_relay_host_block(
        alias,
        customer_name,
        remote_user,
        identity_file,
        relay_jump_alias,
        socket_path,
    ));

    let tmp = PathBuf::from(format!("{}.tmp.{}", config_path.display(), std::process::id()));
    fs::write(&tmp, &out).map_err(|e| format!("写入 ~/.ssh/config 失败: {}", e))?;
    set_unix_mode(&tmp, 0o600);
    if fs::rename(&tmp, &config_path).is_err() {
        fs::write(&config_path, &out).map_err(|e| format!("更新 ~/.ssh/config 失败: {}", e))?;
        let _ = fs::remove_file(&tmp);
        set_unix_mode(&config_path, 0o600);
    }
    Ok(())
}

fn set_unix_mode(_path: &Path, _mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(_path, fs::Permissions::from_mode(_mode));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vendor::CustomerRecord;

    #[test]
    fn socket_path_validates_inputs() {
        assert_eq!(
            relay_socket_path("prism-relay", "cust-star01").unwrap(),
            "/home/prism-relay/c/cust-star01.sock"
        );
        assert!(relay_socket_path("prism-relay", "../etc/passwd").is_err());
        assert!(relay_socket_path("bad user", "cust-1").is_err());
    }

    #[test]
    fn parse_online_relay_sockets_matches_customers() {
        let mut reg = CustomerRegistry::default();
        reg.upsert(CustomerRecord {
            id: "cust-star".into(),
            name: "星辰餐饮".into(),
            server_aliases: vec!["cust-star-srv".into()],
            ..Default::default()
        })
        .unwrap();

        let raw = "\
/home/prism-relay/c/cust-star.sock
/home/prism-relay/c/cust-new.sock
/home/prism-relay/c/bad..id.sock
/var/run/docker.sock
";
        let list = parse_online_relay_sockets(raw, "/home/prism-relay/c", &reg);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].customer_id, "cust-star");
        assert_eq!(list[0].customer_name.as_deref(), Some("星辰餐饮"));
        assert_eq!(list[0].mapped_alias.as_deref(), Some("cust-star-srv"));
        assert_eq!(list[1].customer_id, "cust-new");
        assert!(list[1].customer_name.is_none());
    }

    #[test]
    fn relay_host_block_parses_back_in_ssh_config() {
        let cfg = format!(
            "Host server-145\n    HostName 47.122.105.145\n    User root\n\n{}",
            build_relay_host_block(
                "cust-star",
                "星辰餐饮",
                "xiaofeng",
                "~/.ssh/id_vendor",
                "server-145",
                "/home/prism-relay/c/cust-star.sock"
            )
        );
        let servers = crate::ssh_config::discover_servers_from_str(&cfg, Path::new("/home/demo"));
        let node = servers.iter().find(|s| s.alias == "cust-star").unwrap();
        assert_eq!(
            node.routes[0].relay_socket.as_deref(),
            Some("/home/prism-relay/c/cust-star.sock")
        );
        assert_eq!(node.routes[0].jumps.len(), 1);
        assert_eq!(node.routes[0].jumps[0].alias, "server-145");
        assert_eq!(node.routes[0].label(), "经 server-145 中转隧道");
    }

    /// Live end-to-end verification against real relay host `server-145`.
    /// Requires `scripts/setup-relay-server.sh` to have been executed on `server-145`
    /// with `~/.ssh/id_ed25519_prismdock_relay.pub`.
    /// Run with: `cargo test --offline --release live_relay_tunnel_end_to_end -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_relay_tunnel_end_to_end() {
        use crate::ssh_config::discover_servers_from_default;
        use crate::ssh_worker::connect_and_authenticate;

        let servers = discover_servers_from_default();
        let relay_srv = servers
            .iter()
            .find(|s| s.alias == "server-145")
            .expect("server-145 not found in ~/.ssh/config")
            .clone();

        // Prefer LAN `xiaofensever` if directly reachable; otherwise fall back to `srv188`.
        let mut target_srv = None;
        for candidate in ["xiaofensever", "srv188"] {
            if let Some(s) = servers.iter().find(|x| x.alias == candidate) {
                if let Some(direct) = s.routes.iter().find(|r| r.is_direct()) {
                    if tokio::time::timeout(
                        Duration::from_secs(2),
                        TcpStream::connect((direct.target.hostname.as_str(), direct.target.port)),
                    )
                    .await
                    .is_ok_and(|r| r.is_ok())
                    {
                        target_srv = Some((s.clone(), direct.target.hostname.clone(), direct.target.port));
                        break;
                    }
                }
            }
        }
        let (target_cfg, target_ip, target_port) =
            target_srv.expect("no directly reachable test target (xiaofensever / srv188)");
        println!(
            "[P3 live] target={} ({}:{}), relay={} ({}:{})",
            target_cfg.alias, target_ip, target_port, relay_srv.alias, relay_srv.hostname, relay_srv.port
        );

        let relay_priv_path = user_home_dir()
            .join(".ssh")
            .join("id_ed25519_prismdock_relay");
        let relay_pem = fs::read_to_string(&relay_priv_path)
            .expect("~/.ssh/id_ed25519_prismdock_relay missing");

        let cid = "selftest-p3";
        let relay_cfg = CustomerRelayConfig {
            customer_id: cid.to_string(),
            relay_host: relay_srv.hostname.clone(),
            relay_port: relay_srv.port,
            relay_user: "prism-relay".to_string(),
            relay_private_key_pem: relay_pem,
        };
        let (_target_tx, target_rx) = watch::channel(Some((target_ip.clone(), target_port)));

        // 1. Customer opens outbound reverse Unix socket tunnel to server-145.
        let (customer_handle, sock_path) = connect_customer_relay_once(&relay_cfg, target_rx)
            .await
            .expect("customer relay connect failed");
        println!("[P3 live] customer reverse socket established: {}", sock_path);

        // 2. Operator connects to server-145 and discovers the online customer socket.
        let op_relay_link = connect_and_authenticate(&relay_srv)
            .await
            .expect("operator connect to server-145 failed");
        let reg = CustomerRegistry::default();
        let online = list_online_relay_customers(&op_relay_link.handle, "prism-relay", &reg)
            .await
            .expect("list_online_relay_customers failed");
        println!("[P3 live] discovered online relay customers: {:?}", online);
        assert!(
            online.iter().any(|c| c.customer_id == cid && c.socket_path == sock_path),
            "expected {} in online relay list",
            cid
        );

        // 3. Operator opens end-to-end SSH through ProxyJump=server-145 + relay_socket!
        let mut relayed_target = target_cfg.clone();
        let mut hop = target_cfg.routes[0].target.clone();
        hop.hostname = "127.0.0.1".to_string();
        hop.port = 22;
        if hop.host_key_alias.is_none() {
            hop.host_key_alias = Some(target_cfg.routes[0].target.hostname.clone());
        }
        relayed_target.routes = vec![crate::model::SshRoute {
            target: hop,
            jumps: vec![relay_srv.routes[0].target.clone()],
            relay_socket: Some(sock_path.clone()),
        }];

        let e2e_link = connect_and_authenticate(&relayed_target)
            .await
            .expect("operator e2e SSH over relay socket failed");
        let (_c_tx, c_rx) = watch::channel(false);
        let cmd_out = run_remote(&e2e_link.handle, "hostname && whoami", 10, c_rx)
            .await
            .expect("run_remote over relay tunnel failed");
        println!(
            "[P3 live] e2e command exit={:?} stdout={:?}",
            cmd_out.exit_code,
            cmd_out.stdout.trim()
        );
        assert_eq!(cmd_out.exit_code, Some(0));
        assert!(!cmd_out.stdout.trim().is_empty());

        // 4. Close customer tunnel and verify socket is cleaned up on server-145.
        drop(e2e_link);
        let _ = customer_handle.cancel_streamlocal_forward(&sock_path).await;
        drop(customer_handle);
        tokio::time::sleep(Duration::from_millis(800)).await;

        let online_after = list_online_relay_customers(&op_relay_link.handle, "prism-relay", &reg)
            .await
            .expect("post-cleanup list_online_relay_customers failed");
        println!("[P3 live] online after disconnect: {:?}", online_after);
        assert!(
            !online_after.iter().any(|c| c.customer_id == cid),
            "socket {} should have been unlinked after customer disconnect",
            sock_path
        );
    }
}
