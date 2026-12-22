use crate::ssh_config::user_home_dir;
use crate::ssh_host_key::{
    prefer_known_host_key_algorithms, remove_known_hosts_entries, SshClientHandler,
};
use chrono::Local;
use russh::keys::{
    key::PrivateKeyWithHashAlg,
    load_secret_key,
    ssh_key::{Algorithm, LineEnding, PrivateKey},
};
use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;

/// Overwrite sensitive UTF-8 string bytes with zeroes before freeing.
fn scrub_string(s: &mut String) {
    // SAFETY: writing zeroes to owned byte buffer does not violate alignment or bounds, and the
    // string is immediately cleared so no invalid UTF-8 is ever observed.
    unsafe {
        for b in s.as_bytes_mut() {
            std::ptr::write_volatile(b, 0);
        }
    }
    s.clear();
    s.shrink_to_fit();
}

#[derive(Clone)]
pub struct ProvisionRequest {
    pub alias: String,
    pub hostname: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub comment_note: String,
    /// Optional `(normalized_openssh_key_line, marker)` for vendor remote assistance installed
    /// alongside the customer's own key during pairing.
    pub install_vendor_key: Option<(String, String)>,
}

impl fmt::Debug for ProvisionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProvisionRequest")
            .field("alias", &self.alias)
            .field("hostname", &self.hostname)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &"[REDACTED]")
            .field("comment_note", &self.comment_note)
            .finish()
    }
}

impl Drop for ProvisionRequest {
    fn drop(&mut self) {
        scrub_string(&mut self.password);
    }
}

#[derive(Debug, Clone)]
pub struct DeletionPlan {
    pub alias: String,
    pub hostname: String,
    pub port: u16,
    pub host_key_alias: Option<String>,
    pub known_hosts_shared: bool,
    pub exclusive_keys_to_remove: Vec<PathBuf>,
    pub protected_shared_keys: Vec<(PathBuf, String)>,
    pub missing_keys: Vec<PathBuf>,
}

const PROTECTED_DEFAULT_KEY_NAMES: &[&str] = &[
    "id_ed25519",
    "id_rsa",
    "id_ecdsa",
    "id_dsa",
    "id_ed25519_sk",
    "id_ecdsa_sk",
];

pub fn preview_generated_key_path(alias: &str) -> String {
    let sanitized = sanitize_alias_for_filename(alias);
    if sanitized.is_empty() {
        "~/.ssh/id_ed25519_<alias>".to_string()
    } else {
        format!("~/.ssh/id_ed25519_{}", sanitized)
    }
}

