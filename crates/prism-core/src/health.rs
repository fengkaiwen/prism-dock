//! Server health evaluation engine: turns raw host/Docker/connection signals into a
//! traffic-light verdict (Healthy / Warning / Critical) with plain-Chinese explanations.

use crate::model::{
    ConnectionState, ContainerServiceInfo, DockerSnapshot, HealthIssue, HealthLevel,
    HostMetricsSample, NodeHealthReport, SystemInfo,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HealthThresholds {
    pub disk_warn_pct: f32,
    pub disk_crit_pct: f32,
    pub inode_warn_pct: f32,
    pub inode_crit_pct: f32,
    pub mem_avail_warn_pct: f32,
    pub mem_avail_crit_pct: f32,
    pub load_warn_ratio: f32,
    pub load_crit_ratio: f32,
    pub offline_grace_secs: i64,
    pub ssh_fail_warn_10m: u32,
}

impl Default for HealthThresholds {
    fn default() -> Self {
        Self {
            disk_warn_pct: 85.0,
            disk_crit_pct: 95.0,
            inode_warn_pct: 85.0,
            inode_crit_pct: 95.0,
            mem_avail_warn_pct: 10.0,
            mem_avail_crit_pct: 5.0,
            load_warn_ratio: 1.5,
            load_crit_ratio: 2.5,
            offline_grace_secs: 60,
            ssh_fail_warn_10m: 20,
        }
    }
}

pub struct HealthEvalInput<'a> {
    pub connection: &'a ConnectionState,
    pub offline_since_ts: Option<i64>,
    pub has_ever_connected: bool,
    pub now_ts: i64,
    pub sys_info: &'a SystemInfo,
    pub latest: Option<&'a HostMetricsSample>,
    /// Most recent timestamp when an OOM kill delta > 0 was observed.
    pub recent_oom_ts: Option<i64>,
    pub docker: Option<&'a DockerSnapshot>,
    /// Container IDs whose restart_count increased during this session.
    pub escalating_containers: &'a [String],
    pub disk_days_to_full: Option<f32>,
}

