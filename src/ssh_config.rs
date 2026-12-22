use crate::model::{ServerConfig, SshHop, SshRoute};
use ssh2_config::{ParseRule, SshConfig};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Maximum nested `ProxyJump` depth (guards against misconfigured cycles).
const MAX_JUMP_DEPTH: usize = 8;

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

    discover_servers_from_str(&content, home_dir)
}

/// Builds one node per `Host` block (first concrete alias wins) with all its candidate routes:
/// - `ProxyJump` chains (multi-hop `a,b`, `user@host:port`, nested jump-host configs) are resolved
///   into [`SshRoute::jumps`];
/// - a block whose `HostKeyAlias` names another block's alias is merged into that block as a
///   fallback route instead of being shown as a separate node.
pub fn discover_servers_from_str(content: &str, home_dir: &Path) -> Vec<ServerConfig> {
    // 1. Pre-scan Host blocks in order, capturing human-readable comment notes right above `Host ...`
    let raw_blocks = scan_host_blocks(content);

    // 2. Parse with `ssh2-config` for OpenSSH-compliant inheritance (`Host *` defaults, first-match-wins)
    let parsed_cfg = SshConfig::default()
        .parse(&mut content.as_bytes(), ParseRule::ALLOW_UNKNOWN_FIELDS)
        .map_err(|e| tracing::warn!("ssh2-config 解析失败，退化为简单解析: {}", e))
        .ok();

    let resolver = HostResolver {
        parsed: parsed_cfg,
        blocks: &raw_blocks,
        current_user: std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "root".to_string()),
        home_dir,
    };

    // 3. One candidate per block: its first concrete alias + resolved route.
    struct Candidate {
        alias: String,
        route: SshRoute,
    }
    let candidates: Vec<Option<Candidate>> = raw_blocks
        .iter()
        .map(|block| {
            let alias = block.primary_alias()?;
            let route = resolver.route(alias);
            if is_code_hosting_host(alias, &route.target.hostname, &route.target.user) {
                return None;
            }
            Some(Candidate {
                alias: alias.to_string(),
                route,
            })
        })
        .collect();

    // 4. `HostKeyAlias` merge: child block -> parent block index.
    let mut alias_to_block: HashMap<&str, usize> = HashMap::new();
    for (idx, block) in raw_blocks.iter().enumerate() {
        for a in block.concrete_aliases() {
            alias_to_block.entry(a).or_insert(idx);
        }
    }
    let parent: Vec<Option<usize>> = raw_blocks
        .iter()
        .enumerate()
        .map(|(idx, block)| {
            let target = block.host_key_alias.as_deref()?;
            let &p = alias_to_block.get(target)?;
            (p != idx && candidates[p].is_some()).then_some(p)
        })
        .collect();
    let root_of = |start: usize| -> usize {
        let mut cur = start;
        for _ in 0..raw_blocks.len() {
            match parent[cur] {
                Some(p) if p == start => return start, // cycle: keep standalone
                Some(p) => cur = p,
                None => return cur,
            }
        }
        start
    };

    let mut results: Vec<ServerConfig> = Vec::new();
    let mut root_to_result: HashMap<usize, usize> = HashMap::new();
    let roots: Vec<usize> = (0..raw_blocks.len()).map(root_of).collect();

    for (idx, cand) in candidates.iter().enumerate() {
        let Some(cand) = cand else { continue };
        if roots[idx] != idx {
            continue;
        }
        let t = &cand.route.target;
        root_to_result.insert(idx, results.len());
        results.push(ServerConfig {
            alias: cand.alias.clone(),
            hostname: t.hostname.clone(),
            port: t.port,
            user: t.user.clone(),
            identity_files: t.identity_files.clone(),
            identities_only: t.identities_only,
            comment_note: raw_blocks[idx].comment_note.clone(),
            routes: vec![cand.route.clone()],
        });
    }

    // 5. Attach fallback routes in config-file order.
    for (idx, cand) in candidates.iter().enumerate() {
        let Some(cand) = cand else { continue };
        let root = roots[idx];
        if root == idx {
            continue;
        }
        if let Some(&ri) = root_to_result.get(&root) {
            let node = &mut results[ri];
            if !node.routes.contains(&cand.route) {
                tracing::info!(
                    "Host `{}` 通过 HostKeyAlias 合并为节点 `{}` 的备用线路 ({})",
                    cand.alias,
                    node.alias,
                    cand.route.label()
                );
                node.routes.push(cand.route.clone());
            }
        }
    }

    results
}

