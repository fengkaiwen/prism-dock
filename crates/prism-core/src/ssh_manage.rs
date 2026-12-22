use crate::agent::exec::run_remote;
use crate::agent::runtime::SshHandle;
use crate::ssh_config::user_home_dir;
use crate::ssh_host_key::{
    prefer_known_host_key_algorithms, remove_known_hosts_entries, SshClientHandler,
};
use chrono::Local;
use russh::client::{AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::{
    key::PrivateKeyWithHashAlg,
    load_secret_key,
    ssh_key::{Algorithm, LineEnding, PrivateKey},
};
use russh::MethodKind;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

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

#[derive(Clone, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ProvisionAuth {
    /// One-time password (supports both `password` and `keyboard-interactive` SSH auth).
    Password(String),
    /// Existing `.pem` / OpenSSH private key file path + optional passphrase.
    PrivateKeyFile { path: String, passphrase: String },
}

impl ProvisionAuth {
    fn scrub(&mut self) {
        match self {
            ProvisionAuth::Password(p) => scrub_string(p),
            ProvisionAuth::PrivateKeyFile { passphrase, .. } => scrub_string(passphrase),
        }
    }
}

#[derive(Clone, Deserialize)]
pub struct ProvisionRequest {
    pub alias: String,
    pub hostname: String,
    pub port: u16,
    pub user: String,
    pub auth: ProvisionAuth,
    pub comment_note: String,
    /// Optional `(normalized_openssh_key_line, marker)` for vendor remote assistance installed
    /// alongside the customer's own key during pairing.
    pub install_vendor_key: Option<(String, String)>,
    /// When true ("一键重新配对"), replaces an existing `Host <alias>` block only after new key verifies.
    pub replace_existing: bool,
}

impl fmt::Debug for ProvisionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let auth_desc = match &self.auth {
            ProvisionAuth::Password(_) => "Password([REDACTED])".to_string(),
            ProvisionAuth::PrivateKeyFile { path, .. } => {
                format!("PrivateKeyFile({:?}, passphrase=[REDACTED])", path)
            }
        };
        f.debug_struct("ProvisionRequest")
            .field("alias", &self.alias)
            .field("hostname", &self.hostname)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("auth", &auth_desc)
            .field("comment_note", &self.comment_note)
            .field("replace_existing", &self.replace_existing)
            .finish()
    }
}

