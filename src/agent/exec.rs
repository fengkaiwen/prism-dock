//! Remote command execution over an existing authenticated russh session.
//!
//! Every command runs in a fresh exec channel (no PTY). When the remote has GNU/busybox
//! `timeout`, the command is wrapped so that the remote process group is guaranteed to be
//! terminated on timeout, and can be killed by PGID on user cancellation.

use russh::client::{Handle, Handler};
use russh::ChannelMsg;
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub const MODEL_OUTPUT_LIMIT: usize = 16 * 1024;
const CAPTURE_LIMIT: usize = 1024 * 1024;
const PGID_MARKER: &str = "__PD_PGID__";
const NOWRAP_MARKER: &str = "__PD_NOWRAP__";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marker {
    Pgid(u32),
    NoWrap,
    None,
}

pub fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r#"'"'"'"#))
}

/// Single-line POSIX wrapper. `$$` is the login shell's PID; `exec timeout` keeps that PID and
/// `timeout` moves itself into a new process group whose PGID equals it, so `kill -- -$$` reaches
/// the whole command tree.
pub fn wrap_command(cmd: &str, timeout_secs: u64) -> String {
    let q = shell_single_quote(cmd);
    format!(
        "if command -v timeout >/dev/null 2>&1; then echo {PGID_MARKER}$$; exec timeout -k 5 {t} sh -c {q}; else echo {NOWRAP_MARKER}; exec sh -c {q}; fi",
        t = timeout_secs
    )
}

pub fn parse_marker_line(line: &str) -> Marker {
    if line == NOWRAP_MARKER {
        return Marker::NoWrap;
    }
    match line.strip_prefix(PGID_MARKER).map(|r| r.parse::<u32>()) {
        Some(Ok(p)) if p > 1 => Marker::Pgid(p),
        _ => Marker::None,
    }
}

/// Keep the head and tail of `s` within `max_bytes`, cutting on char boundaries.
pub fn truncate_middle(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let half = max_bytes / 2;
    let mut head_end = half;
    while !s.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = s.len() - half;
    while !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!(
        "{}\n…[已截断 {} 字节]…\n{}",
        &s[..head_end],
        tail_start - head_end,
        &s[tail_start..]
    )
}

#[derive(Debug, Clone, Default)]
pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<u32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub wrapped: bool,
}

impl ExecOutput {
    /// Compact, size-bounded rendering for the model (caller applies redaction).
    pub fn to_model_text(&self) -> String {
        let mut head = match self.exit_code {
            Some(c) => format!("退出码: {}", c),
            None => "退出码: 未知".to_string(),
        };
        if self.timed_out {
            head.push_str(" · 已超时并终止");
        }
        if self.cancelled {
            head.push_str(" · 用户已取消");
        }
        if (self.timed_out || self.cancelled) && !self.wrapped {
            head.push_str(" · 远端缺少 timeout，远端进程可能仍在运行");
        }
        let half = MODEL_OUTPUT_LIMIT / 2;
        let mut out = head;
        out.push_str("\n[stdout]\n");
        out.push_str(&truncate_middle(self.stdout.trim_end(), half));
        if !self.stderr.trim().is_empty() {
            out.push_str("\n[stderr]\n");
            out.push_str(&truncate_middle(self.stderr.trim_end(), half));
        }
        out
    }
}