/// Resolves the connection parameters OpenSSH would use for a given host name.
struct HostResolver<'a> {
    parsed: Option<SshConfig>,
    blocks: &'a [RawHostBlock],
    current_user: String,
    home_dir: &'a Path,
}

impl HostResolver<'_> {
    /// Returns the hop parameters for `name` plus its own `ProxyJump` list (if any).
    fn hop(&self, name: &str) -> (SshHop, Option<Vec<String>>) {
        let block = self
            .blocks
            .iter()
            .find(|b| b.aliases.iter().any(|a| a == name));

        let mut hop = SshHop {
            alias: name.to_string(),
            hostname: block
                .and_then(|b| b.hostname.clone())
                .unwrap_or_else(|| name.to_string()),
            port: block.and_then(|b| b.port).unwrap_or(22),
            user: block
                .and_then(|b| b.user.clone())
                .unwrap_or_else(|| self.current_user.clone()),
            identity_files: block
                .map(|b| {
                    b.identity_files
                        .iter()
                        .map(|s| expand_tilde(s, self.home_dir))
                        .collect()
                })
                .unwrap_or_default(),
            identities_only: block.and_then(|b| b.identities_only).unwrap_or(false),
            host_key_alias: block.and_then(|b| b.host_key_alias.clone()),
        };
        let mut proxy_jump = block.and_then(|b| b.proxy_jump.clone());

        if let Some(ref cfg) = self.parsed {
            let params = cfg.query(name);
            if let Some(h) = params.host_name {
                hop.hostname = h;
            }
            if let Some(p) = params.port {
                hop.port = p;
            }
            if let Some(u) = params.user {
                hop.user = u;
            }
            if let Some(files) = params.identity_file {
                if !files.is_empty() {
                    hop.identity_files = files
                        .into_iter()
                        .map(|pb| expand_pathbuf_tilde(pb, self.home_dir))
                        .collect();
                }
            }
            if let Some(io) = params.identities_only {
                hop.identities_only = io;
            }
            if let Some(hka) = params.host_key_alias {
                hop.host_key_alias = Some(hka);
            }
            if params.proxy_jump.is_some() {
                proxy_jump = params.proxy_jump;
            }
        }
        (hop, proxy_jump)
    }

    fn route(&self, alias: &str) -> SshRoute {
        let (target, proxy_jump) = self.hop(alias);
        let mut visiting = vec![alias.to_string()];
        let jumps = self.resolve_jumps(proxy_jump, &mut visiting, 0);
        let relay_socket = self
            .blocks
            .iter()
            .find(|b| b.aliases.iter().any(|a| a == alias))
            .and_then(|b| b.relay_socket.clone());
        SshRoute {
            target,
            jumps,
            relay_socket,
        }
    }

    /// Expands a `ProxyJump a,b,...` list into the ordered hop chain. Per OpenSSH semantics only the
    /// first entry's own `ProxyJump` applies (later entries are reached through the previous one).
    fn resolve_jumps(
        &self,
        spec: Option<Vec<String>>,
        visiting: &mut Vec<String>,
        depth: usize,
    ) -> Vec<SshHop> {
        let Some(list) = spec else {
            return Vec::new();
        };
        let entries: Vec<&str> = list
            .iter()
            .flat_map(|s| s.split(','))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if entries.iter().any(|e| e.eq_ignore_ascii_case("none")) {
            return Vec::new();
        }

        let mut out = Vec::new();
        for (i, raw) in entries.iter().enumerate() {
            let Some((user_override, host, port_override)) = parse_jump_spec(raw) else {
                tracing::warn!("无法解析 ProxyJump 条目: {}", raw);
                continue;
            };
            if depth >= MAX_JUMP_DEPTH || visiting.iter().any(|v| v == &host) {
                tracing::warn!("ProxyJump 链存在循环或嵌套过深，已忽略: {}", raw);
                continue;
            }
            let (mut hop, nested) = self.hop(&host);
            if let Some(u) = user_override {
                hop.user = u;
            }
            if let Some(p) = port_override {
                hop.port = p;
            }
            if i == 0 {
                visiting.push(host.clone());
                out.extend(self.resolve_jumps(nested, visiting, depth + 1));
                visiting.pop();
            }
            out.push(hop);
        }
        out
    }
}

