use crate::model::ServerConfig;
use ssh2_config::{ParseRule, SshConfig};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

pub fn user_home_dir() -> PathBuf {
    dirs::home_dir()
        .or_else(|| std::env::var("HOME").ok().map(PathBuf::from))
        .or_else(|| std::env::var("USERPROFILE").ok().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Discover paired SSH servers from `~/.ssh/config` (Linux/macOS/Windows `%USERPROFILE%\.ssh\config`).
/// Automatically filters out code-hosting entries (GitHub/GitLab/Gitee `User git`).
pub fn discover_servers_from_default() -> Vec<ServerConfig> {
    let home = user_home_dir();
    let config_path = home.join(".ssh").join("config");
    discover_servers_from_path(&config_path, &home)
}

pub fn discover_servers_from_path(config_path: &Path, home_dir: &Path) -> Vec<ServerConfig> {
    let content = match std::fs::read_to_string(config_path) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("无法读取 SSH 配置文件 {:?}: {}", config_path, e);
            return Vec::new();
        }
    };

    discover_servers_from_str(&content, Some(config_path), home_dir)
}

pub fn discover_servers_from_str(
    content: &str,
    config_path: Option<&Path>,
    home_dir: &Path,
) -> Vec<ServerConfig> {
    // 1. Pre-scan Host blocks in order, capturing human-readable comment notes right above `Host ...`
    let raw_blocks = scan_host_blocks(content);

    // 2. Parse with `ssh2-config` for OpenSSH-compliant inheritance (`Host *` defaults, first-match-wins)
    let parsed_cfg = config_path.and_then(|p| {
        let file = File::open(p).ok()?;
        let mut reader = BufReader::new(file);
        SshConfig::default()
            .parse(&mut reader, ParseRule::ALLOW_UNKNOWN_FIELDS)
            .ok()
    });

    let current_user = std::env::var("USER").unwrap_or_else(|_| "root".to_string());
    let mut results = Vec::new();

    for block in raw_blocks {
        for alias in &block.aliases {
            // Skip wildcard patterns
            if alias.contains('*') || alias.contains('?') || alias.starts_with('!') {
                continue;
            }

            let mut hostname = block.hostname.clone().unwrap_or_else(|| alias.clone());
            let mut port = block.port.unwrap_or(22);
            let mut user = block.user.clone().unwrap_or_else(|| current_user.clone());
            let mut identity_files: Vec<PathBuf> = block
                .identity_files
                .iter()
                .map(|s| expand_tilde(s, home_dir))
                .collect();
            let mut identities_only = block.identities_only.unwrap_or(false);

            if let Some(ref cfg) = parsed_cfg {
                let params = cfg.query(alias);
                if let Some(h) = params.host_name {
                    hostname = h;
                }
                if let Some(p) = params.port {
                    port = p;
                }
                if let Some(u) = params.user {
                    user = u;
                }
                if let Some(files) = params.identity_file {
                    if !files.is_empty() {
                        identity_files = files
                            .into_iter()
                            .map(|pb| expand_pathbuf_tilde(pb, home_dir))
                            .collect();
                    }
                }
                if let Some(io) = params.identities_only {
                    identities_only = io;
                }
            }

            if is_code_hosting_host(alias, &hostname, &user) {
                continue;
            }

            results.push(ServerConfig {
                alias: alias.clone(),
                hostname,
                port,
                user,
                identity_files,
                identities_only,
                comment_note: block.comment_note.clone(),
            });
        }
    }

    results
}

fn is_code_hosting_host(alias: &str, hostname: &str, user: &str) -> bool {
    let h = hostname.to_ascii_lowercase();
    let a = alias.to_ascii_lowercase();
    let code_domains = [
        "github.com",
        "gitlab.com",
        "gitee.com",
        "bitbucket.org",
        "codeberg.org",
        "sr.ht",
        "dev.azure.com",
    ];
    if code_domains.iter().any(|d| h == *d || h.ends_with(&format!(".{}", d))) {
        return true;
    }
    if user.eq_ignore_ascii_case("git")
        && (a.contains("github") || a.contains("gitlab") || a.contains("gitee"))
    {
        return true;
    }
    false
}

fn expand_tilde(raw: &str, home_dir: &Path) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    if let Some(rest) = trimmed.strip_prefix("~/") {
        home_dir.join(rest)
    } else if trimmed == "~" {
        home_dir.to_path_buf()
    } else {
        PathBuf::from(trimmed)
    }
}

