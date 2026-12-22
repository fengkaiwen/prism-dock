//! SSH server host-key verification (TOFU + `known_hosts` change detection).
//!
//! Prevents sending passwords or private-key auth to an imposter / MITM server:
//! - On first sight of a host (`known_hosts` has no entry for it), records its host key (TOFU) when
//!   `allow_tofu` is true and logs its SHA-256 fingerprint.
//! - If `known_hosts` already records key(s) for that host and the presented key does not match any
//!   of them, rejects the handshake before authentication and surfaces a detailed warning.
//! - Reorders `russh::client::Config::preferred.key` ahead of connect so algorithms already present
//!   in `known_hosts` are negotiated first (matching OpenSSH's `HostKeyAlgorithms` preference).

use crate::model::SshHop;
use crate::ssh_config::user_home_dir;
use russh::keys::known_hosts::{known_host_keys_path, learn_known_hosts_path};
use russh::keys::ssh_key::{Algorithm, HashAlg, PublicKey};
use russh::keys::PublicKeyOrCertificate;
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Serializes read/write/remove operations on `known_hosts` across concurrent node tasks.
static KNOWN_HOSTS_LOCK: Mutex<()> = Mutex::new(());

pub fn known_hosts_path() -> PathBuf {
    user_home_dir().join(".ssh").join("known_hosts")
}

/// Computes the `(host, port)` key OpenSSH uses in `known_hosts` for this hop.
/// When `HostKeyAlias` is configured, OpenSSH looks up `(host_key_alias, 22)` unbracketed.
pub fn lookup_target_for_hop(hop: &SshHop) -> (String, u16) {
    if let Some(ref alias) = hop.host_key_alias {
        let trimmed = alias.trim();
        if !trimmed.is_empty() {
            return (trimmed.to_string(), 22);
        }
    }
    (hop.hostname.clone(), hop.port)
}