pub fn evaluate_node_health(
    input: &HealthEvalInput<'_>,
    th: &HealthThresholds,
) -> NodeHealthReport {
    let mut issues: Vec<HealthIssue> = Vec::new();

    // 1. Connection & security state
    match input.connection {
        ConnectionState::HostKeyChanged { detail, .. } => {
            issues.push(HealthIssue {
                code: "host_key_changed".into(),
                level: HealthLevel::Critical,
                title: "安全警告：服务器身份指纹发生变化".into(),
                detail: detail.clone(),
                target: None,
            });
            return finalize_report(issues, input.disk_days_to_full);
        }
        ConnectionState::MissingKey { missing_path } => {
            issues.push(HealthIssue {
                code: "missing_key".into(),
                level: HealthLevel::Critical,
                title: "本机登录密钥缺失，无法连接".into(),
                detail: missing_path.clone(),
                target: None,
            });
            return finalize_report(issues, input.disk_days_to_full);
        }
        ConnectionState::AuthFailed { detail } => {
            issues.push(HealthIssue {
                code: "auth_failed".into(),
                level: HealthLevel::Critical,
                title: "服务器拒绝登录（公钥认证未通过）".into(),
                detail: detail.clone(),
                target: None,
            });
            return finalize_report(issues, input.disk_days_to_full);
        }
        ConnectionState::Offline { detail } | ConnectionState::Timeout { detail } => {
            let down_secs = input
                .offline_since_ts
                .map(|t| (input.now_ts - t).max(0))
                .unwrap_or(0);
            if down_secs >= th.offline_grace_secs || !input.has_ever_connected {
                let mins = (down_secs / 60).max(1);
                let title = if input.has_ever_connected {
                    format!("服务器已离线超过 {} 分钟", mins)
                } else {
                    "服务器当前无法连接".into()
                };
                issues.push(HealthIssue {
                    code: "offline".into(),
                    level: HealthLevel::Critical,
                    title,
                    detail: detail.clone(),
                    target: None,
                });
            } else {
                issues.push(HealthIssue {
                    code: "offline_brief".into(),
                    level: HealthLevel::Warning,
                    title: format!("连接暂时中断（{} 秒），正在自动重连", down_secs),
                    detail: detail.clone(),
                    target: None,
                });
            }
            return finalize_report(issues, input.disk_days_to_full);
        }
        ConnectionState::Connecting => {
            if let Some(since_ts) = input.offline_since_ts {
                // Reconnecting after an outage/failure: keep reporting offline so the alert
                // manager never emits a false "已恢复" + re-alert storm on every retry cycle.
                let down_secs = (input.now_ts - since_ts).max(0);
                if down_secs >= th.offline_grace_secs || !input.has_ever_connected {
                    let mins = (down_secs / 60).max(1);
                    let title = if input.has_ever_connected {
                        format!("服务器已离线超过 {} 分钟", mins)
                    } else {
                        "服务器当前无法连接".into()
                    };
                    issues.push(HealthIssue {
                        code: "offline".into(),
                        level: HealthLevel::Critical,
                        title,
                        detail: "连接中断，正在自动重连...".into(),
                        target: None,
                    });
                } else {
                    issues.push(HealthIssue {
                        code: "offline_brief".into(),
                        level: HealthLevel::Warning,
                        title: format!("连接暂时中断（{} 秒），正在自动重连", down_secs),
                        detail: "正在尝试重新建立 SSH 连接...".into(),
                        target: None,
                    });
                }
                return finalize_report(issues, input.disk_days_to_full);
            }
            if !input.has_ever_connected {
                return NodeHealthReport {
                    level: HealthLevel::Healthy,
                    headline: "正在连接服务器...".into(),
                    issues: Vec::new(),
                    disk_days_to_full: None,
                };
            }
        }
        ConnectionState::Online { .. } => {}
    }

    // 2. Host hardware & OS health signals
    if let Some(m) = input.latest {
        // 2a. OOM kill detection (stays visible for 15 minutes after observed)
        let oom_recent = m.oom_kill_delta > 0
            || input
                .recent_oom_ts
                .map(|ts| input.now_ts.saturating_sub(ts) <= 900)
                .unwrap_or(false);
        if oom_recent {
            issues.push(HealthIssue {
                code: "host_oom".into(),
                level: HealthLevel::Critical,
                title: "检测到程序因内存耗尽被系统强制关闭".into(),
                detail: "服务器内存不足触发了系统保护机制 (OOM)，可能导致网站或数据库意外退出。".into(),
                target: None,
            });
        }

        // 2b. Disk space usage + optional growth forecast
        for disk in &m.disks {
            let pct = disk.used_pct();
            let forecast_suffix = if disk.mount_point == "/" {
                input
                    .disk_days_to_full
                    .filter(|&d| d > 0.0 && d <= 30.0)
                    .map(|d| {
                        if d < 1.0 {
                            "，按当前速度不足 1 天将写满".to_string()
                        } else {
                            format!("，按当前速度约 {:.0} 天写满", d)
                        }
                    })
                    .unwrap_or_default()
            } else {
                String::new()
            };

            let mount_label = if disk.mount_point == "/" {
                "系统盘 (/)".to_string()
            } else {
                format!("磁盘 {}", disk.mount_point)
            };

            if pct >= th.disk_crit_pct {
                issues.push(HealthIssue {
                    code: format!("disk:{}", disk.mount_point),
                    level: HealthLevel::Critical,
                    title: format!("{} 即将写满（已用 {:.1}%{}）", mount_label, pct, forecast_suffix),
                    detail: format!(
                        "挂载点 {} ({}) 可用空间严重不足，可能造成应用无法写入或服务崩溃。",
                        disk.mount_point, disk.device
                    ),
                    target: Some(disk.mount_point.clone()),
                });
            } else if pct >= th.disk_warn_pct {
                issues.push(HealthIssue {
                    code: format!("disk:{}", disk.mount_point),
                    level: HealthLevel::Warning,
                    title: format!("{} 空间紧张（已用 {:.1}%{}）", mount_label, pct, forecast_suffix),
                    detail: format!(
                        "挂载点 {} ({}) 使用率超过 {:.0}%，建议及时清理日志或无用镜像。",
                        disk.mount_point, disk.device, th.disk_warn_pct
                    ),
                    target: Some(disk.mount_point.clone()),
                });
            }
        }

        // 2c. Inode usage
        if let Some((ref mount, inode_pct)) = m.max_inode_pct {
            if inode_pct >= th.inode_crit_pct {
                issues.push(HealthIssue {
                    code: format!("inode:{}", mount),
                    level: HealthLevel::Critical,
                    title: format!("磁盘 {} 文件索引 (inode) 即将耗尽（{:.0}%）", mount, inode_pct),
                    detail: "小文件过多会导致即使磁盘还有剩余容量也无法创建新文件。".into(),
                    target: Some(mount.clone()),
                });
            } else if inode_pct >= th.inode_warn_pct {
                issues.push(HealthIssue {
                    code: format!("inode:{}", mount),
                    level: HealthLevel::Warning,
                    title: format!("磁盘 {} 文件索引 (inode) 占用偏高（{:.0}%）", mount, inode_pct),
                    detail: "请检查是否存在大量临时小文件或未清理的缓存目录。".into(),
                    target: Some(mount.clone()),
                });
            }
        }

        // 2d. Memory available & Swap pressure
        if m.mem_total_bytes > 0 {
            let avail_pct =
                (m.mem_available_bytes as f64 / m.mem_total_bytes as f64 * 100.0) as f32;
            let swap_pct = m.swap_pct();
            let swap_heavy = m.swap_total_bytes > 0 && swap_pct >= 50.0;
            if avail_pct < th.mem_avail_crit_pct
                || (avail_pct < th.mem_avail_warn_pct && swap_heavy)
            {
                issues.push(HealthIssue {
                    code: "memory_low".into(),
                    level: HealthLevel::Critical,
                    title: format!("内存严重不足（仅剩 {:.1}% 可用）", avail_pct),
                    detail: format!(
                        "当前内存已用 {:.1}%，Swap 已用 {:.0}%，随时可能触发进程被杀或系统卡顿。",
                        m.mem_pct(),
                        swap_pct
                    ),
                    target: None,
                });
            } else if avail_pct < th.mem_avail_warn_pct {
                issues.push(HealthIssue {
                    code: "memory_low".into(),
                    level: HealthLevel::Warning,
                    title: format!("内存偏紧（仅剩 {:.1}% 可用）", avail_pct),
                    detail: format!("当前内存已用 {:.1}%，建议关注高内存占用应用。", m.mem_pct()),
                    target: None,
                });
            }
        }

        // 2e. Sustained CPU load (using 5-minute load average so brief spikes don't false-alarm)
        let cores = input.sys_info.cpu_cores.max(1) as f32;
        let load_ratio = m.load_5 / cores;
        if load_ratio >= th.load_crit_ratio {
            issues.push(HealthIssue {
                code: "high_load".into(),
                level: HealthLevel::Critical,
                title: format!(
                    "服务器持续高负载（5 分钟负载 {:.2} / {} 核）",
                    m.load_5,
                    input.sys_info.cpu_cores.max(1)
                ),
                detail: "CPU 或磁盘排队严重，网站和接口响应可能明显变慢。".into(),
                target: None,
            });
        } else if load_ratio >= th.load_warn_ratio {
            issues.push(HealthIssue {
                code: "high_load".into(),
                level: HealthLevel::Warning,
                title: format!(
                    "服务器负载偏高（5 分钟负载 {:.2} / {} 核）",
                    m.load_5,
                    input.sys_info.cpu_cores.max(1)
                ),
                detail: "请检查高 CPU 占用进程或业务流量峰值。".into(),
                target: None,
            });
        }

        // 2f. Failed systemd units
        if !m.failed_units.is_empty() {
            let preview = m
                .failed_units
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("、");
            issues.push(HealthIssue {
                code: "failed_units".into(),
                level: HealthLevel::Warning,
                title: format!(
                    "有 {} 个系统服务启动失败（{}）",
                    m.failed_units.len(),
                    preview
                ),
                detail: format!("失败服务列表: {}", m.failed_units.join(", ")),
                target: m.failed_units.first().cloned(),
            });
        }

        // 2g. Recent failed SSH logins (possible brute force)
        if let Some(fails) = m.ssh_failed_logins_10m {
            if fails >= th.ssh_fail_warn_10m {
                issues.push(HealthIssue {
                    code: "ssh_bruteforce".into(),
                    level: HealthLevel::Warning,
                    title: format!("近 10 分钟有 {} 次 SSH 登录失败（疑似扫描/暴力破解）", fails),
                    detail: "建议检查防火墙或关闭密码登录，仅保留密钥登录。".into(),
                    target: None,
                });
            }
        }

        // 2h. System reboot required for security updates
        if m.reboot_required {
            issues.push(HealthIssue {
                code: "reboot_required".into(),
                level: HealthLevel::Warning,
                title: "系统已安装更新，需要重启服务器以生效".into(),
                detail: "检测到 /var/run/reboot-required，请在业务低峰期安排重启。".into(),
                target: None,
            });
        }
    }

    // 3. Docker container & Compose application health
    if let Some(docker) = input.docker {
        if docker.available {
            evaluate_docker_health(
                &docker.containers,
                input.sys_info.uptime_secs,
                input.now_ts,
                input.escalating_containers,
                &mut issues,
            );
        }
    }

    finalize_report(issues, input.disk_days_to_full)
}