fn expand_pathbuf_tilde(pb: PathBuf, home_dir: &Path) -> PathBuf {
    if let Some(s) = pb.to_str() {
        expand_tilde(s, home_dir)
    } else {
        pb
    }
}

#[derive(Debug, Default)]
struct RawHostBlock {
    aliases: Vec<String>,
    hostname: Option<String>,
    port: Option<u16>,
    user: Option<String>,
    identity_files: Vec<String>,
    identities_only: Option<bool>,
    comment_note: Option<String>,
}

fn clean_comment_line(raw: &str) -> String {
    let stripped = raw.trim().trim_start_matches('#').trim();
    // Remove decorative box-drawing lines like `── ... ──────`
    let cleaned = stripped
        .trim_matches(|c: char| c == '─' || c == '-' || c == '=' || c.is_whitespace())
        .trim();
    cleaned.to_string()
}

fn scan_host_blocks(content: &str) -> Vec<RawHostBlock> {
    let mut blocks: Vec<RawHostBlock> = Vec::new();
    let mut pending_comments: Vec<String> = Vec::new();
    let mut seen_first_host = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            // Blank line resets file-header comments before the first Host block,
            // or separates unrelated section comments.
            if !seen_first_host {
                pending_comments.clear();
            }
            continue;
        }

        if line.starts_with('#') {
            let cleaned = clean_comment_line(line);
            if !cleaned.is_empty() {
                pending_comments.push(cleaned);
            }
            continue;
        }

        // Split directive key and value (OpenSSH allows whitespace or `=`)
        let (key, val) = match split_directive(line) {
            Some(kv) => kv,
            None => continue,
        };

        if key.eq_ignore_ascii_case("Host") {
            seen_first_host = true;
            let aliases: Vec<String> = val
                .split_whitespace()
                .map(|s| s.trim_matches('"').to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let note = pending_comments.last().cloned();
            pending_comments.clear();

            blocks.push(RawHostBlock {
                aliases,
                comment_note: note,
                ..Default::default()
            });
        } else {
            pending_comments.clear();
            if let Some(curr) = blocks.last_mut() {
                match key.to_ascii_lowercase().as_str() {
                    "hostname" => curr.hostname = Some(val.trim_matches('"').to_string()),
                    "port" => curr.port = val.parse::<u16>().ok(),
                    "user" => curr.user = Some(val.trim_matches('"').to_string()),
                    "identityfile" => curr.identity_files.push(val.to_string()),
                    "identitiesonly" => {
                        curr.identities_only = Some(val.eq_ignore_ascii_case("yes"));
                    }
                    _ => {}
                }
            }
        }
    }

    blocks
}

fn split_directive(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let mut split_idx = None;
    for (idx, ch) in line.char_indices() {
        if ch.is_whitespace() || ch == '=' {
            split_idx = Some(idx);
            break;
        }
    }
    let idx = split_idx?;
    let key = line[..idx].trim();
    let rest = line[idx..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
    if key.is_empty() || rest.is_empty() {
        None
    } else {
        Some((key, rest.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_real_world_ssh_config() {
        let sample = r#"
# ── 由 Windows 迁移而来 ─────────────────────
# 说明：权限必须是 600

Host ssh.github.com
    HostName ssh.github.com
    Port 443
    User git

Host github-work
    HostName github.com
    User git
    IdentityFile ~/.ssh/id_ed25519_company

# ── 生产服务器 root@203.0.113.10 ──────────────────────
Host prod-10
    HostName 203.0.113.10
    Port 22
    User root
    IdentityFile ~/.ssh/id_ed25519_prod_10
    IdentitiesOnly yes

# ── 新服务器 203.0.113.20（2026-11-19 添加）──────────
Host app-20
    HostName 203.0.113.20
    User root
    IdentityFile ~/.ssh/id_ed25519_app_20
"#;
        let servers = discover_servers_from_str(sample, None, Path::new("/home/demo"));
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].alias, "prod-10");
        assert_eq!(servers[0].hostname, "203.0.113.10");
        assert_eq!(
            servers[0].comment_note.as_deref(),
            Some("生产服务器 root@203.0.113.10")
        );
        assert_eq!(
            servers[0].identity_files,
            vec![PathBuf::from("/home/demo/.ssh/id_ed25519_prod_10")]
        );
        assert_eq!(servers[1].alias, "app-20");
        assert_eq!(servers[1].port, 22);
    }
}