/// Run `cmd` on the remote host. `cancel` flipping to `true` aborts and kills the remote group.
pub async fn run_remote<H: Handler>(
    handle: &Handle<H>,
    cmd: &str,
    timeout_secs: u64,
    mut cancel: watch::Receiver<bool>,
) -> Result<ExecOutput, String> {
    let timeout_secs = timeout_secs.clamp(1, 300);
    let mut channel = handle
        .channel_open_session()
        .await
        .map_err(|e| format!("打开 SSH 执行通道失败: {}", e))?;
    channel
        .exec(true, wrap_command(cmd, timeout_secs))
        .await
        .map_err(|e| format!("远端执行失败: {}", e))?;

    let started = Instant::now();
    let hard_deadline = Duration::from_secs(timeout_secs + 15);
    let mut out = ExecOutput::default();
    let mut stdout_raw: Vec<u8> = Vec::new();
    let mut stderr_raw: Vec<u8> = Vec::new();
    let mut marker_done = false;
    let mut pgid: Option<u32> = None;

    loop {
        let remaining = hard_deadline.saturating_sub(started.elapsed());
        tokio::select! {
            msg = channel.wait() => {
                match msg {
                    Some(ChannelMsg::Data { data }) => {
                        if stdout_raw.len() < CAPTURE_LIMIT {
                            stdout_raw.extend_from_slice(&data);
                        }
                        if !marker_done {
                            if let Some(pos) = stdout_raw.iter().position(|b| *b == b'\n') {
                                let first = String::from_utf8_lossy(&stdout_raw[..pos]).to_string();
                                match parse_marker_line(first.trim()) {
                                    Marker::Pgid(p) => { pgid = Some(p); out.wrapped = true; stdout_raw.drain(..=pos); }
                                    Marker::NoWrap => { stdout_raw.drain(..=pos); }
                                    Marker::None => {}
                                }
                                marker_done = true;
                            }
                        }
                    }
                    Some(ChannelMsg::ExtendedData { data, .. }) => {
                        if stderr_raw.len() < CAPTURE_LIMIT {
                            stderr_raw.extend_from_slice(&data);
                        }
                    }
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        out.exit_code = Some(exit_status);
                    }
                    Some(ChannelMsg::Close) | None => break,
                    Some(_) => {}
                }
            }
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    out.cancelled = true;
                    kill_remote_group(handle, pgid).await;
                    let _ = channel.close().await;
                    break;
                }
            }
            _ = tokio::time::sleep(remaining) => {
                out.timed_out = true;
                kill_remote_group(handle, pgid).await;
                let _ = channel.close().await;
                break;
            }
        }
    }

    if out.wrapped
        && matches!(out.exit_code, Some(124) | Some(137))
        && started.elapsed() >= Duration::from_secs(timeout_secs)
    {
        out.timed_out = true;
    }
    out.stdout = String::from_utf8_lossy(&stdout_raw).to_string();
    out.stderr = String::from_utf8_lossy(&stderr_raw).to_string();
    Ok(out)
}

async fn kill_remote_group<H: Handler>(handle: &Handle<H>, pgid: Option<u32>) {
    let Some(pgid) = pgid else { return };
    if let Ok(ch) = handle.channel_open_session().await {
        let _ = ch
            .exec(
                true,
                format!(
                    "kill -TERM -{p} 2>/dev/null; sleep 2; kill -KILL -{p} 2>/dev/null; true",
                    p = pgid
                ),
            )
            .await;
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            let mut ch = ch;
            while ch.wait().await.is_some() {}
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_command_escapes_single_quotes() {
        assert_eq!(shell_single_quote("a'b"), r#"'a'"'"'b'"#);
        let w = wrap_command("echo 'a'", 60);
        assert!(w.contains(r#"'echo '"'"'a'"'"''"#), "{w}");
        assert!(w.contains("timeout -k 5 60 sh -c"), "{w}");
        assert!(w.contains(PGID_MARKER) && w.contains(NOWRAP_MARKER));
        assert!(!w.contains('\n'));
    }

    #[test]
    fn truncate_middle_keeps_head_tail_utf8() {
        let s = "中文".repeat(5000);
        let t = truncate_middle(&s, 1000);
        assert!(t.len() <= 1000 + 80, "len {}", t.len());
        assert!(t.starts_with("中文") && t.ends_with("中文"));
        assert!(t.contains("已截断"));
        assert_eq!(truncate_middle("short", 1000), "short");
    }

    #[test]
    fn parse_marker_line_variants() {
        assert_eq!(parse_marker_line("__PD_PGID__1234"), Marker::Pgid(1234));
        assert_eq!(parse_marker_line("__PD_NOWRAP__"), Marker::NoWrap);
        assert_eq!(parse_marker_line("hello"), Marker::None);
        assert_eq!(parse_marker_line("__PD_PGID__abc"), Marker::None);
    }

    #[test]
    fn model_text_mentions_timeout_and_unwrapped() {
        let o = ExecOutput {
            stdout: "ok\n".into(),
            stderr: String::new(),
            exit_code: None,
            timed_out: true,
            cancelled: false,
            wrapped: false,
        };
        let t = o.to_model_text();
        assert!(t.contains("已超时") && t.contains("可能仍在运行"));
    }
}