pub fn sanitize_alias_for_filename(alias: &str) -> String {
    alias
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

/// Analyze `~/.ssh/config` before deleting a server to protect shared/default SSH keys.
pub fn analyze_server_deletion(alias: &str) -> Result<DeletionPlan, String> {
    let home_path = user_home_dir();
    let config_path = home_path.join(".ssh").join("config");
    let content = fs::read_to_string(&config_path)
        .map_err(|e| format!("无法读取 {:?}: {}", config_path, e))?;

    analyze_server_deletion_in_str(&content, alias, &home_path)
}

pub fn analyze_server_deletion_in_str(
    config_content: &str,
    target_alias: &str,
    home_dir: &Path,
) -> Result<DeletionPlan, String> {
    let blocks = parse_all_raw_blocks(config_content, home_dir);

    let mut target_hostname = target_alias.to_string();
    let mut target_port: u16 = 22;
    let mut target_host_key_alias: Option<String> = None;
    let mut target_keys: Vec<PathBuf> = Vec::new();
    let mut other_referenced_keys: HashSet<PathBuf> = HashSet::new();
    let mut other_known_hosts_targets: HashSet<(String, u16)> = HashSet::new();
    let mut found = false;

    for b in &blocks {
        let matches_target = b.aliases.iter().any(|a| a == target_alias);
        let other_aliases: Vec<&String> = b
            .aliases
            .iter()
            .filter(|a| a.as_str() != target_alias)
            .collect();
        let b_kh_target = match b.host_key_alias.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(hka) => (hka.to_string(), 22u16),
            None => (
                b.hostname
                    .clone()
                    .or_else(|| b.aliases.first().cloned())
                    .unwrap_or_default(),
                b.port.unwrap_or(22),
            ),
        };

        if matches_target {
            found = true;
            if let Some(ref h) = b.hostname {
                target_hostname = h.clone();
            }
            if let Some(p) = b.port {
                target_port = p;
            }
            if b.host_key_alias.is_some() {
                target_host_key_alias = b.host_key_alias.clone();
            }
            for k in &b.identity_files {
                if !target_keys.contains(k) {
                    target_keys.push(k.clone());
                }
            }
            // If this Host line has sibling aliases (e.g. `Host srv1 srv2`), keys and known_hosts are still shared with siblings
            if !other_aliases.is_empty() {
                for k in &b.identity_files {
                    other_referenced_keys.insert(k.clone());
                }
                other_known_hosts_targets.insert(b_kh_target);
            }
        } else {
            for k in &b.identity_files {
                other_referenced_keys.insert(k.clone());
            }
            if !b_kh_target.0.is_empty() {
                other_known_hosts_targets.insert(b_kh_target);
            }
        }
    }

    if !found {
        return Err(format!(
            "在 ~/.ssh/config 中未找到主机别名 `{}`",
            target_alias
        ));
    }

    let mut exclusive_keys_to_remove = Vec::new();
    let mut protected_shared_keys = Vec::new();
    let mut missing_keys = Vec::new();

    for key_path in target_keys {
        let fname = key_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");

        if PROTECTED_DEFAULT_KEY_NAMES.contains(&fname) {
            protected_shared_keys.push((
                key_path,
                "全局默认主密钥 (防止影响 GitHub 或默认 SSH 登录，自动保留)".to_string(),
            ));
            continue;
        }

        if other_referenced_keys.contains(&key_path) {
            protected_shared_keys.push((
                key_path,
                "被 ~/.ssh/config 中其他 Host 共用，自动保护保留".to_string(),
            ));
            continue;
        }

        let pub_path = PathBuf::from(format!("{}.pub", key_path.display()));
        if !key_path.exists() && !pub_path.exists() {
            missing_keys.push(key_path);
        } else {
            if key_path.exists() {
                exclusive_keys_to_remove.push(key_path);
            }
            if pub_path.exists() {
                exclusive_keys_to_remove.push(pub_path);
            }
        }
    }

    let target_kh = match target_host_key_alias
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(hka) => (hka.to_string(), 22u16),
        None => (target_hostname.clone(), target_port),
    };
    let known_hosts_shared = other_known_hosts_targets.contains(&target_kh);

    Ok(DeletionPlan {
        alias: target_alias.to_string(),
        hostname: target_hostname,
        port: target_port,
        host_key_alias: target_host_key_alias,
        known_hosts_shared,
        exclusive_keys_to_remove,
        protected_shared_keys,
        missing_keys,
    })
}