fn evaluate_docker_health(
    containers: &[ContainerServiceInfo],
    host_uptime_secs: u64,
    now_ts: i64,
    escalating_containers: &[String],
    issues: &mut Vec<HealthIssue>,
) {
    let host_boot_ts = if host_uptime_secs > 0 {
        Some(now_ts.saturating_sub(host_uptime_secs as i64))
    } else {
        None
    };

    // Group containers by Compose project so an entire stopped stack produces one clear alert.
    let mut compose_groups: BTreeMap<&str, Vec<&ContainerServiceInfo>> = BTreeMap::new();
    let mut standalone: Vec<&ContainerServiceInfo> = Vec::new();

    for c in containers {
        if let Some(ref proj) = c.compose_project {
            compose_groups.entry(proj.as_str()).or_default().push(c);
        } else {
            standalone.push(c);
        }
    }

    for (proj, group) in compose_groups {
        let total = group.len();
        let running = group.iter().filter(|c| c.is_running()).count();
        let stopped: Vec<&&ContainerServiceInfo> = group
            .iter()
            .filter(|c| matches!(c.state.as_str(), "exited" | "dead"))
            .collect();

        if running == 0 && !stopped.is_empty() && stopped.len() == total {
            let reason = describe_group_stop_reason(&stopped, host_boot_ts);
            issues.push(HealthIssue {
                code: format!("compose_down:{}", proj),
                level: HealthLevel::Critical,
                title: format!("应用 {} 已全部停止（0/{} 运行{}）", proj, total, reason),
                detail: format!(
                    "应用组 {} 下全部 {} 个组件当前未运行，业务可能已不可访问。",
                    proj, total
                ),
                target: Some(proj.to_string()),
            });
            continue;
        }

        for c in group {
            check_single_container(c, host_boot_ts, escalating_containers, issues);
        }
    }

    for c in standalone {
        check_single_container(c, host_boot_ts, escalating_containers, issues);
    }
}

