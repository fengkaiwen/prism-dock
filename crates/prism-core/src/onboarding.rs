//! Novice-friendly server onboarding helpers:
//! - Smart SSH endpoint parser (`user@host:port`, `ssh -p 2222 user@host`, `[ipv6]:port`)
//! - Cloud provider security-group & login quick guides (Aliyun / Tencent / Huawei / AWS)
//! - Plain-Chinese SSH error translation with actionable next steps

use crate::model::ConnectionState;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedSshInput {
    pub hostname: String,
    pub port: Option<u16>,
    pub user: Option<String>,
}

/// Parses pasted SSH snippets into `(hostname, port, user)` when extra fields are present.
/// Returns `None` for plain hostnames/IPs so normal typing isn't rewritten.
pub fn parse_smart_ssh_input(raw: &str) -> Option<ParsedSshInput> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Handle pasted `ssh ...` command lines (e.g. `ssh -p 2222 root@1.2.3.4`)
    if trimmed.starts_with("ssh ") || trimmed.starts_with("ssh\t") {
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        let mut port: Option<u16> = None;
        let mut user: Option<String> = None;
        let mut target: Option<&str> = None;
        let mut i = 1;
        while i < tokens.len() {
            let tok = tokens[i];
            if tok == "-p" {
                if let Some(p) = tokens.get(i + 1).and_then(|s| s.parse::<u16>().ok()) {
                    if p >= 1 {
                        port = Some(p);
                    }
                }
                i += 2;
                continue;
            }
            if let Some(p_str) = tok.strip_prefix("-p") {
                if let Ok(p) = p_str.parse::<u16>() {
                    if p >= 1 {
                        port = Some(p);
                    }
                }
                i += 1;
                continue;
            }
            if tok == "-l" {
                if let Some(u) = tokens.get(i + 1) {
                    user = Some((*u).to_string());
                }
                i += 2;
                continue;
            }
            if matches!(tok, "-i" | "-o" | "-J" | "-F" | "-b" | "-c" | "-D" | "-L" | "-R") {
                i += 2;
                continue;
            }
            if tok.starts_with('-') {
                i += 1;
                continue;
            }
            if target.is_none() {
                target = Some(tok);
            }
            i += 1;
        }
        let target_str = target?;
        let parsed = parse_endpoint_token(target_str);
        return Some(ParsedSshInput {
            hostname: parsed.hostname,
            port: parsed.port.or(port),
            user: parsed.user.or(user),
        });
    }

    // 2. Strip optional `ssh://` URL scheme
    let had_scheme = trimmed.starts_with("ssh://");
    let body = trimmed.strip_prefix("ssh://").unwrap_or(trimmed);
    // Reject multi-word arbitrary strings (unless it started with `ssh `)
    if body.contains(char::is_whitespace) {
        return None;
    }

    let parsed = parse_endpoint_token(body);
    if had_scheme || parsed.user.is_some() || parsed.port.is_some() {
        Some(parsed)
    } else {
        None
    }
}