impl Drop for ProvisionRequest {
    fn drop(&mut self) {
        self.auth.scrub();
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DeletionOutcome {
    pub message: String,
    pub trash_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrashManifest {
    alias: String,
    removed_block_text: String,
    moved_keys: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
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

/// Safely delete a server from `~/.ssh/config`, clean `known_hosts`, optionally remove PrismDock's
/// exclusive public key from remote `~/.ssh/authorized_keys`, and move local exclusive keys into
/// `~/.ssh/.rs-monitor-trash/<ts>_<alias>/` with a manifest enabling one-click Undo.
pub async fn execute_server_deletion(
    alias: &str,
    remote_cleanup_session: Option<&SshHandle>,
) -> Result<DeletionOutcome, String> {
    let home = user_home_dir();
    let ssh_dir = home.join(".ssh");
    let config_path = ssh_dir.join("config");

    let content = fs::read_to_string(&config_path)
        .map_err(|e| format!("读取 ~/.ssh/config 失败: {}", e))?;
    let plan = analyze_server_deletion_in_str(&content, alias, &home)?;

    // Optional remote authorized_keys cleanup (ONLY for exclusive keys owned by this node)
    let mut remote_removed_note = String::new();
    if let Some(handle) = remote_cleanup_session {
        let mut removed_cnt = 0usize;
        for kf in &plan.exclusive_keys_to_remove {
            if kf.to_string_lossy().ends_with(".pub") {
                if let Ok(pub_line) = fs::read_to_string(kf) {
                    let trimmed = pub_line.trim();
                    if !trimmed.is_empty() && !trimmed.contains('\n') {
                        if remove_remote_authorized_key_line(handle, trimmed).await.is_ok() {
                            removed_cnt += 1;
                        }
                    }
                }
            }
        }
        if removed_cnt > 0 {
            remote_removed_note = format!("，已同步从远端撤销 {} 把专属公钥", removed_cnt);
        }
    }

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

    // Extract the exact removed block so Undo can re-insert surgically without overwriting later edits.
    let (updated_config, removed_block_text) =
        extract_and_remove_host_block(&content, alias);
    write_file_mode_600(&config_path, &updated_config)
        .map_err(|e| format!("更新 ~/.ssh/config 失败: {}", e))?;

    // 3. Unload from ssh-agent and move exclusive private/public keys into trash_dir
    let mut moved_keys: Vec<(String, String)> = Vec::new();
    for key_file in &plan.exclusive_keys_to_remove {
        if !key_file.to_string_lossy().ends_with(".pub") {
            let _ = silent_cmd("ssh-add")
                .arg("-d")
                .arg(key_file)
                .output()
                .await;
        }
        if key_file.exists() {
            if let Some(fname) = key_file.file_name().and_then(|n| n.to_str()) {
                let dst = trash_dir.join(fname);
                if fs::rename(key_file, &dst).is_err() {
                    if fs::copy(key_file, &dst).is_ok() {
                        let _ = fs::remove_file(key_file);
                    }
                }
                moved_keys.push((key_file.display().to_string(), fname.to_string()));
            }
        }
    }

    let manifest = TrashManifest {
        alias: alias.to_string(),
        removed_block_text,
        moved_keys: moved_keys.clone(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&manifest) {
        let _ = write_file_mode_600(&trash_dir.join("manifest.json"), &json);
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

    let message = format!(
        "已移除服务器 `{}`（暂存回收站，密钥 {} 个{}）",
        alias,
        moved_keys.len(),
        remote_removed_note
    );
    Ok(DeletionOutcome {
        message,
        trash_dir,
    })
}

/// Restores a soft-deleted server (its `~/.ssh/config` Host block + exclusive keys) from trash.
pub async fn restore_server_from_trash(trash_dir: &Path) -> Result<String, String> {
    let home = user_home_dir();
    restore_server_from_trash_in(trash_dir, &home.join(".ssh").join("config")).await
}

async fn restore_server_from_trash_in(
    trash_dir: &Path,
    config_path: &Path,
) -> Result<String, String> {
    let manifest_path = trash_dir.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("无法读取回收站备份清单: {}", e))?;
    let manifest: TrashManifest = serde_json::from_str(&raw)
        .map_err(|e| format!("回收站清单格式无效: {}", e))?;

    // 1. Restore moved private/public key files
    for (orig_path_str, fname) in &manifest.moved_keys {
        let src = trash_dir.join(fname);
        let dst = PathBuf::from(orig_path_str);
        if src.exists() {
            if let Some(parent) = dst.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::rename(&src, &dst).is_err() {
                fs::copy(&src, &dst)
                    .map_err(|e| format!("恢复密钥 {} 失败: {}", dst.display(), e))?;
                let _ = fs::remove_file(&src);
            }
            let is_pub = fname.ends_with(".pub");
            set_unix_mode(&dst, if is_pub { 0o644 } else { 0o600 });
            if !is_pub {
                let _ = silent_cmd("ssh-add").arg(&dst).output().await;
            }
        }
    }

    // 2. Re-insert Host block into ~/.ssh/config if not already present
    let existing = fs::read_to_string(config_path).unwrap_or_default();
    if !manifest.removed_block_text.trim().is_empty()
        && !host_alias_exists_in_config(&existing, &manifest.alias)
    {
        let mut out = existing.trim_end().to_string();
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(manifest.removed_block_text.trim_matches('\n'));
        out.push('\n');
        write_file_mode_600(config_path, &out)
            .map_err(|e| format!("恢复 ~/.ssh/config 失败: {}", e))?;
    }

    let _ = fs::remove_dir_all(trash_dir);
    Ok(manifest.alias)
}

async fn remove_remote_authorized_key_line(
    handle: &SshHandle,
    pub_openssh_line: &str,
) -> Result<(), String> {
    let escaped = pub_openssh_line.replace('\'', "'\\''");
    let cmd = format!(
        "if [ -f ~/.ssh/authorized_keys ]; then \
           umask 077 && tmp=$(mktemp ~/.ssh/authorized_keys.prism.XXXXXX) && \
           (grep -vxF '{line}' ~/.ssh/authorized_keys > \"$tmp\" || true) && \
           mv -f \"$tmp\" ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys; \
         fi && echo REMOTE_KEY_REMOVED",
        line = escaped
    );
    let (_tx, rx) = watch::channel(false);
    let out = run_remote(handle, &cmd, 12, rx).await?;
    if out.stdout.contains("REMOTE_KEY_REMOVED") {
        Ok(())
    } else {
        Err("远端公钥移除未返回成功确认".into())
    }
}

/// Full 4-step automated Ed25519 key generation + password/keyboard-interactive/.pem bootstrap +
/// passwordless verification + `~/.ssh/config` registration.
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
    match &req.auth {
        ProvisionAuth::Password(p) if p.is_empty() => {
            return Err("请填写服务器一次性登录密码以自动部署公钥".to_string());
        }
        ProvisionAuth::PrivateKeyFile { path, .. } if path.trim().is_empty() => {
            return Err("请填写 .pem / 私钥文件路径".to_string());
        }
        _ => {}
    }

    let home = user_home_dir();
    let ssh_dir = home.join(".ssh");
    fs::create_dir_all(&ssh_dir).map_err(|e| format!("创建 ~/.ssh 目录失败: {}", e))?;
    set_unix_mode(&ssh_dir, 0o700);

    let config_path = ssh_dir.join("config");
    let existing_cfg = fs::read_to_string(&config_path).unwrap_or_default();
    if !req.replace_existing && host_alias_exists_in_config(&existing_cfg, &req.alias) {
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

    // ── Step 2/4: Connect via password / keyboard-interactive / .pem & deploy public key ──
    let step2_msg = match &req.auth {
        ProvisionAuth::Password(_) => format!(
            "第 2/4 步：正在通过密码登录 {}:{} 并部署免密公钥...",
            req.hostname, req.port
        ),
        ProvisionAuth::PrivateKeyFile { .. } => format!(
            "第 2/4 步：正在通过已有密钥文件登录 {}:{} 并部署专属免密公钥...",
            req.hostname, req.port
        ),
    };
    on_step(2, step2_msg);

    let deploy_res = deploy_pubkey_with_auth(
        &req.hostname,
        req.port,
        &req.user,
        &req.auth,
        &home,
        &pub_openssh_line,
        req.install_vendor_key.as_ref(),
    )
    .await;

    // Immediately scrub secret credentials from memory regardless of outcome
    req.auth.scrub();

    if let Err(err) = deploy_res {
        // Rollback newly created orphan key files on failure
        let _ = fs::remove_file(&priv_path);
        let _ = fs::remove_file(&pub_path);
        return Err(err);
    }

    // ── Step 3/4: Verify passwordless public-key login BEFORE writing `~/.ssh/config` ──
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

    // ── Step 4/4: Write Host block to `~/.ssh/config` & register with ssh-agent ──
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
    let base_cfg = if req.replace_existing && host_alias_exists_in_config(&latest_cfg, &req.alias) {
        remove_host_block_from_config(&latest_cfg, &req.alias)
    } else if host_alias_exists_in_config(&latest_cfg, &req.alias) {
        let _ = fs::remove_file(&priv_path);
        let _ = fs::remove_file(&pub_path);
        return Err(format!(
            "~/.ssh/config 中已存在同名别名 `{}`，已回滚临时密钥",
            req.alias
        ));
    } else {
        latest_cfg
    };

    let new_cfg = append_host_block_to_config(
        &base_cfg,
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

async fn deploy_pubkey_with_auth(
    hostname: &str,
    port: u16,
    user: &str,
    auth: &ProvisionAuth,
    home_dir: &Path,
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

    match auth {
        ProvisionAuth::Password(password) => {
            authenticate_password_or_kbd_interactive(&mut session, user, password, hostname)
                .await?;
        }
        ProvisionAuth::PrivateKeyFile { path, passphrase } => {
            let resolved = expand_tilde_path(path, home_dir);
            if !resolved.exists() {
                return Err(format!(
                    "找不到指定的私钥文件: {}（请检查文件路径是否正确）",
                    resolved.display()
                ));
            }
            let pass_opt = (!passphrase.is_empty()).then_some(passphrase.as_str());
            let secret_key = load_secret_key(&resolved, pass_opt).map_err(|e| {
                format!(
                    "无法读取私钥文件 {}（如文件已加密请填写密钥口令）: {}",
                    resolved.display(),
                    e
                )
            })?;
            let rsa_hash = session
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
            let key_res = tokio::time::timeout(
                Duration::from_secs(10),
                session.authenticate_publickey(
                    user,
                    PrivateKeyWithHashAlg::new(Arc::new(secret_key), hash_for_key),
                ),
            )
            .await
            .map_err(|_| "SSH 密钥认证响应超时".to_string())?
            .map_err(|e| format!("SSH 密钥认证出错: {}", e))?;
            if !key_res.success() {
                return Err(format!(
                    "密钥认证被拒绝 ({}@{})，请核对 .pem 私钥文件与用户名是否匹配",
                    user, hostname
                ));
            }
        }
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

/// Authenticates with `password`, automatically falling back to `keyboard-interactive`
/// (common on CentOS / RHEL / PAM-configured cloud servers) when advertised by sshd.
async fn authenticate_password_or_kbd_interactive(
    session: &mut russh::client::Handle<SshClientHandler>,
    user: &str,
    password: &str,
    hostname: &str,
) -> Result<(), String> {
    let auth_res = tokio::time::timeout(
        Duration::from_secs(10),
        session.authenticate_password(user, password),
    )
    .await
    .map_err(|_| "SSH 密码认证响应超时".to_string())?
    .map_err(|e| format!("SSH 密码认证出错: {}", e))?;

    match auth_res {
        AuthResult::Success => Ok(()),
        AuthResult::Failure {
            remaining_methods, ..
        } => {
            let allows_pwd = remaining_methods.contains(&MethodKind::Password);
            let allows_kbd = remaining_methods.contains(&MethodKind::KeyboardInteractive);

            if allows_kbd {
                let mut kbd = tokio::time::timeout(
                    Duration::from_secs(10),
                    session.authenticate_keyboard_interactive_start(user, None),
                )
                .await
                .map_err(|_| "SSH keyboard-interactive 认证超时".to_string())?
                .map_err(|e| format!("SSH keyboard-interactive 认证出错: {}", e))?;

                for _ in 0..4 {
                    match kbd {
                        KeyboardInteractiveAuthResponse::Success => return Ok(()),
                        KeyboardInteractiveAuthResponse::Failure { .. } => break,
                        KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                            let answers: Vec<String> = prompts
                                .iter()
                                .map(|_| password.to_string())
                                .collect();
                            kbd = tokio::time::timeout(
                                Duration::from_secs(10),
                                session.authenticate_keyboard_interactive_respond(answers),
                            )
                            .await
                            .map_err(|_| "SSH keyboard-interactive 响应超时".to_string())?
                            .map_err(|e| format!("SSH keyboard-interactive 响应出错: {}", e))?;
                        }
                    }
                }
            }

            if !allows_pwd && !allows_kbd {
                return Err(format!(
                    "[PASSWORD_AUTH_DISABLED] 服务器 {} 已关闭密码登录（仅支持密钥认证），请改用 .pem 密钥文件方式配对",
                    hostname
                ));
            }
            Err(format!(
                "密码认证被拒绝 ({}@{})，请核对用户名与密码",
                user, hostname
            ))
        }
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
    extract_and_remove_host_block(content, target_alias).0
}

/// Returns `(updated_config, removed_block_text)` so Undo can restore the exact deleted block.
pub fn extract_and_remove_host_block(content: &str, target_alias: &str) -> (String, String) {
    let lines: Vec<&str> = content.lines().collect();
    let mut keep = vec![true; lines.len()];
    let mut extracted = String::new();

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
                            return (out, String::new());
                        }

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

                        let mut block_end = end;
                        while block_end > i + 1 {
                            let prev_line = lines[block_end - 1].trim();
                            if prev_line.starts_with('#') || prev_line.is_empty() {
                                block_end -= 1;
                            } else {
                                break;
                            }
                        }

                        let mut block_start = i;
                        while block_start > 0 {
                            let prev = lines[block_start - 1].trim();
                            if prev.starts_with('#') && i > 0 {
                                block_start -= 1;
                            } else {
                                break;
                            }
                        }
                        let extract_start = block_start;
                        if block_start > 0 && lines[block_start - 1].trim().is_empty() {
                            block_start -= 1;
                        }
                        if extract_start < block_end {
                            if !extracted.is_empty() {
                                extracted.push('\n');
                            }
                            extracted.push_str(&lines[extract_start..block_end].join("\n"));
                            extracted.push('\n');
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
    (out, extracted)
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
            auth: ProvisionAuth::Password("SuperSecretPassword!".into()),
            comment_note: String::new(),
            install_vendor_key: None,
            replace_existing: false,
        };
        let dbg = format!("{:?}", req);
        assert!(!dbg.contains("SuperSecretPassword!"));
        assert!(dbg.contains("[REDACTED]"));

        let req_key = ProvisionRequest {
            alias: "demo2".into(),
            hostname: "1.2.3.4".into(),
            port: 22,
            user: "ubuntu".into(),
            auth: ProvisionAuth::PrivateKeyFile {
                path: "/tmp/aws.pem".into(),
                passphrase: "PemSecretPass!".into(),
            },
            comment_note: String::new(),
            install_vendor_key: None,
            replace_existing: true,
        };
        let dbg_key = format!("{:?}", req_key);
        assert!(!dbg_key.contains("PemSecretPass!"));
        assert!(dbg_key.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn test_trash_manifest_undo_restores_block_and_key() {
        let tmp = std::env::temp_dir().join(format!(
            "prismdock_trash_undo_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let ssh_dir = tmp.join(".ssh");
        let trash_dir = ssh_dir.join(".rs-monitor-trash").join("test_undo");
        fs::create_dir_all(&trash_dir).unwrap();

        let cfg_path = ssh_dir.join("config");
        let orig_key = ssh_dir.join("id_ed25519_demo_node");
        let initial_cfg = "\
Host keep-me
    HostName 10.0.0.1
    User root

# ── Demo node ──
Host demo-node
    HostName 10.0.0.9
    Port 2222
    User ubuntu
    IdentityFile ~/.ssh/id_ed25519_demo_node
";
        let (after_remove, extracted) = extract_and_remove_host_block(initial_cfg, "demo-node");
        assert!(!after_remove.contains("demo-node"));
        assert!(extracted.contains("Host demo-node"));

        // Simulate another host added before user clicks Undo
        let modified_cfg = format!("{}\nHost newly-added\n    HostName 10.0.0.2\n", after_remove);
        fs::write(&cfg_path, &modified_cfg).unwrap();
        fs::write(trash_dir.join("id_ed25519_demo_node"), "MOCK_PRIVATE_KEY").unwrap();

        let manifest = TrashManifest {
            alias: "demo-node".into(),
            removed_block_text: extracted,
            moved_keys: vec![(
                orig_key.display().to_string(),
                "id_ed25519_demo_node".into(),
            )],
        };
        fs::write(
            trash_dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        let restored = restore_server_from_trash_in(&trash_dir, &cfg_path)
            .await
            .unwrap();
        assert_eq!(restored, "demo-node");
        assert!(orig_key.exists());
        assert_eq!(fs::read_to_string(&orig_key).unwrap(), "MOCK_PRIVATE_KEY");
        let final_cfg = fs::read_to_string(&cfg_path).unwrap();
        assert!(final_cfg.contains("Host keep-me"));
        assert!(final_cfg.contains("Host newly-added"));
        assert!(final_cfg.contains("Host demo-node"));
        assert!(!trash_dir.exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[derive(Clone, Copy)]
    enum MockAuthPolicy {
        PasswordDisabledOnlyKey,
        PasswordOnly,
        KeyboardInteractiveOnly,
        PemKeyOnly,
    }

    struct MockSshServer {
        policy: MockAuthPolicy,
        expected_pubkey_openssh: Option<String>,
    }

    struct MockSshHandler {
        policy: MockAuthPolicy,
        expected_pubkey_openssh: Option<String>,
    }

    impl russh::server::Server for MockSshServer {
        type Handler = MockSshHandler;
        fn new_client(&mut self, _peer_addr: Option<std::net::SocketAddr>) -> MockSshHandler {
            MockSshHandler {
                policy: self.policy,
                expected_pubkey_openssh: self.expected_pubkey_openssh.clone(),
            }
        }
    }

    impl russh::server::Handler for MockSshHandler {
        type Error = russh::Error;

        async fn auth_password(
            &mut self,
            _user: &str,
            password: &str,
        ) -> Result<russh::server::Auth, Self::Error> {
            match self.policy {
                MockAuthPolicy::PasswordDisabledOnlyKey | MockAuthPolicy::PemKeyOnly => {
                    Ok(russh::server::Auth::Reject {
                        proceed_with_methods: Some(russh::MethodSet::from(
                            &[MethodKind::PublicKey][..],
                        )),
                        partial_success: false,
                    })
                }
                MockAuthPolicy::KeyboardInteractiveOnly => Ok(russh::server::Auth::Reject {
                    proceed_with_methods: Some(russh::MethodSet::from(
                        &[MethodKind::KeyboardInteractive][..],
                    )),
                    partial_success: false,
                }),
                MockAuthPolicy::PasswordOnly => {
                    if password == "right-pass" {
                        Ok(russh::server::Auth::Accept)
                    } else {
                        Ok(russh::server::Auth::Reject {
                            proceed_with_methods: Some(russh::MethodSet::from(
                                &[MethodKind::Password][..],
                            )),
                            partial_success: false,
                        })
                    }
                }
            }
        }

        async fn auth_keyboard_interactive<'a>(
            &'a mut self,
            _user: &str,
            _submethods: &str,
            response: Option<russh::server::Response<'a>>,
        ) -> Result<russh::server::Auth, Self::Error> {
            if !matches!(self.policy, MockAuthPolicy::KeyboardInteractiveOnly) {
                return Ok(russh::server::Auth::reject());
            }
            match response {
                None => Ok(russh::server::Auth::Partial {
                    name: std::borrow::Cow::Borrowed("PAM"),
                    instructions: std::borrow::Cow::Borrowed("Enter password"),
                    prompts: std::borrow::Cow::Borrowed(&[(
                        std::borrow::Cow::Borrowed("Password: "),
                        false,
                    )]),
                }),
                Some(mut resp) => {
                    let ans = resp
                        .next()
                        .map(|b| String::from_utf8_lossy(&b).to_string())
                        .unwrap_or_default();
                    if ans == "kbd-secret" {
                        Ok(russh::server::Auth::Accept)
                    } else {
                        Ok(russh::server::Auth::reject())
                    }
                }
            }
        }

        async fn auth_publickey(
            &mut self,
            _user: &str,
            key: russh::server::VerifiedPublicKey<'_>,
        ) -> Result<russh::server::Auth, Self::Error> {
            if matches!(self.policy, MockAuthPolicy::PemKeyOnly) {
                if let Some(ref expected) = self.expected_pubkey_openssh {
                    if key.public_key.to_openssh().ok().as_deref() == Some(expected.as_str()) {
                        return Ok(russh::server::Auth::Accept);
                    }
                }
            }
            Ok(russh::server::Auth::reject())
        }

        async fn channel_open_session(
            &mut self,
            _channel: russh::Channel<russh::server::Msg>,
            reply: russh::server::ChannelOpenHandle,
            _session: &mut russh::server::Session,
        ) -> Result<(), Self::Error> {
            reply.accept().await;
            Ok(())
        }

        async fn exec_request(
            &mut self,
            channel: russh::ChannelId,
            _data: &[u8],
            session: &mut russh::server::Session,
        ) -> Result<(), Self::Error> {
            session.channel_success(channel)?;
            session.data(channel, b"RSMON_PUBKEY_OK\n".as_slice())?;
            session.exit_status_request(channel, 0)?;
            session.eof(channel)?;
            session.close(channel)?;
            Ok(())
        }
    }

    async fn spawn_mock_ssh(
        policy: MockAuthPolicy,
        expected_pubkey_openssh: Option<String>,
    ) -> (u16, tokio::task::AbortHandle) {
        use russh::server::Server as _;
        let host_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
        let mut cfg = russh::server::Config::default();
        cfg.keys.push(host_key);
        cfg.auth_rejection_time = Duration::from_millis(20);
        cfg.auth_rejection_time_initial = Some(Duration::from_millis(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut srv = MockSshServer {
            policy,
            expected_pubkey_openssh,
        };
        let join = tokio::spawn(async move {
            let _ = srv.run_on_socket(Arc::new(cfg), &listener).await;
        });
        (port, join.abort_handle())
    }

    #[tokio::test]
    async fn test_provisioning_auth_modes_and_failure_scenarios() {
        use crate::onboarding::{translate_provision_error, FriendlyErrorAction};
        use crate::ssh_host_key::known_hosts_path;

        let home = user_home_dir();
        let kh = known_hosts_path();

        // 1. Closed port -> connection refused -> translated as security group / port unreachable
        let closed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);
        let err_closed = deploy_pubkey_with_auth(
            "127.0.0.1",
            closed_port,
            "root",
            &ProvisionAuth::Password("any".into()),
            &home,
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMock",
            None,
        )
        .await
        .unwrap_err();
        let f_closed = translate_provision_error(&err_closed);
        assert_eq!(f_closed.action, FriendlyErrorAction::OpenCloudGuide);

        // 2. Password auth disabled (only publickey) -> SwitchToPemKey
        let (p_nopwd, h_nopwd) = spawn_mock_ssh(MockAuthPolicy::PasswordDisabledOnlyKey, None).await;
        let err_nopwd = deploy_pubkey_with_auth(
            "127.0.0.1",
            p_nopwd,
            "ubuntu",
            &ProvisionAuth::Password("any".into()),
            &home,
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMock",
            None,
        )
        .await
        .unwrap_err();
        h_nopwd.abort();
        let _ = remove_known_hosts_entries("127.0.0.1", p_nopwd, &kh).await;
        assert!(err_nopwd.contains("[PASSWORD_AUTH_DISABLED]"), "{}", err_nopwd);
        assert_eq!(
            translate_provision_error(&err_nopwd).action,
            FriendlyErrorAction::SwitchToPemKey
        );

        // 3. Wrong password -> friendly message noting inputs preserved
        let (p_wrong, h_wrong) = spawn_mock_ssh(MockAuthPolicy::PasswordOnly, None).await;
        let err_wrong = deploy_pubkey_with_auth(
            "127.0.0.1",
            p_wrong,
            "root",
            &ProvisionAuth::Password("bad-pass".into()),
            &home,
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMock",
            None,
        )
        .await
        .unwrap_err();
        h_wrong.abort();
        let _ = remove_known_hosts_entries("127.0.0.1", p_wrong, &kh).await;
        assert!(
            translate_provision_error(&err_wrong)
                .title
                .contains("账号或密码不正确"),
            "{}",
            err_wrong
        );

        // 4. Keyboard-interactive-only server -> succeeds seamlessly!
        let (p_kbd, h_kbd) = spawn_mock_ssh(MockAuthPolicy::KeyboardInteractiveOnly, None).await;
        let ok_kbd = deploy_pubkey_with_auth(
            "127.0.0.1",
            p_kbd,
            "root",
            &ProvisionAuth::Password("kbd-secret".into()),
            &home,
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMock",
            None,
        )
        .await;
        h_kbd.abort();
        let _ = remove_known_hosts_entries("127.0.0.1", p_kbd, &kh).await;
        assert!(ok_kbd.is_ok(), "keyboard-interactive failed: {:?}", ok_kbd);

        // 5. Existing .pem private key file -> authenticates & deploys key seamlessly!
        let tmp_pem = std::env::temp_dir().join(format!(
            "prismdock_test_pem_{}.pem",
            std::process::id()
        ));
        let pem_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
        let pem_pub = pem_key.public_key().to_openssh().unwrap();
        pem_key.write_openssh_file(&tmp_pem, LineEnding::LF).unwrap();

        let (p_pem, h_pem) = spawn_mock_ssh(MockAuthPolicy::PemKeyOnly, Some(pem_pub)).await;
        let ok_pem = deploy_pubkey_with_auth(
            "127.0.0.1",
            p_pem,
            "ec2-user",
            &ProvisionAuth::PrivateKeyFile {
                path: tmp_pem.display().to_string(),
                passphrase: String::new(),
            },
            &home,
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMock",
            None,
        )
        .await;
        h_pem.abort();
        let _ = fs::remove_file(&tmp_pem);
        let _ = remove_known_hosts_entries("127.0.0.1", p_pem, &kh).await;
        assert!(ok_pem.is_ok(), ".pem auth failed: {:?}", ok_pem);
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