/// Safely delete a server from `~/.ssh/config`, clean `known_hosts`, and move exclusive keys into `~/.ssh/.rs-monitor-trash/`.
pub async fn execute_server_deletion(alias: &str) -> Result<String, String> {
    let home = user_home_dir();
    let ssh_dir = home.join(".ssh");
    let config_path = ssh_dir.join("config");

    let content = fs::read_to_string(&config_path)
        .map_err(|e| format!("读取 ~/.ssh/config 失败: {}", e))?;
    let plan = analyze_server_deletion_in_str(&content, alias, &home)?;

    // 1. Create timestamped trash backup folder (`0700`)
    let ts = Local::now().format("%Y%m%d_%H%M%S").to_string();
    let safe_alias = sanitize_alias_for_filename(alias);
    let trash_dir = ssh_dir
        .join(".rs-monitor-trash")
        .join(format!("{}_{}", ts, safe_alias));
    fs::create_dir_all(&trash_dir)
        .map_err(|e| format!("创建回收站备份目录失败: {}", e))?;
    set_unix_mode(&trash_dir, 0o700);

    // Backup original config and known_hosts
    let _ = fs::copy(&config_path, trash_dir.join("config.bak"));
    let known_hosts_path = ssh_dir.join("known_hosts");
    if known_hosts_path.exists() {
        let _ = fs::copy(&known_hosts_path, trash_dir.join("known_hosts.bak"));
    }

    // 2. Remove Host block from ~/.ssh/config and write atomically with `0600`
    let updated_config = remove_host_block_from_config(&content, alias);
    write_file_mode_600(&config_path, &updated_config)
        .map_err(|e| format!("更新 ~/.ssh/config 失败: {}", e))?;

    // 3. Unload from ssh-agent and move exclusive private/public keys into trash_dir
    let mut moved_count = 0usize;
    for key_file in &plan.exclusive_keys_to_remove {
        if !key_file.to_string_lossy().ends_with(".pub") {
            let _ = silent_cmd("ssh-add")
                .arg("-d")
                .arg(key_file)
                .output()
                .await;
        }
        if key_file.exists() {
            if let Some(fname) = key_file.file_name() {
                let dst = trash_dir.join(fname);
                if fs::rename(key_file, &dst).is_err() {
                    if fs::copy(key_file, &dst).is_ok() {
                        let _ = fs::remove_file(key_file);
                    }
                }
                moved_count += 1;
            }
        }
    }

    // 4. Clean known_hosts entry for the exact `(host, port)` / `HostKeyAlias` only if no other Host shares it
    if known_hosts_path.exists() && !plan.hostname.is_empty() && !plan.known_hosts_shared {
        let (kh_host, kh_port) = match plan
            .host_key_alias
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(hka) => (hka, 22u16),
            None => (plan.hostname.as_str(), plan.port),
        };
        let _ = remove_known_hosts_entries(kh_host, kh_port, &known_hosts_path).await;
    }

    Ok(format!(
        "已移除节点 `{}`（清理密钥文件 {} 个，备份位于 ~/.ssh/.rs-monitor-trash/{}_{}）",
        alias, moved_count, ts, safe_alias
    ))
}