fn parse_endpoint_token(token: &str) -> ParsedSshInput {
    let token = token.trim().trim_end_matches('/');
    let (user, host_port) = match token.rsplit_once('@') {
        Some((u, hp)) if !u.trim().is_empty() && !hp.trim().is_empty() => {
            (Some(u.trim().to_string()), hp.trim())
        }
        _ => (None, token),
    };

    // Bracketed IPv6: `[2001:db8::1]:2222` or `[2001:db8::1]`
    if let Some(rest) = host_port.strip_prefix('[') {
        if let Some((addr, after)) = rest.split_once(']') {
            let port = after
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .filter(|&p| p >= 1);
            return ParsedSshInput {
                hostname: addr.to_string(),
                port,
                user,
            };
        }
    }

    // Single colon `host:port` (don't split raw unbracketed IPv6 with multiple colons)
    if host_port.matches(':').count() == 1 {
        if let Some((h, p_str)) = host_port.split_once(':') {
            if let Ok(p) = p_str.parse::<u16>() {
                if p >= 1 && !h.is_empty() {
                    return ParsedSshInput {
                        hostname: h.to_string(),
                        port: Some(p),
                        user,
                    };
                }
            }
        }
    }

    ParsedSshInput {
        hostname: host_port.to_string(),
        port: None,
        user,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CloudGuideTab {
    #[default]
    Checklist,
    Aliyun,
    Tencent,
    Huawei,
    Aws,
}

impl CloudGuideTab {
    pub fn label(self) -> &'static str {
        match self {
            CloudGuideTab::Checklist => "准备清单",
            CloudGuideTab::Aliyun => "阿里云",
            CloudGuideTab::Tencent => "腾讯云",
            CloudGuideTab::Huawei => "华为云",
            CloudGuideTab::Aws => "AWS / 海外云",
        }
    }

    pub fn lines(self) -> &'static [&'static str] {
        match self {
            CloudGuideTab::Checklist => &[
                "连接一台服务器只需要准备好 3 样信息：",
                "1. 服务器 IP 地址（公网 IP，或公司局域网内网 IP）。",
                "2. 登录账号（阿里云/华为云常见 root；腾讯云轻量常见 ubuntu/root；AWS 常见 ubuntu/ec2-user）。",
                "3. 一次性登录密码，或云厂商下载的 .pem 密钥文件（只需用于首次配对，配对后自动免密）。",
                "提示：可以直接把「root@1.2.3.4:22」或「ssh -p 2222 root@1.2.3.4」粘贴进地址栏，会自动拆分。",
            ],
            CloudGuideTab::Aliyun => &[
                "阿里云 ECS / 轻量应用服务器排查步骤：",
                "1. 控制台 → 云服务器 ECS → 实例列表，复制「公网 IP」。",
                "2. 若提示连接超时：点进实例 →「安全组」→「配置规则」→ 入方向，确认放行 TCP 22 端口（授权对象 0.0.0.0/0 或您的办公网 IP）。",
                "3. 若忘记密码：在实例列表右侧点「更多 → 密码/密钥 → 重置实例密码」（部分机型需重启实例后生效）。",
                "4. 若购买时绑定了密钥对，请切到「已有密钥文件 (.pem)」导入下载的 .pem 文件。",
            ],
            CloudGuideTab::Tencent => &[
                "腾讯云 CVM / 轻量应用服务器排查步骤：",
                "1. 控制台 → 轻量应用服务器 / 云服务器，复制「公网 IP」。",
                "2. 注意默认用户名：腾讯云 Ubuntu 镜像默认账号常为 ubuntu（而非 root），CentOS/Debian 常见 root。",
                "3. 若提示连不上：点进服务器 →「防火墙 / 安全组」→ 添加规则，放行 TCP 22 端口。",
                "4. 若仅绑定了密钥未设密码：切换到「已有密钥文件 (.pem)」导入密钥，或在控制台点「重置密码」。",
            ],
            CloudGuideTab::Huawei => &[
                "华为云 ECS / 耀云服务器排查步骤：",
                "1. 控制台 → 弹性云服务器 ECS，复制「弹性公网 IP」。",
                "2. 若连不上 22 端口：点进实例 →「安全组」→「更改安全组规则」→ 入方向放行 TCP 22。",
                "3. 华为云 Linux 默认登录用户名一般为 root；如采用密钥对登录，请切到「已有密钥文件 (.pem)」。",
            ],
            CloudGuideTab::Aws => &[
                "AWS EC2 / DigitalOcean / Vultr 等海外云排查步骤：",
                "1. AWS EC2 默认关闭密码登录，必须在上方切换到「已有密钥文件 (.pem)」导入创建实例时下载的 .pem 文件。",
                "2. 常见默认用户名：Ubuntu 为 ubuntu，Amazon Linux 为 ec2-user，Debian 为 admin。",
                "3. 安全组 (Security Group) Inbound 规则需放行 TCP 22 端口。",
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FriendlyErrorAction {
    None,
    SwitchToPemKey,
    OpenCloudGuide,
    RePairServer,
    RetryConnect,
    TrustNewHostKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendlySshError {
    pub title: String,
    pub cause: String,
    pub next_steps: Vec<String>,
    pub action: FriendlyErrorAction,
    pub raw_detail: String,
}

/// Translates raw provisioning / pairing errors into calm, plain-Chinese guidance.
pub fn translate_provision_error(raw: &str) -> FriendlySshError {
    let lower = raw.to_ascii_lowercase();

    if raw.contains("[PASSWORD_AUTH_DISABLED]")
        || lower.contains("password authentication disabled")
    {
        return FriendlySshError {
            title: "这台服务器已关闭密码登录，仅允许使用密钥文件连接".into(),
            cause: "为了安全，许多云服务器（如 AWS、绑定密钥对的阿里云/腾讯云）默认禁止直接输密码登录。".into(),
            next_steps: vec![
                "点击下方按钮切换到「已有密钥文件 (.pem)」，选择云厂商下载的私钥文件即可完成配对。".into(),
                "或者先到云厂商网页控制台开启密码登录 / 重置密码后再试。".into(),
            ],
            action: FriendlyErrorAction::SwitchToPemKey,
            raw_detail: raw.to_string(),
        };
    }

    if raw.contains("密码认证被拒绝")
        || raw.contains("keyboard-interactive")
        || lower.contains("authentication failed")
    {
        return FriendlySshError {
            title: "账号或密码不正确（已为您保留刚才填写的内容）".into(),
            cause: "服务器拒绝了这次登录，常见原因是密码输错、大小写不对，或者默认登录用户名不是 root。".into(),
            next_steps: vec![
                "核对登录用户名：腾讯云/Ubuntu 常见 ubuntu，阿里云/CentOS 常见 root，Debian 常见 admin。".into(),
                "检查密码前后是否多粘贴了空格，直接修改错误项后重试即可。".into(),
                "如果该服务器只允许密钥登录，请切换到「已有密钥文件 (.pem)」。".into(),
            ],
            action: FriendlyErrorAction::SwitchToPemKey,
            raw_detail: raw.to_string(),
        };
    }

    if raw.contains("私钥") && (lower.contains("passphrase") || raw.contains("口令") || lower.contains("encrypted") || lower.contains("decrypt")) {
        return FriendlySshError {
            title: "这个密钥文件设有保护口令，需要填写密钥口令".into(),
            cause: "您选择的 .pem / 私钥文件经过加密保护，未填口令或口令不对无法解锁。".into(),
            next_steps: vec![
                "在「密钥口令（如有）」输入框填写该私钥的密码后重试。".into(),
            ],
            action: FriendlyErrorAction::None,
            raw_detail: raw.to_string(),
        };
    }

    if raw.contains("密钥认证被拒绝") || raw.contains("免密登录校验被拒绝") {
        return FriendlySshError {
            title: "服务器不认可这把密钥文件".into(),
            cause: "可能选错了另一台服务器的 .pem 文件，或者登录用户名与该密钥不匹配。".into(),
            next_steps: vec![
                "确认所选 .pem 文件与这台服务器在云控制台绑定的密钥对名称一致。".into(),
                "检查用户名是否正确（如 ubuntu / ec2-user / root）。".into(),
            ],
            action: FriendlyErrorAction::OpenCloudGuide,
            raw_detail: raw.to_string(),
        };
    }

    if raw.contains("主机指纹") || lower.contains("host key") {
        return FriendlySshError {
            title: "服务器身份指纹与本机历史记录不一致".into(),
            cause: "通常是这台服务器刚重装过系统，或者同一 IP 换了新机器。".into(),
            next_steps: vec![
                "确认该 IP 确实是您刚重装的服务器后，移除旧记录或使用「信任新指纹」再连接。".into(),
            ],
            action: FriendlyErrorAction::None,
            raw_detail: raw.to_string(),
        };
    }

    if raw.contains("超时")
        || lower.contains("timed out")
        || lower.contains("connection refused")
        || lower.contains("拒绝连接")
        || lower.contains("no route to host")
        || lower.contains("network is unreachable")
    {
        return FriendlySshError {
            title: "连不上服务器的 SSH 端口，通常是安全组/防火墙未放行".into(),
            cause: "客户端发出的连接请求没有收到服务器回应，或被端口拒绝。".into(),
            next_steps: vec![
                "核对服务器 IP 和端口号（默认 22，部分服务器改为 2222 等自定义端口）。".into(),
                "到云厂商控制台检查「安全组 / 防火墙」入方向是否放行了该 TCP 端口。".into(),
                "确认服务器处于「运行中」状态，且本机网络可访问该地址（内网机器需在同局域网）。".into(),
            ],
            action: FriendlyErrorAction::OpenCloudGuide,
            raw_detail: raw.to_string(),
        };
    }

    if lower.contains("dns")
        || lower.contains("failed to lookup")
        || lower.contains("nodename")
        || lower.contains("name or service not known")
        || lower.contains("no such host")
    {
        return FriendlySshError {
            title: "找不到这个服务器地址（域名无法解析或 IP 有误）".into(),
            cause: "输入的域名不存在、DNS 暂不可用，或 IP 地址中夹杂了空格/中文标点。".into(),
            next_steps: vec![
                "检查地址里是否误把英文句点「.」打成了中文句号「。」或多了空格。".into(),
                "尝试改用云控制台显示的纯数字 IP 地址连接。".into(),
            ],
            action: FriendlyErrorAction::None,
            raw_detail: raw.to_string(),
        };
    }

    FriendlySshError {
        title: "连接配对未能完成".into(),
        cause: "配对过程中遇到异常，已自动撤销未完成的临时文件，不会影响服务器原有配置。".into(),
        next_steps: vec![
            "请核对 IP、端口、用户名及密码/密钥是否正确后直接重试。".into(),
            "若多次失败，可展开下方技术详情并联系服务商协助处理。".into(),
        ],
        action: FriendlyErrorAction::OpenCloudGuide,
        raw_detail: raw.to_string(),
    }
}

/// Translates an existing node's offline `ConnectionState` into plain-Chinese guidance.
pub fn translate_connection_error(state: &ConnectionState) -> FriendlySshError {
    match state {
        ConnectionState::HostKeyChanged { detail, .. } => FriendlySshError {
            title: "服务器身份指纹发生变化（可能刚重装过系统）".into(),
            cause: "为了防止网络中间人冒充您的服务器，PrismDock 在指纹变化时会自动暂停连接。".into(),
            next_steps: vec![
                "如果您或服务商刚重装过这台服务器，点击下方「确认已重装，信任新指纹并重连」即可恢复。".into(),
                "如果没人动过服务器，请联系服务商确认 IP 是否变更或存在网络异常。".into(),
            ],
            action: FriendlyErrorAction::TrustNewHostKey,
            raw_detail: detail.clone(),
        },
        ConnectionState::MissingKey { missing_path } => FriendlySshError {
            title: "本机保存的免密登录钥匙找不到了".into(),
            cause: format!(
                "配置文件指向的密钥文件（{}）已被移动、删除或尚未复制到这台电脑。",
                missing_path
            ),
            next_steps: vec![
                "点击下方「一键重新配对」，重新输入一次密码或导入 .pem 密钥即可自动修复。".into(),
            ],
            action: FriendlyErrorAction::RePairServer,
            raw_detail: format!("缺失私钥路径: {}", missing_path),
        },
        ConnectionState::AuthFailed { detail } => FriendlySshError {
            title: "服务器拒绝了当前的免密钥匙".into(),
            cause: "可能是服务器重装系统、重置了 authorized_keys，或者登录账号权限发生了变更。".into(),
            next_steps: vec![
                "点击下方「一键重新配对」，自动重新部署新密钥并恢复监控。".into(),
                "如果您刚撤销过授权或换过账号，请核对登录用户名。".into(),
            ],
            action: FriendlyErrorAction::RePairServer,
            raw_detail: detail.clone(),
        },
        ConnectionState::Timeout { detail } => FriendlySshError {
            title: "连接服务器超时，暂时没有收到回应".into(),
            cause: "常见原因：服务器关机/重启中、云安全组封锁了端口，或当前电脑网络无法到达服务器。".into(),
            next_steps: vec![
                "如果是内网服务器，请确认您的电脑已连上公司同一局域网（或 Wi-Fi）。".into(),
                "如果是云服务器，请到云控制台确认实例处于「运行中」且安全组已放行 SSH 端口。".into(),
                "点击「立即重试连接」，或直接点击「向服务商一键求助」。".into(),
            ],
            action: FriendlyErrorAction::RetryConnect,
            raw_detail: detail.clone(),
        },
        ConnectionState::Offline { detail } => {
            let mut translated = translate_provision_error(detail);
            if matches!(
                translated.action,
                FriendlyErrorAction::OpenCloudGuide | FriendlyErrorAction::None
            ) {
                translated.action = FriendlyErrorAction::RetryConnect;
            }
            translated
        }
        ConnectionState::Connecting | ConnectionState::Online { .. } => FriendlySshError {
            title: "连接正常".into(),
            cause: String::new(),
            next_steps: Vec::new(),
            action: FriendlyErrorAction::None,
            raw_detail: String::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_ssh_input_parses_common_copy_paste_formats() {
        assert_eq!(
            parse_smart_ssh_input("root@47.122.105.145:2222"),
            Some(ParsedSshInput {
                hostname: "47.122.105.145".into(),
                port: Some(2222),
                user: Some("root".into()),
            })
        );
        assert_eq!(
            parse_smart_ssh_input("ubuntu@prod.example.com"),
            Some(ParsedSshInput {
                hostname: "prod.example.com".into(),
                port: None,
                user: Some("ubuntu".into()),
            })
        );
        assert_eq!(
            parse_smart_ssh_input("192.168.1.50:2200"),
            Some(ParsedSshInput {
                hostname: "192.168.1.50".into(),
                port: Some(2200),
                user: None,
            })
        );
        assert_eq!(
            parse_smart_ssh_input("ssh -p 2222 admin@10.0.0.8"),
            Some(ParsedSshInput {
                hostname: "10.0.0.8".into(),
                port: Some(2222),
                user: Some("admin".into()),
            })
        );
        assert_eq!(
            parse_smart_ssh_input("ssh://root@[2001:db8::1]:22022"),
            Some(ParsedSshInput {
                hostname: "2001:db8::1".into(),
                port: Some(22022),
                user: Some("root".into()),
            })
        );
        // Plain host/IP returns None so regular typing is untouched
        assert_eq!(parse_smart_ssh_input("192.168.1.50"), None);
        assert_eq!(parse_smart_ssh_input("prod.example.com"), None);
    }

    #[test]
    fn error_translation_covers_key_failure_scenarios() {
        let e1 = translate_provision_error("[PASSWORD_AUTH_DISABLED] only publickey allowed");
        assert_eq!(e1.action, FriendlyErrorAction::SwitchToPemKey);
        assert!(e1.title.contains("关闭密码登录"));

        let e2 = translate_provision_error("密码认证被拒绝 (root@1.2.3.4)");
        assert!(e2.title.contains("账号或密码不正确"));

        let e3 = translate_provision_error("连接 1.2.3.4:22 超时 (10s)");
        assert_eq!(e3.action, FriendlyErrorAction::OpenCloudGuide);
        assert!(e3.title.contains("安全组"));

        let e4 = translate_provision_error("无法连接到 host:22: failed to lookup address information");
        assert!(e4.title.contains("找不到"));

        let e5 = translate_connection_error(&ConnectionState::MissingKey {
            missing_path: "~/.ssh/id_missing".into(),
        });
        assert_eq!(e5.action, FriendlyErrorAction::RePairServer);

        let e6 = translate_connection_error(&ConnectionState::HostKeyChanged {
            detail: "mismatch".into(),
            host: "1.2.3.4".into(),
            port: 22,
            fingerprint: "SHA256:abc".into(),
        });
        assert_eq!(e6.action, FriendlyErrorAction::TrustNewHostKey);
    }
}