fn describe_group_stop_reason(
    stopped: &[&&ContainerServiceInfo],
    host_boot_ts: Option<i64>,
) -> String {
    if stopped.iter().any(|c| c.oom_killed) {
        return "，有容器因内存耗尽被终止".to_string();
    }
    if let Some(boot_ts) = host_boot_ts {
        let not_autostarted = stopped.iter().any(|c| {
            let no_auto = matches!(c.restart_policy.as_deref(), None | Some("no") | Some(""));
            let before_boot = c.finished_at.map(|ft| ft <= boot_ts + 120).unwrap_or(false);
            no_auto && before_boot
        });
        if not_autostarted {
            return "，服务器重启后未自动启动".to_string();
        }
    }
    if let Some(code) = stopped
        .iter()
        .filter_map(|c| c.exit_code)
        .find(|&code| code != 0)
    {
        return format!("，异常退出码 {}", code);
    }
    String::new()
}

fn check_single_container(
    c: &ContainerServiceInfo,
    host_boot_ts: Option<i64>,
    escalating_containers: &[String],
    issues: &mut Vec<HealthIssue>,
) {
    let is_escalating = escalating_containers.iter().any(|id| id == &c.id);

    if c.oom_killed {
        issues.push(HealthIssue {
            code: format!("container_oom:{}", c.name),
            level: HealthLevel::Critical,
            title: format!("容器 {} 因内存不足被强制终止 (OOM)", c.name),
            detail: format!("状态: {}（重启次数 {}）", c.status_text, c.restart_count),
            target: Some(c.name.clone()),
        });
        return;
    }

    if c.state == "restarting" || is_escalating {
        issues.push(HealthIssue {
            code: format!("container_restarting:{}", c.name),
            level: HealthLevel::Critical,
            title: format!(
                "容器 {} 正在反复重启（已重启 {} 次）",
                c.name,
                c.restart_count.max(1)
            ),
            detail: format!("状态: {}，请查看容器日志排查崩溃原因。", c.status_text),
            target: Some(c.name.clone()),
        });
        return;
    }

    if c.health.as_deref() == Some("unhealthy") {
        issues.push(HealthIssue {
            code: format!("container_unhealthy:{}", c.name),
            level: HealthLevel::Critical,
            title: format!("容器 {} 健康检查异常", c.name),
            detail: format!("容器虽在运行但自检未通过（{}）。", c.status_text),
            target: Some(c.name.clone()),
        });
        return;
    }

    if matches!(c.state.as_str(), "exited" | "dead") {
        let non_zero = c.exit_code.unwrap_or(0) != 0;
        let not_autostarted = host_boot_ts
            .and_then(|boot_ts| {
                let no_auto = matches!(c.restart_policy.as_deref(), None | Some("no") | Some(""));
                let before_boot = c.finished_at.map(|ft| ft <= boot_ts + 120).unwrap_or(false);
                (no_auto && before_boot).then_some(true)
            })
            .unwrap_or(false);

        let (level, title) = if non_zero {
            (
                HealthLevel::Critical,
                format!(
                    "容器 {} 异常退出（退出码 {}）",
                    c.name,
                    c.exit_code.unwrap_or(1)
                ),
            )
        } else if not_autostarted {
            (
                HealthLevel::Warning,
                format!("容器 {} 已停止（服务器重启后未自动启动）", c.name),
            )
        } else {
            (HealthLevel::Warning, format!("容器 {} 已停止", c.name))
        };
        issues.push(HealthIssue {
            code: format!("container_stopped:{}", c.name),
            level,
            title,
            detail: format!("当前状态: {}", c.status_text),
            target: Some(c.name.clone()),
        });
    }
}