/// Full 4-step automated Ed25519 key generation + password bootstrap + `~/.ssh/config` registration + passwordless verification.
pub async fn provision_new_server_pipeline<F>(
    mut req: ProvisionRequest,
    mut on_step: F,
) -> Result<(String, PathBuf), String>
where
    F: FnMut(u8, String),
{
    req.alias = req.alias.trim().to_string();
    req.hostname = req.hostname.trim().to_string();
    req.user = req.user.trim().to_string();
    req.comment_note = req.comment_note.trim().to_string();

    if req.hostname.is_empty() {
        return Err("请填写服务器 IP 或域名".to_string());
    }
    if req.alias.is_empty() {
        return Err("请填写服务器连接别名".to_string());
    }
    if req.alias.chars().any(|c| c.is_whitespace() || c == '*' || c == '?') {
        return Err("连接别名不能包含空格或通配符".to_string());
    }
    if req.user.is_empty() {
        req.user = "root".to_string();
    }
    if req.password.is_empty() {
        return Err("请填写服务器一次性登录密码以自动部署公钥".to_string());
    }

    let home = user_home_dir();
    let ssh_dir = home.join(".ssh");
    fs::create_dir_all(&ssh_dir).map_err(|e| format!("创建 ~/.ssh 目录失败: {}", e))?;
    set_unix_mode(&ssh_dir, 0o700);

    let config_path = ssh_dir.join("config");
    let existing_cfg = fs::read_to_string(&config_path).unwrap_or_default();
    if host_alias_exists_in_config(&existing_cfg, &req.alias) {
        return Err(format!(
            "~/.ssh/config 中已存在同名别名 `{}`，请换一个别名或先删除旧节点",
            req.alias
        ));
    }

    // ── Step 1/4: Generate dedicated Ed25519 keypair ──
    on_step(1, "第 1/4 步：正在本机生成专属 Ed25519 公私钥对...".to_string());
    let base_key_name = format!(
        "id_ed25519_{}",
        sanitize_alias_for_filename(&req.alias)
    );
    let mut priv_path = ssh_dir.join(&base_key_name);
    if priv_path.exists() || PathBuf::from(format!("{}.pub", priv_path.display())).exists() {
        let suffix = Local::now().format("%Y%m%d_%H%M%S");
        priv_path = ssh_dir.join(format!("{}_{}", base_key_name, suffix));
    }
    let pub_path = PathBuf::from(format!("{}.pub", priv_path.display()));

    let mut private_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
        .map_err(|e| format!("生成 Ed25519 密钥失败: {}", e))?;
    let comment = format!(
        "rs-monitor-to-{}-{}",
        req.alias,
        Local::now().format("%Y%m%d")
    );
    private_key.set_comment(comment.as_str());

    private_key
        .write_openssh_file(&priv_path, LineEnding::LF)
        .map_err(|e| format!("写入私钥文件 {:?} 失败: {}", priv_path, e))?;
    set_unix_mode(&priv_path, 0o600);

    let mut pub_key = private_key.public_key().clone();
    pub_key.set_comment(comment.as_str());
    let pub_openssh_line = pub_key
        .to_openssh()
        .map_err(|e| format!("编码公钥失败: {}", e))?;
    fs::write(&pub_path, format!("{}\n", pub_openssh_line))
        .map_err(|e| format!("写入公钥文件 {:?} 失败: {}", pub_path, e))?;
    set_unix_mode(&pub_path, 0o644);

    // ── Step 2/4: Connect with password & deploy public key to `~/.ssh/authorized_keys` ──
    on_step(
        2,
        format!(
            "第 2/4 步：正在通过密码登录 {}:{} 并部署免密公钥...",
            req.hostname, req.port
        ),
    );

    let deploy_res = deploy_pubkey_with_password(
        &req.hostname,
        req.port,
        &req.user,
        &req.password,
        &pub_openssh_line,
        req.install_vendor_key.as_ref(),
    )
    .await;

    // Immediately scrub password from memory regardless of outcome
    scrub_string(&mut req.password);

    if let Err(err) = deploy_res {
        // Rollback newly created orphan key files on failure
        let _ = fs::remove_file(&priv_path);
        let _ = fs::remove_file(&pub_path);
        return Err(err);
    }

    // ── Step 3/4: Verify passwordless public-key login BEFORE writing `~/.ssh/config` ──
    // Verifying first ensures the 2s config watcher never picks up a half-provisioned node,
    // and failures roll back cleanly without leaving stale config entries.
    on_step(
        3,
        "第 3/4 步：正在校验新私钥免密直连（验证通过后才会写入本机配置）...".to_string(),
    );

    if let Err(err) = verify_passwordless_login(&req.hostname, req.port, &req.user, &priv_path).await
    {
        let _ = fs::remove_file(&priv_path);
        let _ = fs::remove_file(&pub_path);
        return Err(format!("{}（已自动清理本机临时密钥，可直接重试）", err));
    }

    // ── Step 4/4: Append Host block to `~/.ssh/config` & register with ssh-agent ──
    on_step(
        4,
        "第 4/4 步：正在写入本机 ~/.ssh/config 并接入实时监控面板...".to_string(),
    );

    let key_tilde_path = match priv_path.file_name().and_then(|n| n.to_str()) {
        Some(fname) => format!("~/.ssh/{}", fname),
        None => priv_path.display().to_string(),
    };
    let header_note = if req.comment_note.is_empty() {
        format!("{} ({}@{})", req.alias, req.user, req.hostname)
    } else {
        format!("{} ({}@{})", req.comment_note, req.user, req.hostname)
    };

    // Re-read config right before writing so concurrent edits are preserved.
    let latest_cfg = fs::read_to_string(&config_path).unwrap_or_else(|_| existing_cfg.clone());
    if host_alias_exists_in_config(&latest_cfg, &req.alias) {
        let _ = fs::remove_file(&priv_path);
        let _ = fs::remove_file(&pub_path);
        return Err(format!(
            "~/.ssh/config 中已存在同名别名 `{}`，已回滚临时密钥",
            req.alias
        ));
    }

    let new_cfg = append_host_block_to_config(
        &latest_cfg,
        &req.alias,
        &req.hostname,
        req.port,
        &req.user,
        &key_tilde_path,
        &header_note,
    );
    if let Err(e) = write_file_mode_600(&config_path, &new_cfg) {
        let _ = fs::remove_file(&priv_path);
        let _ = fs::remove_file(&pub_path);
        return Err(format!("写入 ~/.ssh/config 失败（已回滚临时密钥）: {}", e));
    }

    // Best-effort load into local ssh-agent so terminal `ssh <alias>` works right away too
    let _ = silent_cmd("ssh-add").arg(&priv_path).output().await;

    Ok((req.alias.clone(), priv_path))
}