/// Formats a host/port pair the way OpenSSH stores it in `known_hosts` (and accepts in `ssh-keygen -R`).
pub fn format_known_hosts_entry(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else {
        format!("[{}]:{}", host, port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyDecision {
    Verified,
    LearnedNew { fingerprint: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyMismatch {
    pub host: String,
    pub port: u16,
    pub line: usize,
    pub presented_fingerprint: String,
    pub expected_fingerprints: Vec<String>,
    pub parse_error: Option<String>,
}

impl HostKeyMismatch {
    pub fn detail_message(&self) -> String {
        let target = format_known_hosts_entry(&self.host, self.port);
        if let Some(ref err) = self.parse_error {
            return format!(
                "无法校验服务器 `{}` 的主机密钥（known_hosts 解析异常: {}）。本次连接已中止，请检查 ~/.ssh/known_hosts。",
                target, err
            );
        }
        if self.expected_fingerprints.is_empty() {
            return format!(
                "服务器 `{}` 的主机指纹（{}）尚未记录在 known_hosts 中，已拒绝连接。",
                target, self.presented_fingerprint
            );
        }
        let expected = self.expected_fingerprints.join(" / ");
        let loc = if self.line > 0 {
            format!("（known_hosts 第 {} 行）", self.line)
        } else {
            String::new()
        };
        format!(
            "安全警告：服务器 `{}` 的身份指纹已发生变化{}！\n\
             当前指纹: {}\n\
             已记录指纹: {}\n\
             可能原因：服务器重装过系统或更换了 IP，也可能存在网络中间人劫持风险。在确认前不会发送任何密码或登录凭据。",
            target, loc, self.presented_fingerprint, expected
        )
    }
}

/// Reorders `ssh_cfg.preferred.key` so host-key algorithms already present in `known_hosts` for
/// `(host, port)` are offered first. Prevents spurious mismatches when OpenSSH previously recorded
/// e.g. only `ecdsa-sha2-nistp256` or `ssh-rsa` for a host that also has `ssh-ed25519`.
pub fn prefer_known_host_key_algorithms(
    ssh_cfg: &mut russh::client::Config,
    host: &str,
    port: u16,
) {
    prefer_known_host_key_algorithms_at(ssh_cfg, host, port, &known_hosts_path());
}

pub fn prefer_known_host_key_algorithms_at(
    ssh_cfg: &mut russh::client::Config,
    host: &str,
    port: u16,
    path: &Path,
) {
    let recorded = {
        let _guard = KNOWN_HOSTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match known_host_keys_path(host, port, path) {
            Ok(list) if !list.is_empty() => list,
            _ => return,
        }
    };

    let recorded_algs: Vec<Algorithm> = recorded.into_iter().map(|(_, k)| k.algorithm()).collect();
    let matches_recorded = |alg: &Algorithm| -> bool {
        recorded_algs.iter().any(|rec| {
            rec == alg || (rec.clone().is_rsa() && alg.clone().is_rsa())
        })
    };

    let current = ssh_cfg.preferred.key.as_ref();
    let mut reordered: Vec<Algorithm> = Vec::with_capacity(current.len());
    for alg in current {
        if matches_recorded(alg) {
            reordered.push(alg.clone());
        }
    }
    if reordered.is_empty() {
        return;
    }
    for alg in current {
        if !matches_recorded(alg) {
            reordered.push(alg.clone());
        }
    }
    ssh_cfg.preferred.key = Cow::Owned(reordered);
}

pub fn verify_or_learn_host_key(
    host: &str,
    port: u16,
    pubkey: &PublicKey,
    allow_tofu: bool,
) -> Result<HostKeyDecision, HostKeyMismatch> {
    verify_or_learn_host_key_at(host, port, pubkey, &known_hosts_path(), allow_tofu)
}

pub fn verify_or_learn_host_key_at(
    host: &str,
    port: u16,
    pubkey: &PublicKey,
    path: &Path,
    allow_tofu: bool,
) -> Result<HostKeyDecision, HostKeyMismatch> {
    let presented_fp = pubkey.fingerprint(HashAlg::Sha256).to_string();
    let _guard = KNOWN_HOSTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let recorded = match known_host_keys_path(host, port, path) {
        Ok(list) => list,
        Err(e) => {
            return Err(HostKeyMismatch {
                host: host.to_string(),
                port,
                line: 0,
                presented_fingerprint: presented_fp,
                expected_fingerprints: Vec::new(),
                parse_error: Some(e.to_string()),
            });
        }
    };

    if recorded.iter().any(|(_, rec)| rec == pubkey) {
        return Ok(HostKeyDecision::Verified);
    }

    if !recorded.is_empty() {
        let line = recorded[0].0;
        let expected_fingerprints = recorded
            .iter()
            .map(|(_, k)| k.fingerprint(HashAlg::Sha256).to_string())
            .collect();
        return Err(HostKeyMismatch {
            host: host.to_string(),
            port,
            line,
            presented_fingerprint: presented_fp,
            expected_fingerprints,
            parse_error: None,
        });
    }

    if !allow_tofu {
        return Err(HostKeyMismatch {
            host: host.to_string(),
            port,
            line: 0,
            presented_fingerprint: presented_fp,
            expected_fingerprints: Vec::new(),
            parse_error: None,
        });
    }

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
        set_unix_mode(parent, 0o700);
    }
    if let Err(e) = learn_known_hosts_path(host, port, pubkey, path) {
        tracing::warn!(
            "写入 known_hosts ({:?}) 失败（已放行本次首次连接）: {}",
            path,
            e
        );
    } else {
        set_unix_mode(path, 0o600);
    }

    Ok(HostKeyDecision::LearnedNew {
        fingerprint: presented_fp,
    })
}

/// Removes all entries for `(host, port)` from `known_hosts` (supporting both OpenSSH hashed
/// `|1|...` entries via `ssh-keygen -R` and a pure-Rust fallback for plain entries).
pub async fn remove_known_hosts_entries(host: &str, port: u16, path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let target = format_known_hosts_entry(host, port);

    // 1. Try `ssh-keygen -f <path> -R <target>` so hashed `|1|...` lines are cleaned accurately.
    #[allow(unused_mut)]
    let mut cmd = tokio::process::Command::new("ssh-keygen");
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let keygen_ok = cmd
        .arg("-f")
        .arg(path)
        .arg("-R")
        .arg(&target)
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false);

    // 2. Also strip any plain matching lines directly in case `ssh-keygen` is unavailable.
    let _guard = KNOWN_HOSTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if keygen_ok => {
            tracing::warn!("ssh-keygen 清理后重读 known_hosts 失败: {}", e);
            return Ok(());
        }
        Err(e) => return Err(format!("读取 known_hosts 失败: {}", e)),
    };

    let mut changed = false;
    let mut out = String::with_capacity(content.len());
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        let first_field = trimmed.split_whitespace().next().unwrap_or("");
        let patterns: Vec<&str> = first_field.split(',').collect();
        if patterns.iter().any(|p| *p == target) {
            changed = true;
            let remaining: Vec<&str> = patterns.into_iter().filter(|p| *p != target).collect();
            if !remaining.is_empty() {
                if let Some(rest) = trimmed.strip_prefix(first_field) {
                    out.push_str(&remaining.join(","));
                    out.push_str(rest);
                    out.push('\n');
                }
            }
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }

    if changed {
        let tmp = PathBuf::from(format!("{}.tmp.{}", path.display(), std::process::id()));
        fs::write(&tmp, &out).map_err(|e| format!("写入 known_hosts 失败: {}", e))?;
        set_unix_mode(&tmp, 0o600);
        if fs::rename(&tmp, path).is_err() {
            let res = fs::write(path, &out);
            let _ = fs::remove_file(&tmp);
            res.map_err(|e| format!("更新 known_hosts 失败: {}", e))?;
            set_unix_mode(path, 0o600);
        }
    } else if keygen_ok {
        set_unix_mode(path, 0o600);
    }

    Ok(())
}

/// Shared `russh::client::Handler` that enforces TOFU / `known_hosts` host-key verification.
pub(crate) struct SshClientHandler {
    host: String,
    port: u16,
    allow_tofu: bool,
    mismatch: Arc<Mutex<Option<HostKeyMismatch>>>,
}

impl SshClientHandler {
    pub(crate) fn new(
        host: impl Into<String>,
        port: u16,
        allow_tofu: bool,
    ) -> (Self, Arc<Mutex<Option<HostKeyMismatch>>>) {
        let mismatch = Arc::new(Mutex::new(None));
        (
            Self {
                host: host.into(),
                port,
                allow_tofu,
                mismatch: mismatch.clone(),
            },
            mismatch,
        )
    }
}

impl russh::client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pubkey = server_public_key.public_key();
        match verify_or_learn_host_key(&self.host, self.port, &pubkey, self.allow_tofu) {
            Ok(HostKeyDecision::Verified) => Ok(true),
            Ok(HostKeyDecision::LearnedNew { fingerprint }) => {
                tracing::info!(
                    "首次连接 {}，已记录服务器主机密钥指纹 (TOFU): {}",
                    format_known_hosts_entry(&self.host, self.port),
                    fingerprint
                );
                Ok(true)
            }
            Err(m) => {
                tracing::warn!("服务器主机密钥校验失败: {}", m.detail_message());
                if let Ok(mut guard) = self.mismatch.lock() {
                    *guard = Some(m);
                }
                Ok(false)
            }
        }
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
    use russh::keys::ssh_key::PrivateKey;

    fn gen_pubkey() -> PublicKey {
        PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
            .unwrap()
            .public_key()
            .clone()
    }

    fn temp_kh(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "prism-dock-kh-test-{}-{}-{}.tmp",
            name,
            std::process::id(),
            rand::random::<u64>()
        ));
        let _ = fs::remove_file(&p);
        p
    }

    #[test]
    fn tofu_learns_then_verifies_then_rejects_mismatch() {
        let kh = temp_kh("tofu");
        let k1 = gen_pubkey();
        let k2 = gen_pubkey();

        // 1. Unknown host rejected when allow_tofu=false
        let err = verify_or_learn_host_key_at("10.0.0.1", 22, &k1, &kh, false).unwrap_err();
        assert!(err.expected_fingerprints.is_empty());

        // 2. First connect learns key via TOFU
        let dec = verify_or_learn_host_key_at("10.0.0.1", 22, &k1, &kh, true).unwrap();
        assert!(matches!(dec, HostKeyDecision::LearnedNew { .. }));

        // 3. Subsequent connect with same key verifies cleanly
        assert_eq!(
            verify_or_learn_host_key_at("10.0.0.1", 22, &k1, &kh, false).unwrap(),
            HostKeyDecision::Verified
        );

        // 4. Different key on same host is rejected even when allow_tofu=true
        let mismatch = verify_or_learn_host_key_at("10.0.0.1", 22, &k2, &kh, true).unwrap_err();
        assert_eq!(mismatch.host, "10.0.0.1");
        assert_eq!(mismatch.port, 22);
        assert!(!mismatch.expected_fingerprints.is_empty());
        assert!(mismatch.detail_message().contains("安全警告"));
        assert!(mismatch.detail_message().contains("SHA256:"));

        let _ = fs::remove_file(&kh);
    }

    #[test]
    fn non_standard_port_and_host_key_alias_lookup() {
        let kh = temp_kh("port");
        let k1 = gen_pubkey();
        let k2 = gen_pubkey();

        // Same host on port 2222 is independent from port 22
        assert!(matches!(
            verify_or_learn_host_key_at("10.0.0.2", 2222, &k1, &kh, true).unwrap(),
            HostKeyDecision::LearnedNew { .. }
        ));
        assert!(matches!(
            verify_or_learn_host_key_at("10.0.0.2", 22, &k2, &kh, true).unwrap(),
            HostKeyDecision::LearnedNew { .. }
        ));
        assert_eq!(
            verify_or_learn_host_key_at("10.0.0.2", 2222, &k1, &kh, false).unwrap(),
            HostKeyDecision::Verified
        );

        let hop_alias = SshHop {
            alias: "home-remote".into(),
            hostname: "127.0.0.1".into(),
            port: 18022,
            user: "u".into(),
            identity_files: vec![],
            identities_only: false,
            host_key_alias: Some("xiaofensever".into()),
        };
        assert_eq!(
            lookup_target_for_hop(&hop_alias),
            ("xiaofensever".to_string(), 22)
        );
        assert_eq!(format_known_hosts_entry("10.0.0.2", 2222), "[10.0.0.2]:2222");
        assert_eq!(format_known_hosts_entry("xiaofensever", 22), "xiaofensever");

        let _ = fs::remove_file(&kh);
    }

    #[tokio::test]
    async fn remove_known_hosts_handles_non_default_port() {
        let kh = temp_kh("remove");
        let k1 = gen_pubkey();
        let k2 = gen_pubkey();

        verify_or_learn_host_key_at("10.0.0.9", 2222, &k1, &kh, true).unwrap();
        verify_or_learn_host_key_at("10.0.0.9", 22, &k2, &kh, true).unwrap();

        remove_known_hosts_entries("10.0.0.9", 2222, &kh)
            .await
            .unwrap();

        // Port 2222 entry gone, port 22 entry preserved
        assert!(verify_or_learn_host_key_at("10.0.0.9", 2222, &k1, &kh, false).is_err());
        assert_eq!(
            verify_or_learn_host_key_at("10.0.0.9", 22, &k2, &kh, false).unwrap(),
            HostKeyDecision::Verified
        );

        let _ = fs::remove_file(&kh);
        let _ = fs::remove_file(format!("{}.old", kh.display()));
    }
}
