//! Append-only JSONL audit log of every agent tool call (redacted).

use crate::agent::config::config_dir;
use crate::agent::exec::truncate_middle;
use crate::agent::redact::redact_secrets;
use serde::Serialize;
use std::io::Write;

#[derive(Debug, Clone, Serialize)]
pub struct AuditRecord {
    pub ts: String,
    pub alias: Option<String>,
    pub tool: String,
    pub args: String,
    /// `auto` | `approved` | `denied` | `cancelled` | `error`
    pub decision: String,
    pub exit_code: Option<u32>,
    pub summary: String,
}

impl AuditRecord {
    pub fn new(
        alias: Option<&str>,
        tool: &str,
        args: &serde_json::Value,
        decision: &str,
        exit_code: Option<u32>,
        summary: &str,
    ) -> Self {
        Self {
            ts: chrono::Local::now().to_rfc3339(),
            alias: alias.map(|s| s.to_string()),
            tool: tool.to_string(),
            args: redact_secrets(&args.to_string()),
            decision: decision.to_string(),
            exit_code,
            summary: truncate_middle(&redact_secrets(summary), 2000),
        }
    }

    pub fn to_line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

pub fn append_audit(rec: &AuditRecord) {
    let Some(dir) = config_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("agent_audit.jsonl"))
    {
        let _ = writeln!(f, "{}", rec.to_line());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_record_is_redacted_single_line() {
        let rec = AuditRecord::new(
            Some("web"),
            "run_shell",
            &serde_json::json!({"command": "echo DB_PASSWORD=abc"}),
            "approved",
            Some(0),
            "line1\nTOKEN=xyz\n",
        );
        let line = rec.to_line();
        assert!(!line.contains('\n'));
        assert!(!line.contains("abc") && !line.contains("xyz"));
        assert!(line.contains("\"decision\":\"approved\""));
    }
}