async fn deploy_pubkey_with_password(
    hostname: &str,
    port: u16,
    user: &str,
    password: &str,
    pub_openssh_line: &str,
    vendor_key: Option<&(String, String)>,
) -> Result<(), String> {
    let mut ssh_cfg = russh::client::Config::default();
    ssh_cfg.inactivity_timeout = Some(Duration::from_secs(15));
    prefer_known_host_key_algorithms(&mut ssh_cfg, hostname, port);
    let ssh_cfg = Arc::new(ssh_cfg);

    let (handler, mismatch_slot) = SshClientHandler::new(hostname, port, true);
    let connect_fut = russh::client::connect(ssh_cfg, (hostname, port), handler);
    let mut session = tokio::time::timeout(Duration::from_secs(10), connect_fut)
        .await
        .map_err(|_| format!("连接 {}:{} 超时 (10s)，请检查 IP、端口及防火墙", hostname, port))?
        .map_err(|e| {
            if let Some(m) = mismatch_slot.lock().ok().and_then(|mut g| g.take()) {
                return m.detail_message();
            }
            format!("无法连接到 {}:{}: {}", hostname, port, e)
        })?;

    let auth_res = tokio::time::timeout(
        Duration::from_secs(10),
        session.authenticate_password(user, password),
    )
    .await
    .map_err(|_| "SSH 密码认证响应超时".to_string())?
    .map_err(|e| format!("SSH 密码认证出错: {}", e))?;

    if !auth_res.success() {
        return Err(format!(
            "密码认证被拒绝 ({}@{})，请核对用户名/密码，或确认远端 sshd 允许密码登录",
            user, hostname
        ));
    }

    // Safe single-quote escaping for POSIX sh
    let escaped_pub = pub_openssh_line.replace('\'', "'\"'\"'");
    let vendor_step = match vendor_key {
        Some((vk_line, marker)) => format!(
            " && ({})",
            crate::remote_assist::build_enable_assist_cmd(vk_line, marker)
        ),
        None => String::new(),
    };
    let install_cmd = format!(
        "umask 077 && mkdir -p ~/.ssh && chmod 700 ~/.ssh && touch ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys && (grep -qxF '{pub}' ~/.ssh/authorized_keys 2>/dev/null || printf '%s\\n' '{pub}' >> ~/.ssh/authorized_keys){vendor_step} && echo RSMON_PUBKEY_OK",
        pub = escaped_pub,
        vendor_step = vendor_step
    );

    let channel = session
        .channel_open_session()
        .await
        .map_err(|e| format!("打开远端配置通道失败: {}", e))?;
    channel
        .exec(true, install_cmd)
        .await
        .map_err(|e| format!("执行公钥写入命令失败: {}", e))?;

    let mut stream = channel.into_stream();
    let mut output = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(8), stream.read_to_string(&mut output)).await;

    let _ = session
        .disconnect(russh::Disconnect::ByApplication, "paired", "en")
        .await;

    if output.contains("RSMON_PUBKEY_OK") {
        Ok(())
    } else {
        Err(format!(
            "远端写入 ~/.ssh/authorized_keys 未返回成功确认: {}",
            output.trim()
        ))
    }
}