/// Parses a `ProxyJump` entry: `[ssh://][user@]host[:port]` (IPv6 as `[addr]:port`).
fn parse_jump_spec(raw: &str) -> Option<(Option<String>, String, Option<u16>)> {
    let raw = raw.trim();
    let raw = raw.strip_prefix("ssh://").unwrap_or(raw);
    let (user, rest) = match raw.rsplit_once('@') {
        Some((u, r)) if !u.is_empty() => (Some(u.to_string()), r),
        Some((_, r)) => (None, r),
        None => (None, raw),
    };
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        let (h, tail) = inner.split_once(']')?;
        (h, tail.strip_prefix(':').and_then(|p| p.parse().ok()))
    } else if rest.matches(':').count() == 1 {
        let (h, p) = rest.split_once(':')?;
        (h, Some(p.parse().ok()?))
    } else {
        (rest, None)
    };
    if host.is_empty() {
        return None;
    }
    Some((user, host.to_string(), port))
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
    // `ssh2-config` already expands `~` to the process home; rebase it onto `home_dir`.
    if let Some(real_home) = dirs::home_dir() {
        if real_home != home_dir {
            if let Ok(rest) = pb.strip_prefix(&real_home) {
                return home_dir.join(rest);
            }
        }
    }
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
    host_key_alias: Option<String>,
    proxy_jump: Option<Vec<String>>,
    relay_socket: Option<String>,
    comment_note: Option<String>,
}

impl RawHostBlock {
    fn concrete_aliases(&self) -> impl Iterator<Item = &str> {
        self.aliases
            .iter()
            .map(String::as_str)
            .filter(|a| !(a.contains('*') || a.contains('?') || a.starts_with('!')))
    }

