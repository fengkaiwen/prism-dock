//! Shell command risk classification and safe-identifier validation.

use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskLevel {
    Normal,
    High,
}

static HIGH_RISK_RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    let rules: &[(&str, &'static str)] = &[
        (r"(?i)\brm\s+(-[a-z]*\s+)*-[a-z]*(r[a-z]*f|f[a-z]*r)", "递归强制删除 (rm -rf)"),
        (r"(?i)\brm\s+(\S+\s+)*(-[a-z]*r[a-z]*|--recursive)\s+(\S+\s+)*(-[a-z]*f[a-z]*|--force)\b", "递归强制删除 (rm -r -f)"),
        (r"(?i)\brm\s+(\S+\s+)*(-[a-z]*f[a-z]*|--force)\s+(\S+\s+)*(-[a-z]*r[a-z]*|--recursive)\b", "递归强制删除 (rm -f -r)"),
        (r"\bmkfs(\.[a-z0-9]+)?\b", "格式化文件系统 (mkfs)"),
        (r"\bdd\b.*\bof=", "dd 写入设备/文件"),
        (r"(^|[;&|]\s*|\bsudo\s+|/)(shutdown|reboot|poweroff|halt)\b", "关机 / 重启"),
        (r"\bsystemctl\s+(reboot|poweroff|halt|kexec|suspend|hibernate)\b", "关机 / 重启 (systemctl)"),
        (r"\binit\s+[06]\b", "切换运行级别关机 / 重启"),
        (r">\s*/dev/(sd|nvme|vd|xvd|hd|mmcblk)", "直接写入块设备"),
        (r":\(\)\s*\{.*\};\s*:", "fork 炸弹"),
        (r"\bch(mod|own)\s+(-[a-zA-Z]*R[a-zA-Z]*|--recursive)\s+\S+\s+/(\s|$)", "对根目录递归修改权限 / 属主"),
        (r"\buserdel\b", "删除系统用户"),
        (r"\biptables\s+(-[a-zA-Z]*F|--flush)|\bnft\s+flush\b", "清空防火墙规则"),
        (r"\bsystemctl\s+(stop|disable|mask)\s+(sshd?|ssh\.service|sshd\.service)\b", "停止 / 禁用 SSH 服务（可能失联）"),
        (r"\bservice\s+sshd?\s+stop\b", "停止 SSH 服务（可能失联）"),
        (r"\bdocker\s+(system|volume|image|container)\s+prune\b", "批量清理 Docker 资源"),
        (r"\bkill\s+(-9\s+|-KILL\s+|-s\s+KILL\s+)?-?1\b", "杀死 init / 全部进程"),
        (r"\bwipefs\b|\bsgdisk\b|\bfdisk\b|\bparted\b", "修改磁盘分区"),
    ];
    rules
        .iter()
        .map(|(p, why)| (Regex::new(p).expect("valid risk regex"), *why))
        .collect()
});

/// Classify an arbitrary shell command; returns matched human-readable reasons.
pub fn classify_command(cmd: &str) -> (RiskLevel, Vec<&'static str>) {
    let reasons: Vec<&'static str> = HIGH_RISK_RULES
        .iter()
        .filter(|(re, _)| re.is_match(cmd))
        .map(|(_, why)| *why)
        .collect();
    if reasons.is_empty() {
        (RiskLevel::Normal, reasons)
    } else {
        (RiskLevel::High, reasons)
    }
}

/// Identifiers (container names, unit names, images) that are safe to splice into a fixed command.
pub fn is_safe_target(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.@:/+=-".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_high_risk() {
        for cmd in [
            "rm -rf /tmp/x",
            "sudo rm -fr /var/lib/foo",
            "mkfs.ext4 /dev/sdb",
            "dd if=/dev/zero of=/dev/sda bs=1M",
            "reboot",
            "sudo shutdown -h now",
            "systemctl stop sshd",
            "systemctl disable ssh",
            "docker system prune -af",
            ":(){ :|:& };:",
            "chmod -R 777 /",
            "iptables -F",
            "echo x > /dev/sda",
            "kill -9 1",
            "rm -Rf /",
            "rm -fR /data",
            "rm -r -f /srv",
            "rm --force --recursive /x",
            "systemctl reboot",
            "/sbin/reboot",
            "kill -9 -1",
            "service sshd stop",
        ] {
            let (lvl, why) = classify_command(cmd);
            assert_eq!(lvl, RiskLevel::High, "should be high: {cmd}");
            assert!(!why.is_empty());
        }
        for cmd in ["ls -la", "df -h", "docker ps", "rm file.txt", "rm -r build", "rm -f a.log", "kill -9 1234", "systemctl status nginx", "cat /etc/os-release"] {
            assert_eq!(classify_command(cmd).0, RiskLevel::Normal, "should be normal: {cmd}");
        }
    }

    #[test]
    fn safe_target_rules() {
        assert!(is_safe_target("nginx.service"));
        assert!(is_safe_target("my-app_1"));
        assert!(is_safe_target("registry.example.com/app:1.2"));
        assert!(!is_safe_target(""));
        assert!(!is_safe_target("x; rm -rf /"));
        assert!(!is_safe_target("$(id)"));
        assert!(!is_safe_target("a b"));
        assert!(!is_safe_target(&"a".repeat(129)));
    }
}