async fn verify_passwordless_login(
    hostname: &str,
    port: u16,
    user: &str,
    priv_path: &Path,
) -> Result<(), String> {
    let secret_key = load_secret_key(priv_path, None)
        .map_err(|e| format!("加载新生成私钥失败: {}", e))?;
    let mut ssh_cfg = russh::client::Config::default();
    ssh_cfg.inactivity_timeout = Some(Duration::from_secs(10));
    prefer_known_host_key_algorithms(&mut ssh_cfg, hostname, port);
    // Strict check (allow_tofu=false): host key must match what was verified/learned in step 2.
    let (handler, mismatch_slot) = SshClientHandler::new(hostname, port, false);
    let mut session = tokio::time::timeout(
        Duration::from_secs(8),
        russh::client::connect(Arc::new(ssh_cfg), (hostname, port), handler),
    )
    .await
    .map_err(|_| "免密回连验证超时".to_string())?
    .map_err(|e| {
        if let Some(m) = mismatch_slot.lock().ok().and_then(|mut g| g.take()) {
            return m.detail_message();
        }
        format!("免密回连失败: {}", e)
    })?;

    let key_with_alg = PrivateKeyWithHashAlg::new(Arc::new(secret_key), None);
    let auth = session
        .authenticate_publickey(user, key_with_alg)
        .await
        .map_err(|e| format!("免密认证校验异常: {}", e))?;

    let _ = session
        .disconnect(russh::Disconnect::ByApplication, "verified", "en")
        .await;

    if auth.success() {
        Ok(())
    } else {
        Err("公钥已写入远端，但免密登录校验被拒绝（请检查远端用户家目录权限或 PubkeyAuthentication 配置）".to_string())
    }
}

#[derive(Debug, Default)]
struct ScannedBlock {
    aliases: Vec<String>,
    hostname: Option<String>,
    port: Option<u16>,
    host_key_alias: Option<String>,
    identity_files: Vec<PathBuf>,
}

fn parse_all_raw_blocks(content: &str, home_dir: &Path) -> Vec<ScannedBlock> {
    let mut blocks: Vec<ScannedBlock> = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = split_kv(line) else {
            continue;
        };
        if key.eq_ignore_ascii_case("Host") {
            let aliases = val
                .split_whitespace()
                .map(|s| s.trim_matches('"').to_string())
                .filter(|s| !s.is_empty())
                .collect();
            blocks.push(ScannedBlock {
                aliases,
                ..Default::default()
            });
        } else if key.eq_ignore_ascii_case("Match") {
            blocks.push(ScannedBlock::default());
        } else if let Some(curr) = blocks.last_mut() {
            if key.eq_ignore_ascii_case("HostName") {
                curr.hostname = Some(val.trim_matches('"').to_string());
            } else if key.eq_ignore_ascii_case("Port") {
                curr.port = val.trim_matches('"').parse::<u16>().ok();
            } else if key.eq_ignore_ascii_case("HostKeyAlias") {
                curr.host_key_alias = Some(val.trim_matches('"').to_string());
            } else if key.eq_ignore_ascii_case("IdentityFile") {
                curr.identity_files.push(expand_tilde_path(val, home_dir));
            }
        }
    }
    blocks
}

pub fn host_alias_exists_in_config(content: &str, alias: &str) -> bool {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = split_kv(line) {
            if k.eq_ignore_ascii_case("Host")
                && v.split_whitespace()
                    .any(|a| a.trim_matches('"') == alias)
            {
                return true;
            }
        }
    }
    false
}