fn finalize_report(
    mut issues: Vec<HealthIssue>,
    disk_days_to_full: Option<f32>,
) -> NodeHealthReport {
    // Sort Critical before Warning, preserving rule priority order within each level.
    issues.sort_by(|a, b| b.level.cmp(&a.level));

    let level = issues
        .iter()
        .map(|i| i.level)
        .max()
        .unwrap_or(HealthLevel::Healthy);

    let headline = match issues.first() {
        None => "一切正常".to_string(),
        Some(first) if issues.len() == 1 => first.title.clone(),
        Some(first) => format!("{}（另有 {} 项提醒）", first.title, issues.len() - 1),
    };

    NodeHealthReport {
        level,
        headline,
        issues,
        disk_days_to_full,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DiskMountInfo;

    fn online_state() -> ConnectionState {
        ConnectionState::Online {
            rtt_ms: 20,
            connected_at: "10:00:00".into(),
            route: None,
        }
    }

    fn base_sys() -> SystemInfo {
        SystemInfo {
            hostname: "srv".into(),
            cpu_cores: 2,
            uptime_secs: 3600,
            ..Default::default()
        }
    }

    fn base_sample() -> HostMetricsSample {
        HostMetricsSample {
            timestamp_secs: 1_700_000_000,
            cpu_total_pct: 12.0,
            load_1: 0.3,
            load_5: 0.2,
            load_15: 0.1,
            mem_total_bytes: 2 * 1024 * 1024 * 1024,
            mem_available_bytes: 1024 * 1024 * 1024,
            mem_used_bytes: 1024 * 1024 * 1024,
            disks: vec![DiskMountInfo {
                device: "/dev/vda1".into(),
                mount_point: "/".into(),
                total_bytes: 40_000_000_000,
                used_bytes: 15_000_000_000,
                avail_bytes: 25_000_000_000,
            }],
            ..Default::default()
        }
    }

    fn dummy_container(name: &str, state: &str) -> ContainerServiceInfo {
        ContainerServiceInfo {
            id: format!("id-{name}"),
            short_id: "1234567890ab".into(),
            name: name.into(),
            image: "nginx".into(),
            compose_project: None,
            compose_service: None,
            state: state.into(),
            status_text: state.into(),
            health: None,
            network_mode: "bridge".into(),
            root_pid: None,
            service_role: "Web".into(),
            main_process: "nginx".into(),
            cpu_pct: 0.0,
            mem_usage_bytes: 0,
            mem_limit_bytes: 0,
            mem_pct: 0.0,
            net_rx_bytes: 0,
            net_tx_bytes: 0,
            blk_read_bytes: 0,
            blk_write_bytes: 0,
            ports: vec![],
            restart_count: 0,
            exit_code: Some(0),
            oom_killed: false,
            finished_at: None,
            restart_policy: Some("no".into()),
        }
    }

    #[test]
    fn healthy_server_verdict() {
        let conn = online_state();
        let sys = base_sys();
        let sample = base_sample();
        let r = evaluate_node_health(
            &HealthEvalInput {
                connection: &conn,
                offline_since_ts: None,
                has_ever_connected: true,
                now_ts: 1_700_000_000,
                sys_info: &sys,
                latest: Some(&sample),
                recent_oom_ts: None,
                docker: None,
                escalating_containers: &[],
                disk_days_to_full: None,
            },
            &HealthThresholds::default(),
        );
        assert_eq!(r.level, HealthLevel::Healthy);
        assert_eq!(r.headline, "一切正常");
        assert!(r.issues.is_empty());
    }

    #[test]
    fn offline_grace_vs_critical() {
        let conn = ConnectionState::Offline {
            detail: "timeout".into(),
        };
        let sys = base_sys();
        let th = HealthThresholds::default();

        // 20s offline -> Warning only
        let r1 = evaluate_node_health(
            &HealthEvalInput {
                connection: &conn,
                offline_since_ts: Some(1_000),
                has_ever_connected: true,
                now_ts: 1_020,
                sys_info: &sys,
                latest: None,
                recent_oom_ts: None,
                docker: None,
                escalating_containers: &[],
                disk_days_to_full: None,
            },
            &th,
        );
        assert_eq!(r1.level, HealthLevel::Warning);

        // 120s offline -> Critical
        let r2 = evaluate_node_health(
            &HealthEvalInput {
                connection: &conn,
                offline_since_ts: Some(1_000),
                has_ever_connected: true,
                now_ts: 1_120,
                sys_info: &sys,
                latest: None,
                recent_oom_ts: None,
                docker: None,
                escalating_containers: &[],
                disk_days_to_full: None,
            },
            &th,
        );
        assert_eq!(r2.level, HealthLevel::Critical);
        assert!(r2.headline.contains("离线超过 2 分钟"));
    }

    #[test]
    fn disk_forecast_memory_load_and_oom_rules() {
        let conn = online_state();
        let sys = base_sys();
        let mut sample = base_sample();
        sample.disks[0].used_bytes = 36_400_000_000; // 91%
        sample.mem_available_bytes = 150 * 1024 * 1024; // ~7.3%
        sample.swap_total_bytes = 1024 * 1024 * 1024;
        sample.swap_used_bytes = 600 * 1024 * 1024; // 58%
        sample.load_5 = 3.5; // 1.75x 2 cores
        sample.oom_kill_delta = 1;
        sample.failed_units = vec!["nginx.service".into()];
        sample.ssh_failed_logins_10m = Some(35);

        let r = evaluate_node_health(
            &HealthEvalInput {
                connection: &conn,
                offline_since_ts: None,
                has_ever_connected: true,
                now_ts: 1_700_000_000,
                sys_info: &sys,
                latest: Some(&sample),
                recent_oom_ts: Some(1_700_000_000),
                docker: None,
                escalating_containers: &[],
                disk_days_to_full: Some(6.2),
            },
            &HealthThresholds::default(),
        );
        assert_eq!(r.level, HealthLevel::Critical);
        let codes: Vec<&str> = r.issues.iter().map(|i| i.code.as_str()).collect();
        assert!(codes.contains(&"host_oom"));
        assert!(codes.contains(&"disk:/"));
        assert!(codes.contains(&"memory_low"));
        assert!(codes.contains(&"high_load"));
        assert!(codes.contains(&"failed_units"));
        assert!(codes.contains(&"ssh_bruteforce"));
        let disk_issue = r.issues.iter().find(|i| i.code == "disk:/").unwrap();
        assert!(disk_issue.title.contains("约 6 天写满"), "{}", disk_issue.title);
    }

    #[test]
    fn compose_all_stopped_after_reboot_and_oom_container() {
        let conn = online_state();
        let sys = base_sys(); // uptime 3600 -> boot at now - 3600
        let sample = base_sample();
        let now = 1_700_000_000;

        let mut c1 = dummy_container("deploy-web-1", "exited");
        c1.compose_project = Some("deploy".into());
        c1.finished_at = Some(now - 3650); // before boot
        let mut c2 = dummy_container("deploy-db-1", "exited");
        c2.compose_project = Some("deploy".into());
        c2.finished_at = Some(now - 3650);

        let mut c3 = dummy_container("worker", "exited");
        c3.oom_killed = true;

        let docker = DockerSnapshot {
            available: true,
            version: Some("26.1".into()),
            error: None,
            containers: vec![c1, c2, c3],
        };

        let r = evaluate_node_health(
            &HealthEvalInput {
                connection: &conn,
                offline_since_ts: None,
                has_ever_connected: true,
                now_ts: now,
                sys_info: &sys,
                latest: Some(&sample),
                recent_oom_ts: None,
                docker: Some(&docker),
                escalating_containers: &[],
                disk_days_to_full: None,
            },
            &HealthThresholds::default(),
        );
        assert_eq!(r.level, HealthLevel::Critical);
        let compose_issue = r
            .issues
            .iter()
            .find(|i| i.code == "compose_down:deploy")
            .unwrap();
        assert!(
            compose_issue.title.contains("重启后未自动启动"),
            "{}",
            compose_issue.title
        );
        assert!(r.issues.iter().any(|i| i.code == "container_oom:worker"));
    }

    #[test]
    fn reconnecting_after_failure_never_reports_false_healthy() {
        let th = HealthThresholds::default();
        let sys = SystemInfo::default();
        // Initial connect before any failure -> Healthy
        let initial = evaluate_node_health(
            &HealthEvalInput {
                connection: &ConnectionState::Connecting,
                offline_since_ts: None,
                has_ever_connected: false,
                now_ts: 1000,
                sys_info: &sys,
                latest: None,
                recent_oom_ts: None,
                docker: None,
                escalating_containers: &[],
                disk_days_to_full: None,
            },
            &th,
        );
        assert_eq!(initial.level, HealthLevel::Healthy);
        assert!(initial.issues.is_empty());

        // Subsequent reconnect attempt after a prior failure -> remains Critical offline
        let retry = evaluate_node_health(
            &HealthEvalInput {
                connection: &ConnectionState::Connecting,
                offline_since_ts: Some(980),
                has_ever_connected: false,
                now_ts: 1000,
                sys_info: &sys,
                latest: None,
                recent_oom_ts: None,
                docker: None,
                escalating_containers: &[],
                disk_days_to_full: None,
            },
            &th,
        );
        assert_eq!(retry.level, HealthLevel::Critical);
        assert!(retry.issues.iter().any(|i| i.code == "offline"));
    }
}