    /// First non-wildcard alias; a `Host a b c` block is shown as a single node `a`.
    fn primary_alias(&self) -> Option<&str> {
        self.concrete_aliases().next()
    }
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
    let mut pending_relay_socket: Option<String> = None;
    let mut seen_first_host = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            // Blank line resets file-header comments before the first Host block,
            // or separates unrelated section comments.
            if !seen_first_host {
                pending_comments.clear();
            }
            pending_relay_socket = None;
            continue;
        }

        if line.starts_with('#') {
            let stripped = line.trim_start_matches('#').trim();
            if let Some(rest) = stripped.strip_prefix("prism-relay-socket:") {
                let sock = rest.trim();
                if !sock.is_empty() {
                    pending_relay_socket = Some(sock.to_string());
                }
                continue;
            }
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
            let relay_socket = pending_relay_socket.take();

            blocks.push(RawHostBlock {
                aliases,
                relay_socket,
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
                    "hostkeyalias" => {
                        curr.host_key_alias = Some(val.trim_matches('"').to_string());
                    }
                    "proxyjump" => {
                        curr.proxy_jump = Some(
                            val.trim_matches('"')
                                .split(',')
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect(),
                        );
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
        let servers = discover_servers_from_str(sample, Path::new("/home/demo"));
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].alias, "prod-10");
        assert_eq!(servers[0].hostname, "203.0.113.10");
        assert_eq!(servers[0].routes.len(), 1);
        assert!(servers[0].routes[0].is_direct());
        assert!(!servers[0].shows_route());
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

    const HOME_LAB_SAMPLE: &str = r#"
Host server-145
    HostName 47.122.105.145
    User root
    IdentityFile ~/.ssh/id_jump
    IdentitiesOnly yes

# ── xiaofensever (LAN) ──
Host xiaofensever server-172
    HostName 192.168.31.172
    User xiaofeng
    IdentityFile ~/.ssh/id_home
    IdentitiesOnly yes

# ── xiaofensever 外网入口 ──
Host xiaofensever-remote xiaofensever-ext
    HostName 127.0.0.1
    Port 18022
    User xiaofeng
    IdentityFile ~/.ssh/id_home
    IdentitiesOnly yes
    ProxyJump server-145
    HostKeyAlias xiaofensever
"#;

    #[test]
    fn test_proxy_jump_and_host_key_alias_merge() {
        let servers = discover_servers_from_str(HOME_LAB_SAMPLE, Path::new("/home/demo"));
        let aliases: Vec<&str> = servers.iter().map(|s| s.alias.as_str()).collect();
        // multi-alias blocks collapse to the first alias; the remote block merges into xiaofensever
        assert_eq!(aliases, vec!["server-145", "xiaofensever"]);

        let home = &servers[1];
        assert_eq!(home.hostname, "192.168.31.172");
        assert_eq!(home.comment_note.as_deref(), Some("xiaofensever (LAN)"));
        assert_eq!(home.routes.len(), 2);
        assert!(home.routes[0].is_direct());
        assert_eq!(home.routes[0].label(), "直连 192.168.31.172");

        let fallback = &home.routes[1];
        assert_eq!(fallback.label(), "经 server-145 跳板");
        assert_eq!(fallback.target.alias, "xiaofensever-remote");
        assert_eq!(fallback.target.hostname, "127.0.0.1");
        assert_eq!(fallback.target.port, 18022);
        assert_eq!(fallback.jumps.len(), 1);
        let jump = &fallback.jumps[0];
        assert_eq!(jump.hostname, "47.122.105.145");
        assert_eq!(jump.user, "root");
        assert_eq!(
            jump.identity_files,
            vec![PathBuf::from("/home/demo/.ssh/id_jump")]
        );
        assert!(jump.identities_only);
        assert!(home.shows_route());
        assert!(!servers[0].shows_route());
    }

    #[test]
    fn test_standalone_proxy_jump_node() {
        let sample = HOME_LAB_SAMPLE.replace("    HostKeyAlias xiaofensever\n", "");
        let servers = discover_servers_from_str(&sample, Path::new("/home/demo"));
        let aliases: Vec<&str> = servers.iter().map(|s| s.alias.as_str()).collect();
        assert_eq!(aliases, vec!["server-145", "xiaofensever", "xiaofensever-remote"]);
        let remote = &servers[2];
        assert_eq!(remote.routes.len(), 1);
        assert_eq!(remote.routes[0].jumps[0].alias, "server-145");
        assert!(remote.shows_route());
    }

    #[test]
    fn test_multi_hop_nested_and_inline_specs() {
        let sample = r#"
Host bastion
    HostName 198.51.100.1
    User ops

Host inner
    HostName 10.0.0.2
    User admin
    Port 2200
    ProxyJump bastion

Host deep
    HostName 10.1.0.9
    ProxyJump inner,alice@10.0.5.5:2222

Host ipv6
    HostName 10.9.9.9
    ProxyJump root@[2001:db8::1]:2022

Host loop-a
    HostName 10.2.0.1
    ProxyJump loop-b

Host loop-b
    HostName 10.2.0.2
    ProxyJump loop-a

Host nojump
    HostName 10.3.0.1
    ProxyJump none
"#;
        let servers = discover_servers_from_str(sample, Path::new("/home/demo"));
        let get = |a: &str| servers.iter().find(|s| s.alias == a).unwrap();

        // nested: inner's own ProxyJump (bastion) is expanded before it
        let deep = &get("deep").routes[0];
        let chain: Vec<(&str, &str, u16, &str)> = deep
            .jumps
            .iter()
            .map(|h| (h.alias.as_str(), h.hostname.as_str(), h.port, h.user.as_str()))
            .collect();
        assert_eq!(
            chain,
            vec![
                ("bastion", "198.51.100.1", 22, "ops"),
                ("inner", "10.0.0.2", 2200, "admin"),
                ("10.0.5.5", "10.0.5.5", 2222, "alice"),
            ]
        );
        assert_eq!(deep.label(), "经 bastion → inner → 10.0.5.5 跳板");

        let v6 = &get("ipv6").routes[0].jumps[0];
        assert_eq!((v6.hostname.as_str(), v6.port, v6.user.as_str()), ("2001:db8::1", 2022, "root"));

        // cycles are cut instead of recursing forever
        assert!(get("loop-a").routes[0].jumps.len() <= MAX_JUMP_DEPTH + 1);
        assert!(get("nojump").routes[0].is_direct());
    }

    #[test]
    fn test_parse_jump_spec_variants() {
        assert_eq!(parse_jump_spec("host"), Some((None, "host".into(), None)));
        assert_eq!(
            parse_jump_spec("u@host:2222"),
            Some((Some("u".into()), "host".into(), Some(2222)))
        );
        assert_eq!(
            parse_jump_spec("ssh://u@[::1]:22"),
            Some((Some("u".into()), "::1".into(), Some(22)))
        );
        assert_eq!(parse_jump_spec("host:notaport"), None);
        assert_eq!(parse_jump_spec(""), None);
    }
}
