//! Revocable remote-assistance authorization (`authorized_keys` tagged with
//! `prismdock-vendor:<vendor_id>`) and transparent server-side audit log (`~/.prismdock/vendor-audit.log`
//! + OS SSH login records matched by vendor public key fingerprint).
//!
//! Zero programs or daemons are installed on the customer's server: only standard `authorized_keys`
//! entries and a plain text log file.

use crate::agent::exec::run_remote;
use crate::agent::runtime::SshHandle;
use crate::vendor::VendorProfile;
use chrono::Local;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum AssistStatus {
    #[default]
    Unknown,
    Enabled,
    Disabled,
    Error(String),
}

impl AssistStatus {
    pub fn label_cn(&self) -> &'static str {
        match self {
            AssistStatus::Unknown => "未检测",
            AssistStatus::Enabled => "已开启",
            AssistStatus::Disabled => "已关闭",
            AssistStatus::Error(_) => "检测失败",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorAuditEntry {
    pub ts: String,
    pub vendor_id: String,
    pub vendor_name: String,
    pub action: String,
    pub summary: String,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorLoginEntry {
    pub line: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteAssistAuditView {
    pub alias: String,
    pub status: AssistStatus,
    pub vendor_name: String,
    pub vendor_fingerprint: String,
    pub audit_entries: Vec<VendorAuditEntry>,
    pub login_entries: Vec<VendorLoginEntry>,
    pub note: Option<String>,
}

fn single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// Checks whether the vendor's remote-assistance key (`prismdock-vendor:<id>`) is currently
/// installed in remote `~/.ssh/authorized_keys`.
pub async fn check_remote_assist_status(
    handle: &SshHandle,
    vendor_id: &str,
) -> Result<bool, String> {
    let marker = format!("prismdock-vendor:{}", vendor_id.trim());
    let cmd = format!(
        "if [ -f ~/.ssh/authorized_keys ] && grep -qF {m} ~/.ssh/authorized_keys 2>/dev/null; then echo ASSIST_ENABLED; else echo ASSIST_DISABLED; fi",
        m = single_quote(&marker)
    );
    let (_tx, rx) = watch::channel(false);
    let out = run_remote(handle, &cmd, 15, rx).await?;
    if out.stdout.contains("ASSIST_ENABLED") {
        Ok(true)
    } else if out.stdout.contains("ASSIST_DISABLED") {
        Ok(false)
    } else {
        Err(format!("无法读取远端授权状态: {}", out.to_text(Some(300))))
    }
}

/// Idempotently installs (or updates) the vendor's public key in remote `~/.ssh/authorized_keys`
/// with the exact `prismdock-vendor:<vendor_id>` marker and `0600` permissions.
pub async fn enable_remote_assist(
    handle: &SshHandle,
    profile: &VendorProfile,
) -> Result<(), String> {
    let key_line = profile.normalized_authorized_key_line()?;
    let marker = profile.marker();
    let cmd = build_enable_assist_cmd(&key_line, &marker);
    let (_tx, rx) = watch::channel(false);
    let out = run_remote(handle, &cmd, 20, rx).await?;
    if out.stdout.contains("PRISM_ASSIST_ON_OK") {
        Ok(())
    } else {
        Err(format!(
            "开启服务商远程协助失败: {}",
            out.to_text(Some(400))
        ))
    }
}

/// Atomically removes all lines tagged with `prismdock-vendor:<vendor_id>` from remote
/// `~/.ssh/authorized_keys`, leaving every customer key untouched.
pub async fn revoke_remote_assist(handle: &SshHandle, vendor_id: &str) -> Result<(), String> {
    let marker = format!("prismdock-vendor:{}", vendor_id.trim());
    let cmd = build_revoke_assist_cmd(&marker);
    let (_tx, rx) = watch::channel(false);
    let out = run_remote(handle, &cmd, 20, rx).await?;
    if out.stdout.contains("PRISM_ASSIST_OFF_OK") {
        Ok(())
    } else {
        Err(format!(
            "关闭服务商远程协助失败: {}",
            out.to_text(Some(400))
        ))
    }
}

/// Appends one JSONL audit record to remote `~/.prismdock/vendor-audit.log` whenever an operator
/// performs a state-changing action on a server.
pub async fn append_vendor_audit_log(
    handle: &SshHandle,
    vendor_id: &str,
    vendor_name: &str,
    action: &str,
    summary: &str,
    ok: bool,
) -> Result<(), String> {
    let entry = VendorAuditEntry {
        ts: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        vendor_id: vendor_id.to_string(),
        vendor_name: vendor_name.to_string(),
        action: action.to_string(),
        summary: summary.chars().take(240).collect(),
        ok,
    };
    let line = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
    let cmd = format!(
        "umask 077 && mkdir -p ~/.prismdock && printf '%s\\n' {} >> ~/.prismdock/vendor-audit.log && echo AUDIT_OK",
        single_quote(&line)
    );
    let (_tx, rx) = watch::channel(false);
    let out = run_remote(handle, &cmd, 12, rx).await?;
    if out.stdout.contains("AUDIT_OK") {
        Ok(())
    } else {
        Err(format!("写入远端审计日志失败: {}", out.to_text(Some(200))))
    }
}

/// Fetches remote-assist status, the last 50 server-side operator audit records, and OS SSH login
/// records matching the vendor's public key SHA-256 fingerprint in a single SSH round-trip.
pub async fn fetch_remote_assist_audit(
    alias: &str,
    handle: &SshHandle,
    profile: &VendorProfile,
) -> Result<RemoteAssistAuditView, String> {
    let marker = profile.marker();
    let fp = profile.public_key_fingerprint()?;
    let cmd = format!(
        "echo '===STATUS==='; \
         if [ -f ~/.ssh/authorized_keys ] && grep -qF {m} ~/.ssh/authorized_keys 2>/dev/null; then echo ENABLED; else echo DISABLED; fi; \
         echo '===AUDIT==='; \
         if [ -f ~/.prismdock/vendor-audit.log ]; then tail -n 50 ~/.prismdock/vendor-audit.log 2>/dev/null; fi; \
         echo '===LOGINS==='; \
         (journalctl -u ssh -u sshd -n 300 --no-pager -q 2>/dev/null || cat /var/log/auth.log /var/log/secure 2>/dev/null | tail -n 300) \
         | grep -F {fp} | grep -i 'Accepted' | tail -n 30 || true",
        m = single_quote(&marker),
        fp = single_quote(&fp),
    );
    let (_tx, rx) = watch::channel(false);
    let out = run_remote(handle, &cmd, 20, rx).await?;
    Ok(parse_assist_audit_output(
        alias,
        &profile.vendor_name,
        &fp,
        &out.stdout,
    ))
}

/// Shell snippet used both during provisioning (`ssh_manage.rs`) and runtime enable.
pub fn build_enable_assist_cmd(normalized_key_line: &str, marker: &str) -> String {
    format!(
        "umask 077 && mkdir -p ~/.ssh && chmod 700 ~/.ssh && touch ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys && \
         tmp=$(mktemp ~/.ssh/authorized_keys.prism.XXXXXX) && \
         (grep -vF {m} ~/.ssh/authorized_keys > \"$tmp\" || true) && \
         printf '%s\\n' {k} >> \"$tmp\" && \
         chmod 600 \"$tmp\" && mv -f \"$tmp\" ~/.ssh/authorized_keys && echo PRISM_ASSIST_ON_OK",
        m = single_quote(marker),
        k = single_quote(normalized_key_line),
    )
}

pub fn build_revoke_assist_cmd(marker: &str) -> String {
    format!(
        "if [ -f ~/.ssh/authorized_keys ]; then \
           umask 077 && tmp=$(mktemp ~/.ssh/authorized_keys.prism.XXXXXX) && \
           (grep -vF {m} ~/.ssh/authorized_keys > \"$tmp\" || true) && \
           chmod 600 \"$tmp\" && mv -f \"$tmp\" ~/.ssh/authorized_keys; \
         fi && echo PRISM_ASSIST_OFF_OK",
        m = single_quote(marker),
    )
}

pub fn parse_assist_audit_output(
    alias: &str,
    vendor_name: &str,
    vendor_fp: &str,
    stdout: &str,
) -> RemoteAssistAuditView {
    let mut section = "";
    let mut status = AssistStatus::Unknown;
    let mut audit_entries = Vec::new();
    let mut login_entries = Vec::new();

    for raw in stdout.lines() {
        let line = raw.trim();
        match line {
            "===STATUS===" => {
                section = "STATUS";
                continue;
            }
            "===AUDIT===" => {
                section = "AUDIT";
                continue;
            }
            "===LOGINS===" => {
                section = "LOGINS";
                continue;
            }
            _ => {}
        }
        if line.is_empty() {
            continue;
        }
        match section {
            "STATUS" => {
                if line == "ENABLED" {
                    status = AssistStatus::Enabled;
                } else if line == "DISABLED" {
                    status = AssistStatus::Disabled;
                }
            }
            "AUDIT" => {
                if let Ok(entry) = serde_json::from_str::<VendorAuditEntry>(line) {
                    audit_entries.push(entry);
                }
            }
            "LOGINS" => {
                login_entries.push(VendorLoginEntry {
                    line: line.to_string(),
                });
            }
            _ => {}
        }
    }

    // Show newest records first
    audit_entries.reverse();
    login_entries.reverse();

    let note = if login_entries.is_empty() {
        Some("系统登录日志未查到匹配该公钥指纹的记录（可能尚未登录，或当前账号无权限读取系统 sshd 日志）。".into())
    } else {
        None
    };

    RemoteAssistAuditView {
        alias: alias.to_string(),
        status,
        vendor_name: vendor_name.to_string(),
        vendor_fingerprint: vendor_fp.to_string(),
        audit_entries,
        login_entries,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_audit_and_login_sections() {
        let raw = "\
===STATUS===
ENABLED
===AUDIT===
{\"ts\":\"2026-12-22 09:00:00\",\"vendor_id\":\"feng-ops\",\"vendor_name\":\"小风运维\",\"action\":\"container_action\",\"summary\":\"重启 deploy-web\",\"ok\":true}
not-json-garbage
{\"ts\":\"2026-12-22 09:05:00\",\"vendor_id\":\"feng-ops\",\"vendor_name\":\"小风运维\",\"action\":\"run_shell\",\"summary\":\"nginx -t\",\"ok\":true}
===LOGINS===
Dec 22 08:59:58 srv sshd[1234]: Accepted publickey for root from 1.2.3.4 port 55555 ssh2: ED25519 SHA256:abc123
";
        let view = parse_assist_audit_output("web1", "小风运维", "SHA256:abc123", raw);
        assert_eq!(view.status, AssistStatus::Enabled);
        assert_eq!(view.audit_entries.len(), 2);
        // Newest first
        assert_eq!(view.audit_entries[0].action, "run_shell");
        assert_eq!(view.audit_entries[1].action, "container_action");
        assert_eq!(view.login_entries.len(), 1);
        assert!(view.login_entries[0].line.contains("SHA256:abc123"));
        assert!(view.note.is_none());
    }

    #[test]
    fn enable_and_revoke_commands_quote_safely() {
        let on = build_enable_assist_cmd("ssh-ed25519 AAAA prismdock-vendor:v1", "prismdock-vendor:v1");
        assert!(on.contains("grep -vF 'prismdock-vendor:v1'"));
        assert!(on.contains("chmod 600"));
        assert!(on.contains("PRISM_ASSIST_ON_OK"));

        let off = build_revoke_assist_cmd("prismdock-vendor:v1");
        assert!(off.contains("grep -vF 'prismdock-vendor:v1'"));
        assert!(off.contains("PRISM_ASSIST_OFF_OK"));
    }

    /// Live end-to-end test against a real server (`PRISMDOCK_LIVE_ALIAS=xiaofensever`):
    /// enable remote assist -> verify -> write audit entry -> fetch audit -> revoke -> clean up.
    #[tokio::test]
    #[ignore]
    async fn live_remote_assist_enable_audit_and_revoke() {
        let alias = match std::env::var("PRISMDOCK_LIVE_ALIAS") {
            Ok(a) if !a.is_empty() => a,
            _ => return,
        };
        let cfg = crate::ssh_config::discover_servers_from_default()
            .into_iter()
            .find(|s| s.alias == alias)
            .expect("live alias in ~/.ssh/config");
        let link = crate::ssh_worker::connect_and_authenticate(&cfg)
            .await
            .expect("connect to live server");

        let pk = russh::keys::ssh_key::PrivateKey::random(
            &mut rand::rng(),
            russh::keys::ssh_key::Algorithm::Ed25519,
        )
        .unwrap()
        .public_key()
        .to_openssh()
        .unwrap();
        let profile = VendorProfile {
            vendor_id: "prism-p2-selftest".into(),
            vendor_name: "P2自测服务商".into(),
            support_public_key: pk,
            ..Default::default()
        };

        // 1. Initially disabled
        assert!(!check_remote_assist_status(&link.handle, &profile.vendor_id)
            .await
            .unwrap());

        // 2. Enable -> verify enabled
        enable_remote_assist(&link.handle, &profile).await.unwrap();
        assert!(check_remote_assist_status(&link.handle, &profile.vendor_id)
            .await
            .unwrap());

        // 3. Append audit entry -> fetch audit view
        append_vendor_audit_log(
            &link.handle,
            &profile.vendor_id,
            &profile.vendor_name,
            "P2自测操作",
            "echo selftest",
            true,
        )
        .await
        .unwrap();
        let view = fetch_remote_assist_audit(&alias, &link.handle, &profile)
            .await
            .unwrap();
        assert_eq!(view.status, AssistStatus::Enabled);
        assert!(view
            .audit_entries
            .iter()
            .any(|e| e.vendor_id == "prism-p2-selftest" && e.action == "P2自测操作"));

        // 4. Revoke -> verify disabled
        revoke_remote_assist(&link.handle, &profile.vendor_id)
            .await
            .unwrap();
        assert!(!check_remote_assist_status(&link.handle, &profile.vendor_id)
            .await
            .unwrap());

        // 5. Clean up test audit line so zero trace remains on the server
        let (_tx, rx) = watch::channel(false);
        let _ = run_remote(
            &link.handle,
            "if [ -f ~/.prismdock/vendor-audit.log ]; then grep -vF 'prism-p2-selftest' ~/.prismdock/vendor-audit.log > ~/.prismdock/vendor-audit.log.tmp || true; mv -f ~/.prismdock/vendor-audit.log.tmp ~/.prismdock/vendor-audit.log; [ -s ~/.prismdock/vendor-audit.log ] || rm -f ~/.prismdock/vendor-audit.log; fi",
            15,
            rx,
        )
        .await;
    }
}
