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
const PGID_MARKER: &str = "__PD_PGID_";
const NOWRAP_MARKER: &str = "__PD_NOWRAP_";
/// Give up looking for the marker after this much stdout (e.g. noisy shell rc files).
const MARKER_SCAN_LIMIT: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marker {
    Pgid(u32),
    NoWrap,
    None,
}

pub fn new_nonce() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("{:x}{:x}", nanos, COUNTER.fetch_add(1, Ordering::Relaxed))
}

pub fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r#"'"'"'"#))
}

/// Single-line wrapper, run through `exec sh -c` so non-POSIX login shells (fish/csh) work.
/// Inside, `$$` is that `sh`'s PID; `exec timeout` keeps it and `timeout` moves itself into a
/// new process group whose PGID equals it, so `kill -- -$$` reaches the whole command tree.
pub fn wrap_command(cmd: &str, timeout_secs: u64, nonce: &str) -> String {
    let q = shell_single_quote(cmd);
    let inner = format!(
        "if command -v timeout >/dev/null 2>&1; then echo {PGID_MARKER}{nonce}__$$; exec timeout -k 5 {t} sh -c {q}; else echo {NOWRAP_MARKER}{nonce}__; exec sh -c {q}; fi",
        t = timeout_secs
    );
    format!("exec sh -c {}", shell_single_quote(&inner))
}

pub fn parse_marker_line(line: &str, nonce: &str) -> Marker {
    let line = line.trim();
    if line == format!("{NOWRAP_MARKER}{nonce}__") {
        return Marker::NoWrap;
    }
    let prefix = format!("{PGID_MARKER}{nonce}__");
    match line.strip_prefix(&prefix).map(|r| r.parse::<u32>()) {
        Some(Ok(p)) if p > 1 => Marker::Pgid(p),
        _ => Marker::None,
    }
}

/// Look for the marker line in buffered stdout. Lines before it (shell rc noise) are dropped.
/// Returns `None` while still waiting for more data.
pub fn extract_marker(buf: &mut Vec<u8>, nonce: &str) -> Option<Marker> {
    let mut start = 0;
    while let Some(rel) = buf[start..].iter().position(|b| *b == b'\n') {
        let end = start + rel;
        let line = String::from_utf8_lossy(&buf[start..end]).to_string();
        let m = parse_marker_line(&line, nonce);
        if m != Marker::None {
            buf.drain(..=end);
            return Some(m);
        }
        start = end + 1;
    }
    if buf.len() > MARKER_SCAN_LIMIT {
        return Some(Marker::None);
    }
    None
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
    /// Human/model readable rendering (caller applies redaction). `per_stream_limit` bounds
    /// stdout and stderr separately (head + tail kept); `None` keeps everything captured.
    pub fn to_text(&self, per_stream_limit: Option<usize>) -> String {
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
            head.push_str(" · 未能获取远端进程组（缺少 timeout 或未识别标记），远端进程可能仍在运行");
        }
        let clip = |s: &str| match per_stream_limit {
            Some(l) => truncate_middle(s, l),
            None => s.to_string(),
        };
        let mut out = head;
        out.push_str("\n[stdout]\n");
        out.push_str(&clip(self.stdout.trim_end()));
        if !self.stderr.trim().is_empty() {
            out.push_str("\n[stderr]\n");
            out.push_str(&clip(self.stderr.trim_end()));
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
    let nonce = new_nonce();
    channel
        .exec(true, wrap_command(cmd, timeout_secs, &nonce))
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
                            match extract_marker(&mut stdout_raw, &nonce) {
                                Some(Marker::Pgid(p)) => { pgid = Some(p); out.wrapped = true; marker_done = true; }
                                Some(_) => marker_done = true,
                                None => {}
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

    /// Minimal POSIX unquoting for the `'..'"'"'..'` shapes `shell_single_quote` produces.
    fn unquote(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            match c {
                '\'' => {
                    for d in chars.by_ref() {
                        if d == '\'' {
                            break;
                        }
                        out.push(d);
                    }
                }
                '"' => {
                    for d in chars.by_ref() {
                        if d == '"' {
                            break;
                        }
                        out.push(d);
                    }
                }
                other => out.push(other),
            }
        }
        out
    }

    #[test]
    fn wrap_command_escapes_single_quotes() {
        assert_eq!(shell_single_quote("a'b"), r#"'a'"'"'b'"#);
        let cmd = "echo 'a' \"b\"\nls";
        let w = wrap_command(cmd, 60, "n1");
        let arg = w.strip_prefix("exec sh -c ").expect("outer exec sh -c");
        let inner = unquote(arg);
        assert!(inner.starts_with("if command -v timeout"), "{inner}");
        assert!(inner.contains(&format!("timeout -k 5 60 sh -c {}", shell_single_quote(cmd))), "{inner}");
        assert!(inner.contains("__PD_PGID_n1__$$") && inner.contains("__PD_NOWRAP_n1__"));
        // The innermost argument round-trips to the exact original command.
        assert!(unquote(&shell_single_quote(cmd)) == cmd);
        assert_ne!(new_nonce(), new_nonce());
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
        assert_eq!(parse_marker_line("__PD_PGID_n1__1234", "n1"), Marker::Pgid(1234));
        assert_eq!(parse_marker_line("__PD_NOWRAP_n1__", "n1"), Marker::NoWrap);
        assert_eq!(parse_marker_line("__PD_PGID_other__1234", "n1"), Marker::None);
        assert_eq!(parse_marker_line("hello", "n1"), Marker::None);
        assert_eq!(parse_marker_line("__PD_PGID_n1__abc", "n1"), Marker::None);
    }

    #[test]
    fn extract_marker_skips_rc_noise() {
        let mut buf = b"Welcome to bashrc!\nnvm loaded\n__PD_PGID_n1__777\nreal output\n".to_vec();
        assert_eq!(extract_marker(&mut buf, "n1"), Some(Marker::Pgid(777)));
        assert_eq!(buf, b"real output\n");
        let mut partial = b"noise\n__PD_PGI".to_vec();
        assert_eq!(extract_marker(&mut partial, "n1"), None);
        let mut huge = vec![b'x'; MARKER_SCAN_LIMIT + 10];
        assert_eq!(extract_marker(&mut huge, "n1"), Some(Marker::None));
        assert_eq!(huge.len(), MARKER_SCAN_LIMIT + 10, "output kept when no marker");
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
        let t = o.to_text(Some(1000));
        assert!(t.contains("已超时") && t.contains("可能仍在运行"));
        let big = ExecOutput { stdout: "y".repeat(50_000), ..Default::default() };
        assert!(big.to_text(None).len() > 50_000, "full text for UI");
        assert!(big.to_text(Some(1000)).len() < 2_000);
    }
}