/// Surgically remove a `Host <alias>` block (and its attached leading comment lines) from `~/.ssh/config`.
pub fn remove_host_block_from_config(content: &str, target_alias: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let mut keep = vec![true; lines.len()];

    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            if let Some((k, v)) = split_kv(trimmed) {
                if k.eq_ignore_ascii_case("Host") {
                    let aliases: Vec<&str> = v
                        .split_whitespace()
                        .map(|s| s.trim_matches('"'))
                        .collect();

                    if aliases.contains(&target_alias) {
                        if aliases.len() > 1 {
                            // Multi-alias line `Host foo bar`: rewrite header keeping remaining aliases
                            let remaining: Vec<&str> = aliases
                                .into_iter()
                                .filter(|a| *a != target_alias)
                                .collect();
                            let mut out = String::with_capacity(content.len());
                            for (idx, &orig) in lines.iter().enumerate() {
                                if idx == i {
                                    out.push_str(&format!("Host {}\n", remaining.join(" ")));
                                } else {
                                    out.push_str(orig);
                                    out.push('\n');
                                }
                            }
                            return out;
                        }

                        // Find end of this Host block (up to next `Host ` / `Match ` or EOF)
                        let mut end = i + 1;
                        while end < lines.len() {
                            let t = lines[end].trim();
                            if !t.is_empty() && !t.starts_with('#') {
                                if let Some((nk, _)) = split_kv(t) {
                                    if nk.eq_ignore_ascii_case("Host")
                                        || nk.eq_ignore_ascii_case("Match")
                                    {
                                        break;
                                    }
                                }
                            }
                            end += 1;
                        }

                        // Do not eat trailing comments that belong to the NEXT Host block!
                        let mut block_end = end;
                        while block_end > i + 1 {
                            let prev_line = lines[block_end - 1].trim();
                            if prev_line.starts_with('#') || prev_line.is_empty() {
                                block_end -= 1;
                            } else {
                                break;
                            }
                        }

                        // Include immediately preceding comment lines attached to this Host block
                        let mut block_start = i;
                        while block_start > 0 {
                            let prev = lines[block_start - 1].trim();
                            if prev.starts_with('#') && i > 0 {
                                // Stop if we hit file-top header comments separated before first Host
                                block_start -= 1;
                            } else {
                                break;
                            }
                        }
                        // Also drop one preceding blank separator line if present
                        if block_start > 0 && lines[block_start - 1].trim().is_empty() {
                            block_start -= 1;
                        }

                        for slot in &mut keep[block_start..block_end] {
                            *slot = false;
                        }
                        i = block_end;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }

    let mut out = String::with_capacity(content.len());
    let mut prev_blank = false;
    for (idx, &line) in lines.iter().enumerate() {
        if !keep[idx] {
            continue;
        }
        let is_blank = line.trim().is_empty();
        if is_blank && prev_blank {
            continue;
        }
        prev_blank = is_blank;
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub fn append_host_block_to_config(
    existing: &str,
    alias: &str,
    hostname: &str,
    port: u16,
    user: &str,
    identity_tilde_path: &str,
    comment_note: &str,
) -> String {
    let mut out = existing.trim_end().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    // Defense in depth: a field containing a line break could inject extra config directives.
    let one_line = |s: &str| -> String { s.chars().filter(|c| !c.is_control()).collect() };
    let (comment_note, alias, hostname, user) = (
        one_line(comment_note),
        one_line(alias),
        one_line(hostname),
        one_line(user),
    );
    out.push_str(&format!(
        "# ── {} ──────────────────────\nHost {}\n    HostName {}\n    Port {}\n    User {}\n    IdentityFile {}\n    IdentitiesOnly yes\n    ServerAliveInterval 30\n    StrictHostKeyChecking accept-new\n",
        comment_note, alias, hostname, port, user, identity_tilde_path
    ));
    out
}

fn expand_tilde_path(raw: &str, home_dir: &Path) -> PathBuf {
    let t = raw.trim().trim_matches('"');
    if let Some(rest) = t.strip_prefix("~/") {
        home_dir.join(rest)
    } else if t == "~" {
        home_dir.to_path_buf()
    } else {
        PathBuf::from(t)
    }
}

fn split_kv(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let idx = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let k = line[..idx].trim();
    let v = line[idx..]
        .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
        .trim();
    if k.is_empty() || v.is_empty() {
        None
    } else {
        Some((k, v))
    }
}

fn silent_cmd(program: &str) -> tokio::process::Command {
    #[allow(unused_mut)]
    let mut cmd = tokio::process::Command::new(program);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

fn write_file_mode_600(path: &Path, content: &str) -> std::io::Result<()> {
    let tmp = PathBuf::from(format!("{}.tmp.{}", path.display(), std::process::id()));
    fs::write(&tmp, content)?;
    set_unix_mode(&tmp, 0o600);
    if fs::rename(&tmp, path).is_err() {
        let res = fs::write(path, content);
        let _ = fs::remove_file(&tmp);
        set_unix_mode(path, 0o600);
        res
    } else {
        Ok(())
    }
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

    #[test]
    fn test_remove_host_block_preserves_neighbors_and_comments() {
        let cfg = r#"# Global header

# ── GitHub ──
Host github.com
    HostName github.com
    User git
    IdentityFile ~/.ssh/id_ed25519

# ── 测试服务器 root@203.0.113.30 ───────────────────────
Host staging-30
    HostName 203.0.113.30
    Port 22
    User root
    IdentityFile ~/.ssh/id_ed25519_staging_30
    IdentitiesOnly yes

# ── 新服务器 203.0.113.40 ──────────
Host app-40
    HostName 203.0.113.40
    User root
    IdentityFile ~/.ssh/id_ed25519_app_40
"#;

        let after = remove_host_block_from_config(cfg, "staging-30");
        assert!(!after.contains("staging-30"));
        assert!(!after.contains("203.0.113.30"));
        assert!(after.contains("Host github.com"));
        assert!(after.contains("# ── 新服务器 203.0.113.40 ──────────"));
        assert!(after.contains("Host app-40"));
    }

    #[test]
    fn test_shared_and_default_key_protection() {
        let cfg = r#"
Host github.com
    HostName github.com
    User git
    IdentityFile ~/.ssh/id_ed25519

Host shared-a
    HostName 10.0.0.1
    IdentityFile ~/.ssh/team_shared_key

Host shared-b
    HostName 10.0.0.2
    IdentityFile ~/.ssh/team_shared_key

Host default-key-srv
    HostName 10.0.0.3
    IdentityFile ~/.ssh/id_ed25519
"#;
        let home = Path::new("/home/demo");
        let plan_shared = analyze_server_deletion_in_str(cfg, "shared-a", home).unwrap();
        assert!(plan_shared.exclusive_keys_to_remove.is_empty());
        assert_eq!(plan_shared.protected_shared_keys.len(), 1);

        let plan_def = analyze_server_deletion_in_str(cfg, "default-key-srv", home).unwrap();
        assert!(plan_def.exclusive_keys_to_remove.is_empty());
        assert_eq!(plan_def.protected_shared_keys.len(), 1);
    }

    #[test]
    fn test_append_host_block_format() {
        let base = "Host srv1\n    HostName 1.2.3.4\n";
        let out = append_host_block_to_config(
            base,
            "prod-2",
            "8.8.8.8",
            2222,
            "ubuntu",
            "~/.ssh/id_ed25519_prod_2",
            "香港节点 (ubuntu@8.8.8.8)",
        );
        assert!(host_alias_exists_in_config(&out, "prod-2"));
        assert!(out.contains("Port 2222"));
        assert!(out.contains("IdentityFile ~/.ssh/id_ed25519_prod_2"));
    }

    #[test]
    fn test_provision_request_debug_redacts_password() {
        let req = ProvisionRequest {
            alias: "demo".into(),
            hostname: "1.2.3.4".into(),
            port: 22,
            user: "root".into(),
            password: "SuperSecretPassword!".into(),
            comment_note: String::new(),
            install_vendor_key: None,
        };
        let dbg = format!("{:?}", req);
        assert!(!dbg.contains("SuperSecretPassword!"));
        assert!(dbg.contains("[REDACTED]"));
    }

    #[test]
    fn test_deletion_plan_tracks_port_and_shared_known_hosts() {
        let cfg = r#"
Host node-a
    HostName 10.0.0.5
    Port 2222
    IdentityFile ~/.ssh/id_a

Host node-b
    HostName 10.0.0.5
    Port 2222
    IdentityFile ~/.ssh/id_b

Host node-c
    HostName 10.0.0.5
    Port 22
    IdentityFile ~/.ssh/id_c
"#;
        let home = Path::new("/home/demo");
        let plan_a = analyze_server_deletion_in_str(cfg, "node-a", home).unwrap();
        assert_eq!(plan_a.port, 2222);
        assert!(plan_a.known_hosts_shared);

        let plan_c = analyze_server_deletion_in_str(cfg, "node-c", home).unwrap();
        assert_eq!(plan_c.port, 22);
        assert!(!plan_c.known_hosts_shared);
    }
}
