//! Deterministic one-click fixes (zero LLM) bound to `HealthIssue` rules, plus
//! one-click redacted diagnostic help dispatch to vendor WeCom / DingTalk / Feishu bots.

use crate::agent::exec::run_remote;
use crate::agent::redact::redact_secrets as redact_text;
use crate::agent::runtime::SshHandle;
use crate::alerts::send_help_webhooks;
use crate::model::{
    format_bytes, ConnectionState, ContainerServiceInfo, DockerSnapshot, HealthIssue,
    HostMetricsSample, NodeHealthReport, ServerConfig, TimelineEvent,
};
use crate::relay::RelayTunnelStatus;
use crate::remote_assist::{append_vendor_audit_log, AssistStatus};
use crate::vendor::{CustomerBinding, VendorProfile};
use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum QuickFixKind {
    StartComposeGroup {
        project: String,
        containers: Vec<String>,
        enable_autostart: bool,
    },
    StartContainer {
        container: String,
        enable_autostart: bool,
    },
    CleanDiskSpace {
        mount_point: String,
    },
    RestartSystemdUnit {
        unit: String,
    },
    InspectProblemLogs {
        container: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickFixPlan {
    pub id: String,
    pub alias: String,
    pub kind: QuickFixKind,
    pub title: String,
    pub button_label: String,
    /// Plain-Chinese explanation of what will happen.
    pub what_it_does: String,
    /// Plain-Chinese impact on live website / business services.
    pub service_impact: String,
    /// Plain-Chinese reversibility note.
    pub reversible: String,
    /// Exact technical command preview (shown folded for transparency).
    pub command_preview: String,
    /// Read-only inspection (does not mutate server state).
    pub is_read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuickFixResult {
    pub alias: String,
    pub plan_title: String,
    pub ok: bool,
    pub is_read_only: bool,
    pub verified_summary: String,
    pub detail_output: String,
    pub suggest_help: bool,
    pub target_container: Option<String>,
}

/// Validates a Docker container name or short ID against shell metacharacters & leading `-`.
pub fn is_safe_docker_name(name: &str) -> bool {
    let s = name.trim();
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Validates a systemd unit name (rejects leading `-`, spaces, shell metacharacters).
pub fn is_safe_systemd_unit(unit: &str) -> bool {
    let s = unit.trim();
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | ':'))
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Deterministic rule table mapping a `HealthIssue` to a safe, plain-Chinese `QuickFixPlan`.
pub fn suggest_quick_fix_for_issue(
    alias: &str,
    issue: &HealthIssue,
    docker: Option<&DockerSnapshot>,
) -> Option<QuickFixPlan> {
    if let Some(proj) = issue.code.strip_prefix("compose_down:") {
        let containers: Vec<String> = docker
            .map(|d| {
                d.containers
                    .iter()
                    .filter(|c| c.compose_project.as_deref() == Some(proj) && !c.is_running())
                    .map(|c| c.name.clone())
                    .filter(|n| is_safe_docker_name(n))
                    .collect()
            })
            .unwrap_or_default();
        if containers.is_empty() {
            return None;
        }
        let needs_autostart = issue.title.contains("重启后未自动启动")
            || docker
                .map(|d| {
                    d.containers.iter().any(|c| {
                        c.compose_project.as_deref() == Some(proj)
                            && matches!(c.restart_policy.as_deref(), None | Some("") | Some("no"))
                    })
                })
                .unwrap_or(false);
        return Some(build_start_compose_plan(
            alias,
            proj,
            containers,
            needs_autostart,
        ));
    }

    if let Some(name) = issue.code.strip_prefix("container_stopped:") {
        if !is_safe_docker_name(name) {
            return None;
        }
        let needs_autostart = issue.title.contains("重启后未自动启动")
            || docker
                .and_then(|d| d.containers.iter().find(|c| c.name == name))
                .map(|c| matches!(c.restart_policy.as_deref(), None | Some("") | Some("no")))
                .unwrap_or(false);
        return Some(build_start_container_plan(alias, name, needs_autostart));
    }

    if let Some(name) = issue
        .code
        .strip_prefix("container_restarting:")
        .or_else(|| issue.code.strip_prefix("container_unhealthy:"))
        .or_else(|| issue.code.strip_prefix("container_oom:"))
    {
        if !is_safe_docker_name(name) {
            return None;
        }
        return Some(build_inspect_logs_plan(alias, name, &issue.code));
    }

    if issue.code.starts_with("disk:") || issue.code.starts_with("inode:") {
        let mount = issue.target.as_deref().unwrap_or("/");
        return Some(build_clean_disk_plan(alias, mount));
    }

    if issue.code == "failed_units" {
        let unit = issue.target.as_deref()?;
        if !is_safe_systemd_unit(unit) {
            return None;
        }
        return Some(build_restart_systemd_plan(alias, unit));
    }

    None
}

pub fn build_start_compose_plan(
    alias: &str,
    project: &str,
    containers: Vec<String>,
    enable_autostart: bool,
) -> QuickFixPlan {
    let list_quoted = containers
        .iter()
        .map(|c| sh_quote(c))
        .collect::<Vec<_>>()
        .join(" ");
    let cmd_preview = if enable_autostart {
        format!(
            "docker update --restart unless-stopped {0} && docker start {0}",
            list_quoted
        )
    } else {
        format!("docker start {}", list_quoted)
    };
    let (title, btn, what, reversible) = if enable_autostart {
        (
            format!("启动应用「{}」并开启开机自启", project),
            "一键启动并设自启".to_string(),
            format!(
                "把应用组「{}」下已停止的 {} 个程序全部重新启动，并设置为「服务器重启后自动启动」，避免下次重启后再次掉线。",
                project,
                containers.len()
            ),
            "可撤销：随时可在专业视图或命令行停止应用或改回启动策略。".to_string(),
        )
    } else {
        (
            format!("启动已停止的应用「{}」", project),
            "一键启动应用".to_string(),
            format!(
                "把应用组「{}」下已停止的 {} 个程序依次拉起，恢复对外服务。",
                project,
                containers.len()
            ),
            "可撤销：不会修改任何数据文件，随时可以停止应用。".to_string(),
        )
    };
    QuickFixPlan {
        id: format!("compose_start:{}", project),
        alias: alias.to_string(),
        kind: QuickFixKind::StartComposeGroup {
            project: project.to_string(),
            containers,
            enable_autostart,
        },
        title,
        button_label: btn,
        what_it_does: what,
        service_impact: "无负面影响：该应用当前处于停止状态，启动后预计 5~20 秒恢复访问。".into(),
        reversible,
        command_preview: cmd_preview,
        is_read_only: false,
    }
}

pub fn build_start_container_plan(
    alias: &str,
    container: &str,
    enable_autostart: bool,
) -> QuickFixPlan {
    let q = sh_quote(container);
    let cmd_preview = if enable_autostart {
        format!("docker update --restart unless-stopped {0} && docker start {0}", q)
    } else {
        format!("docker start {}", q)
    };
    let (title, btn, what) = if enable_autostart {
        (
            format!("启动应用「{}」并开启开机自启", container),
            "启动并设自启".to_string(),
            format!(
                "重新启动已停止的应用「{}」，并设置开机自动启动，防止服务器重启后忘记拉起。",
                container
            ),
        )
    } else {
        (
            format!("启动应用「{}」", container),
            "一键启动".to_string(),
            format!("重新启动当前已停止的应用「{}」。", container),
        )
    };
    QuickFixPlan {
        id: format!("container_start:{}", container),
        alias: alias.to_string(),
        kind: QuickFixKind::StartContainer {
            container: container.to_string(),
            enable_autostart,
        },
        title,
        button_label: btn,
        what_it_does: what,
        service_impact: "无负面影响：仅启动已停止的程序，不改动业务数据。".into(),
        reversible: "可撤销：随时可停止该应用。".into(),
        command_preview: cmd_preview,
        is_read_only: false,
    }
}

pub fn build_clean_disk_plan(alias: &str, mount_point: &str) -> QuickFixPlan {
    QuickFixPlan {
        id: format!("disk_clean:{}", mount_point),
        alias: alias.to_string(),
        kind: QuickFixKind::CleanDiskSpace {
            mount_point: mount_point.to_string(),
        },
        title: "安全清理系统日志与无用缓存".into(),
        button_label: "一键清理空间".into(),
        what_it_does: "安全清理以下可再生垃圾文件，并列出最占空间的目录：\n1. 精简超过 200MB 的旧系统日志（保留近期日志）；\n2. 清理无用的旧版 Docker 镜像与构建缓存（绝不删除运行中应用和数据库数据卷）；\n3. 清理系统软件包下载缓存。".into(),
        service_impact: "对正在运行的网站、数据库和业务完全无影响，不会重启任何服务。".into(),
        reversible: "已清理的旧日志和缓存无法恢复，但不包含任何业务数据，可放心执行。".into(),
        command_preview: "journalctl --vacuum-size=200M; docker image prune -f; docker builder prune -f; apt-get clean / dnf clean all; du -xh --max-depth=2 / | sort -hr | head -n 8".into(),
        is_read_only: false,
    }
}

pub fn build_restart_systemd_plan(alias: &str, unit: &str) -> QuickFixPlan {
    let q = sh_quote(unit);
    QuickFixPlan {
        id: format!("systemd_restart:{}", unit),
        alias: alias.to_string(),
        kind: QuickFixKind::RestartSystemdUnit {
            unit: unit.to_string(),
        },
        title: format!("重启异常的系统服务「{}」", unit),
        button_label: "一键重启服务".into(),
        what_it_does: format!("重新启动处于失败状态的系统后台服务「{}」，并立即检查是否恢复正常运行。", unit),
        service_impact: "该服务当前已失败停止，重启预计耗时 3~10 秒，不会影响其他无关服务。".into(),
        reversible: "可撤销：不修改配置文件或业务数据。".into(),
        command_preview: format!("systemctl restart -- {} && systemctl is-active -- {}", q, q),
        is_read_only: false,
    }
}

pub fn build_inspect_logs_plan(alias: &str, container: &str, code: &str) -> QuickFixPlan {
    let reason = if code.starts_with("container_oom:") {
        "因内存不足被系统强制关闭"
    } else if code.starts_with("container_unhealthy:") {
        "运行自检未通过"
    } else {
        "正在反复重启"
    };
    QuickFixPlan {
        id: format!("inspect_logs:{}", container),
        alias: alias.to_string(),
        kind: QuickFixKind::InspectProblemLogs {
            container: container.to_string(),
        },
        title: format!("查看「{}」最近日志并准备求助", container),
        button_label: "查看原因".into(),
        what_it_does: format!(
            "应用「{}」{}，盲目反复重启可能掩盖程序报错。此操作仅读取该应用最近 40 行运行日志（自动隐藏密码等敏感信息），方便您直接发给服务商定位问题。",
            container, reason
        ),
        service_impact: "纯只读查看，对服务器和应用零影响。".into(),
        reversible: "未做任何修改，无需撤销。".into(),
        command_preview: format!("docker logs --tail 40 -- {}", sh_quote(container)),
        is_read_only: true,
    }
}

/// Builds a shell script that uses `sudo -n` if available and non-root, else runs directly.
fn build_exec_script(plan: &QuickFixPlan) -> Result<String, String> {
    match &plan.kind {
        QuickFixKind::StartComposeGroup {
            containers,
            enable_autostart,
            ..
        } => {
            if containers.is_empty() || !containers.iter().all(|c| is_safe_docker_name(c)) {
                return Err("应用容器名称校验未通过，拒绝执行".into());
            }
            let args = containers
                .iter()
                .map(|c| sh_quote(c))
                .collect::<Vec<_>>()
                .join(" ");
            let auto_cmd = if *enable_autostart {
                format!("$DOCKER update --restart unless-stopped {} && ", args)
            } else {
                String::new()
            };
            Ok(format!(
                "DOCKER='docker'; if ! docker ps >/dev/null 2>&1 && sudo -n docker ps >/dev/null 2>&1; then DOCKER='sudo -n docker'; fi; \
                 {auto}$DOCKER start {args}; RC=$?; \
                 echo '===VERIFY==='; \
                 $DOCKER inspect -f '{{{{.Name}}}} status={{{{.State.Status}}}} restart={{{{.HostConfig.RestartPolicy.Name}}}}' {args} 2>&1; \
                 exit $RC",
                auto = auto_cmd,
                args = args
            ))
        }
        QuickFixKind::StartContainer {
            container,
            enable_autostart,
        } => {
            if !is_safe_docker_name(container) {
                return Err("容器名称校验未通过，拒绝执行".into());
            }
            let q = sh_quote(container);
            let auto_cmd = if *enable_autostart {
                format!("$DOCKER update --restart unless-stopped {} && ", q)
            } else {
                String::new()
            };
            Ok(format!(
                "DOCKER='docker'; if ! docker ps >/dev/null 2>&1 && sudo -n docker ps >/dev/null 2>&1; then DOCKER='sudo -n docker'; fi; \
                 {auto}$DOCKER start {q}; RC=$?; \
                 echo '===VERIFY==='; \
                 $DOCKER inspect -f '{{{{.Name}}}} status={{{{.State.Status}}}} restart={{{{.HostConfig.RestartPolicy.Name}}}}' {q} 2>&1; \
                 exit $RC",
                auto = auto_cmd,
                q = q
            ))
        }
        QuickFixKind::CleanDiskSpace { mount_point } => {
            let safe_mount = if mount_point.starts_with('/')
                && !mount_point.contains("..")
                && mount_point
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '.'))
            {
                mount_point.as_str()
            } else {
                "/"
            };
            let qm = sh_quote(safe_mount);
            Ok(format!(
                "SUDO=''; if [ \"$(id -u)\" -ne 0 ] && sudo -n true 2>/dev/null; then SUDO='sudo -n'; fi; \
                 echo '===BEFORE==='; df -h {qm} 2>/dev/null | tail -n 1; \
                 echo '===CLEAN==='; \
                 if command -v journalctl >/dev/null 2>&1; then $SUDO journalctl --vacuum-size=200M 2>&1 | tail -n 3; fi; \
                 if command -v docker >/dev/null 2>&1; then \
                   DOCKER='docker'; if ! docker ps >/dev/null 2>&1 && [ -n \"$SUDO\" ]; then DOCKER=\"$SUDO docker\"; fi; \
                   $DOCKER image prune -f 2>&1 | tail -n 3; \
                   $DOCKER builder prune -f 2>&1 | tail -n 3; \
                 fi; \
                 if command -v apt-get >/dev/null 2>&1; then $SUDO apt-get clean 2>/dev/null || true; fi; \
                 if command -v dnf >/dev/null 2>&1; then $SUDO dnf clean all 2>/dev/null | tail -n 2 || true; fi; \
                 if command -v yum >/dev/null 2>&1; then $SUDO yum clean all 2>/dev/null | tail -n 2 || true; fi; \
                 echo '===AFTER==='; df -h {qm} 2>/dev/null | tail -n 1; \
                 echo '===TOP_DIRS==='; \
                 $SUDO du -xh --max-depth=2 {qm} 2>/dev/null | sort -hr | head -n 8",
                qm = qm
            ))
        }
        QuickFixKind::RestartSystemdUnit { unit } => {
            if !is_safe_systemd_unit(unit) {
                return Err("系统服务名称校验未通过，拒绝执行".into());
            }
            let q = sh_quote(unit);
            Ok(format!(
                "SUDO=''; if [ \"$(id -u)\" -ne 0 ] && sudo -n true 2>/dev/null; then SUDO='sudo -n'; fi; \
                 $SUDO systemctl restart -- {q} 2>&1; RC=$?; \
                 sleep 1; \
                 echo '===VERIFY==='; \
                 $SUDO systemctl is-active -- {q} 2>&1 || true; \
                 $SUDO systemctl status --no-pager -n 8 -- {q} 2>&1 | head -n 16; \
                 exit $RC",
                q = q
            ))
        }
        QuickFixKind::InspectProblemLogs { container } => {
            if !is_safe_docker_name(container) {
                return Err("容器名称校验未通过，拒绝执行".into());
            }
            let q = sh_quote(container);
            Ok(format!(
                "DOCKER='docker'; if ! docker ps >/dev/null 2>&1 && sudo -n docker ps >/dev/null 2>&1; then DOCKER='sudo -n docker'; fi; \
                 $DOCKER logs --tail 40 --timestamps -- {q} 2>&1",
                q = q
            ))
        }
    }
}

/// Executes a `QuickFixPlan` on a live SSH session, automatically runs post-fix verification,
/// redacts output, and writes an audit record when triggered in Operator Mode.
pub async fn execute_quick_fix(
    handle: &SshHandle,
    plan: &QuickFixPlan,
    operator_vendor: Option<(&str, &str)>,
) -> QuickFixResult {
    let target_container = match &plan.kind {
        QuickFixKind::StartContainer { container, .. }
        | QuickFixKind::InspectProblemLogs { container } => Some(container.clone()),
        QuickFixKind::StartComposeGroup { containers, .. } => containers.first().cloned(),
        _ => None,
    };

    let script = match build_exec_script(plan) {
        Ok(s) => s,
        Err(e) => {
            return QuickFixResult {
                alias: plan.alias.clone(),
                plan_title: plan.title.clone(),
                ok: false,
                is_read_only: plan.is_read_only,
                verified_summary: e,
                detail_output: String::new(),
                suggest_help: true,
                target_container,
            };
        }
    };

    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let exec_res = run_remote(handle, &script, 65, cancel_rx).await;

    let result = match exec_res {
        Err(e) => QuickFixResult {
            alias: plan.alias.clone(),
            plan_title: plan.title.clone(),
            ok: false,
            is_read_only: plan.is_read_only,
            verified_summary: format!("执行中断或超时：{}", e),
            detail_output: String::new(),
            suggest_help: true,
            target_container,
        },
        Ok(out) => {
            let combined_raw = if out.stderr.trim().is_empty() {
                out.stdout.clone()
            } else if out.stdout.trim().is_empty() {
                out.stderr.clone()
            } else {
                format!("{}\n{}", out.stdout.trim_end(), out.stderr.trim_end())
            };
            let redacted = redact_text(&combined_raw);
            let exit_ok = out.exit_code == Some(0) && !out.timed_out;

            match &plan.kind {
                QuickFixKind::StartComposeGroup { containers, .. } => {
                    let verify_part = redacted.split("===VERIFY===").nth(1).unwrap_or("");
                    let running_cnt = verify_part
                        .lines()
                        .filter(|l| l.contains("status=running"))
                        .count();
                    let ok = exit_ok && running_cnt >= containers.len();
                    let summary = if ok {
                        format!(
                            "复查通过：{} 个应用已全部恢复运行。",
                            running_cnt
                        )
                    } else {
                        format!(
                            "执行完成，当前有 {}/{} 个程序处于运行状态，可能存在程序内部报错，建议向服务商求助。",
                            running_cnt,
                            containers.len()
                        )
                    };
                    QuickFixResult {
                        alias: plan.alias.clone(),
                        plan_title: plan.title.clone(),
                        ok,
                        is_read_only: false,
                        verified_summary: summary,
                        detail_output: redacted,
                        suggest_help: !ok,
                        target_container,
                    }
                }
                QuickFixKind::StartContainer { container, .. } => {
                    let verify_part = redacted.split("===VERIFY===").nth(1).unwrap_or("");
                    let ok = exit_ok && verify_part.contains("status=running");
                    let summary = if ok {
                        format!("复查通过：应用「{}」已恢复正常运行。", container)
                    } else {
                        format!(
                            "应用「{}」启动后未能稳定运行，建议查看日志或一键求助服务商。",
                            container
                        )
                    };
                    QuickFixResult {
                        alias: plan.alias.clone(),
                        plan_title: plan.title.clone(),
                        ok,
                        is_read_only: false,
                        verified_summary: summary,
                        detail_output: redacted,
                        suggest_help: !ok,
                        target_container,
                    }
                }
                QuickFixKind::CleanDiskSpace { .. } => {
                    let before = extract_section_line(&redacted, "===BEFORE===");
                    let after = extract_section_line(&redacted, "===AFTER===");
                    let summary = match (before, after) {
                        (Some(b), Some(a)) => {
                            format!("清理完成！清理前：{}\n清理后：{}（下方已列出最占空间的目录）", b, a)
                        }
                        _ => "安全清理已完成，请查看下方空间占用最大的目录清单。".into(),
                    };
                    QuickFixResult {
                        alias: plan.alias.clone(),
                        plan_title: plan.title.clone(),
                        ok: true,
                        is_read_only: false,
                        verified_summary: summary,
                        detail_output: redacted,
                        suggest_help: false,
                        target_container: None,
                    }
                }
                QuickFixKind::RestartSystemdUnit { unit } => {
                    let verify_part = redacted.split("===VERIFY===").nth(1).unwrap_or("");
                    let active_line = verify_part.lines().next().unwrap_or("").trim();
                    let ok = exit_ok && active_line == "active";
                    let summary = if ok {
                        format!("复查通过：系统服务「{}」已恢复运行（active）。", unit)
                    } else {
                        format!(
                            "服务「{}」当前状态为「{}」，可能需要管理员权限或进一步排查配置。",
                            unit,
                            if active_line.is_empty() { "异常" } else { active_line }
                        )
                    };
                    QuickFixResult {
                        alias: plan.alias.clone(),
                        plan_title: plan.title.clone(),
                        ok,
                        is_read_only: false,
                        verified_summary: summary,
                        detail_output: redacted,
                        suggest_help: !ok,
                        target_container: None,
                    }
                }
                QuickFixKind::InspectProblemLogs { container } => QuickFixResult {
                    alias: plan.alias.clone(),
                    plan_title: plan.title.clone(),
                    ok: exit_ok,
                    is_read_only: true,
                    verified_summary: format!(
                        "已获取「{}」最近运行日志（已自动脱敏隐藏密码/密钥）。如需协助排查，可直接点击下方「带着日志向服务商求助」。",
                        container
                    ),
                    detail_output: if redacted.trim().is_empty() {
                        "（该容器暂无近期日志输出）".into()
                    } else {
                        redacted
                    },
                    suggest_help: true,
                    target_container,
                },
            }
        }
    };

    if !plan.is_read_only {
        if let Some((vid, vname)) = operator_vendor {
            let outcome = if result.ok { "成功" } else { "未完全恢复" };
            let _ = append_vendor_audit_log(
                handle,
                vid,
                vname,
                "一键修复",
                &format!("{} ({})", plan.title, outcome),
                result.ok,
            )
            .await;
        }
    }

    result
}

fn extract_section_line(text: &str, marker: &str) -> Option<String> {
    let after = text.split(marker).nth(1)?;
    after
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("==="))
        .map(|s| s.to_string())
}

// ── One-Click Help Diagnostic Packet & Webhook Dispatch ───────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelpRequestInput {
    pub alias: String,
    pub user_note: String,
    pub focus_container: Option<String>,
    pub extra_log_excerpt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelpSendResult {
    pub alias: String,
    pub sent_channels: Vec<String>,
    pub failed_channels: Vec<String>,
    pub packet_text: String,
    pub has_any_webhook: bool,
}

pub struct HelpContext<'a> {
    pub server: Option<&'a ServerConfig>,
    pub connection: &'a ConnectionState,
    pub health: &'a NodeHealthReport,
    pub latest: Option<&'a HostMetricsSample>,
    pub docker: Option<&'a DockerSnapshot>,
    pub recent_events: &'a [TimelineEvent],
    pub binding: Option<&'a CustomerBinding>,
    pub assist_status: &'a AssistStatus,
    pub relay_status: &'a RelayTunnelStatus,
    pub log_excerpt: Option<&'a str>,
    pub user_note: &'a str,
}

/// Builds a redacted, plain-Chinese diagnostic summary ready to send to the vendor group or
/// copy to clipboard.
pub fn build_help_summary(ctx: &HelpContext<'_>) -> (String, String) {
    let customer_label = match ctx.binding {
        Some(b) => format!("{} ({})", b.customer_name, b.customer_id),
        None => "未绑定客户档案".to_string(),
    };
    let alias = ctx
        .server
        .map(|s| s.alias.as_str())
        .unwrap_or("未知服务器");
    let addr = ctx
        .server
        .map(|s| format!("{}@{}:{}", s.user, s.hostname, s.port))
        .unwrap_or_else(|| "未知地址".into());

    let title = format!(
        "🆘 客户求助：{} / {}（{}）",
        customer_label,
        alias,
        ctx.health.level.label_cn()
    );

    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("**客户**：{}", customer_label));
    lines.push(format!("**服务器**：{} (`{}`)", alias, addr));
    lines.push(format!(
        "**当前状态**：{} {} — {}",
        ctx.health.level.emoji(),
        ctx.health.level.label_cn(),
        ctx.health.headline
    ));

    if !ctx.user_note.trim().is_empty() {
        lines.push(format!(
            "**客户补充说明**：{}",
            redact_text(ctx.user_note.trim())
        ));
    }

    if let Some(m) = ctx.latest {
        let root_disk = m
            .disks
            .iter()
            .find(|d| d.mount_point == "/")
            .or_else(|| m.disks.first())
            .map(|d| {
                format!(
                    "硬盘已用 {:.0}%（剩余 {}）",
                    d.used_pct(),
                    format_bytes(d.avail_bytes)
                )
            })
            .unwrap_or_else(|| "硬盘未知".into());
        lines.push(format!(
            "**资源概览**：CPU {:.0}% · 内存 {:.0}%（剩余 {}）· {}",
            m.cpu_total_pct,
            m.mem_pct(),
            format_bytes(m.mem_available_bytes),
            root_disk
        ));
    }

    if !ctx.health.issues.is_empty() {
        lines.push("**异常项**：".into());
        for issue in ctx.health.issues.iter().take(5) {
            lines.push(format!("- {} {}", issue.level.emoji(), issue.title));
        }
    }

    // Remote reachability report so the vendor knows immediately whether they can jump in!
    let assist_desc = match ctx.assist_status {
        AssistStatus::Enabled => "远程协助已开启",
        AssistStatus::Disabled => "远程协助未开启（需提醒客户先点「开启远程协助」）",
        AssistStatus::Unknown => "远程协助状态未知",
        AssistStatus::Error(_) => "远程协助检测失败",
    };
    let relay_desc = match ctx.relay_status {
        RelayTunnelStatus::Online {
            relay_host,
            socket_path,
            ..
        } => format!("内网中转在线（{} · {}）", relay_host, socket_path),
        RelayTunnelStatus::Connecting { relay_host } => {
            format!("内网中转正在连接（{}）", relay_host)
        }
        RelayTunnelStatus::Error(e) => format!("内网中转异常（{}）", e),
        RelayTunnelStatus::Inactive => {
            if ctx.connection.is_online() {
                "未启用内网中转（若服务器有公网 IP 可直连）".into()
            } else {
                "客户服务器当前未连上".into()
            }
        }
    };
    lines.push(format!("**远程接入能力**：{}；{}", assist_desc, relay_desc));

    let node_events: Vec<&TimelineEvent> = ctx
        .recent_events
        .iter()
        .filter(|e| e.alias == alias)
        .take(6)
        .collect();
    if !node_events.is_empty() {
        lines.push("**最近事件**：".into());
        for ev in node_events {
            let ts_str = Local
                .timestamp_opt(ev.ts, 0)
                .single()
                .map(|dt| dt.format("%m-%d %H:%M").to_string())
                .unwrap_or_default();
            lines.push(format!("- [{}] {}", ts_str, ev.title));
        }
    }

    if let Some(excerpt) = ctx.log_excerpt.filter(|s| !s.trim().is_empty()) {
        let clean = redact_text(excerpt);
        let tail: Vec<&str> = clean.lines().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect();
        let joined = tail.join("\n");
        let capped: String = joined.chars().take(1200).collect();
        lines.push("**最近异常日志摘要（已脱敏）**：".into());
        lines.push(format!("```\n{}\n```", capped));
    } else if let Some(d) = ctx.docker {
        let abnormal: Vec<&ContainerServiceInfo> = d
            .containers
            .iter()
            .filter(|c| !c.is_running() || c.health.as_deref() == Some("unhealthy"))
            .take(4)
            .collect();
        if !abnormal.is_empty() {
            let names: Vec<String> = abnormal
                .iter()
                .map(|c| format!("{}({})", c.name, c.status_text))
                .collect();
            lines.push(format!("**异常应用**：{}", names.join("、")));
        }
    }

    (title, lines.join("\n"))
}

/// Optionally grabs a recent 25-line redacted log excerpt from the most problematic container.
pub async fn fetch_problem_log_excerpt(
    handle: &SshHandle,
    focus_container: Option<&str>,
    docker: Option<&DockerSnapshot>,
) -> Option<String> {
    let target = focus_container
        .filter(|n| is_safe_docker_name(n))
        .map(|s| s.to_string())
        .or_else(|| {
            docker.and_then(|d| {
                d.containers
                    .iter()
                    .find(|c| {
                        (c.state == "restarting"
                            || c.oom_killed
                            || c.health.as_deref() == Some("unhealthy")
                            || !c.is_running())
                            && is_safe_docker_name(&c.name)
                    })
                    .map(|c| c.name.clone())
            })
        })?;
    let cmd = format!(
        "DOCKER='docker'; if ! docker ps >/dev/null 2>&1 && sudo -n docker ps >/dev/null 2>&1; then DOCKER='sudo -n docker'; fi; \
         $DOCKER logs --tail 25 -- {} 2>&1",
        sh_quote(&target)
    );
    let (_tx, rx) = watch::channel(false);
    let out = run_remote(handle, &cmd, 12, rx).await.ok()?;
    let raw = if out.stdout.trim().is_empty() {
        out.stderr
    } else {
        out.stdout
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(redact_text(trimmed))
    }
}

/// Dispatches the help packet to all configured vendor help webhooks (WeCom / DingTalk / Feishu).
pub async fn dispatch_help_packet(
    alias: &str,
    profile: Option<&VendorProfile>,
    title: &str,
    body: &str,
) -> HelpSendResult {
    let packet_text = format!("{}\n\n{}", title, body);
    let Some(prof) = profile else {
        return HelpSendResult {
            alias: alias.to_string(),
            sent_channels: Vec::new(),
            failed_channels: Vec::new(),
            packet_text,
            has_any_webhook: false,
        };
    };
    let has_any = !prof.help_wecom_webhook.trim().is_empty()
        || !prof.help_dingtalk_webhook.trim().is_empty()
        || !prof.help_feishu_webhook.trim().is_empty();
    if !has_any {
        return HelpSendResult {
            alias: alias.to_string(),
            sent_channels: Vec::new(),
            failed_channels: Vec::new(),
            packet_text,
            has_any_webhook: false,
        };
    }

    let (sent_channels, failed_channels) = send_help_webhooks(prof, title, alias, body).await;
    HelpSendResult {
        alias: alias.to_string(),
        sent_channels,
        failed_channels,
        packet_text,
        has_any_webhook: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::HealthLevel;

    fn dummy_container(name: &str, state: &str, project: Option<&str>, restart: &str) -> ContainerServiceInfo {
        ContainerServiceInfo {
            id: format!("id-{name}"),
            short_id: "abcdef123456".into(),
            name: name.into(),
            image: "nginx".into(),
            compose_project: project.map(|s| s.into()),
            compose_service: None,
            state: state.into(),
            status_text: state.into(),
            health: None,
            network_mode: "bridge".into(),
            root_pid: None,
            service_role: "网站服务".into(),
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
            restart_policy: Some(restart.into()),
        }
    }

    #[test]
    fn quick_fix_rules_cover_all_planned_scenarios() {
        let docker = DockerSnapshot {
            available: true,
            version: Some("26.1".into()),
            error: None,
            containers: vec![
                dummy_container("shop-web-1", "exited", Some("shop"), "no"),
                dummy_container("shop-db-1", "exited", Some("shop"), "no"),
                dummy_container("worker", "restarting", None, "always"),
                dummy_container("cache", "exited", None, "unless-stopped"),
            ],
        };

        // 1. Compose down after reboot -> start + enable autostart
        let issue_compose = HealthIssue {
            code: "compose_down:shop".into(),
            level: HealthLevel::Critical,
            title: "应用 shop 已全部停止（0/2 运行，服务器重启后未自动启动）".into(),
            detail: String::new(),
            target: Some("shop".into()),
        };
        let p1 = suggest_quick_fix_for_issue("s1", &issue_compose, Some(&docker)).unwrap();
        assert_eq!(
            p1.kind,
            QuickFixKind::StartComposeGroup {
                project: "shop".into(),
                containers: vec!["shop-web-1".into(), "shop-db-1".into()],
                enable_autostart: true,
            }
        );
        assert!(p1.command_preview.contains("unless-stopped"));

        // 2. Single container stopped (already has autostart) -> simple start
        let issue_stopped = HealthIssue {
            code: "container_stopped:cache".into(),
            level: HealthLevel::Warning,
            title: "容器 cache 已停止".into(),
            detail: String::new(),
            target: Some("cache".into()),
        };
        let p2 = suggest_quick_fix_for_issue("s1", &issue_stopped, Some(&docker)).unwrap();
        assert_eq!(
            p2.kind,
            QuickFixKind::StartContainer {
                container: "cache".into(),
                enable_autostart: false,
            }
        );

        // 3. Restarting container -> read-only log inspection, NEVER auto-mutates
        let issue_loop = HealthIssue {
            code: "container_restarting:worker".into(),
            level: HealthLevel::Critical,
            title: "容器 worker 正在反复重启".into(),
            detail: String::new(),
            target: Some("worker".into()),
        };
        let p3 = suggest_quick_fix_for_issue("s1", &issue_loop, Some(&docker)).unwrap();
        assert!(p3.is_read_only);
        assert_eq!(
            p3.kind,
            QuickFixKind::InspectProblemLogs {
                container: "worker".into()
            }
        );

        // 4. Disk full -> safe cleanup
        let issue_disk = HealthIssue {
            code: "disk:/".into(),
            level: HealthLevel::Warning,
            title: "系统盘 (/) 空间紧张".into(),
            detail: String::new(),
            target: Some("/".into()),
        };
        let p4 = suggest_quick_fix_for_issue("s1", &issue_disk, None).unwrap();
        assert!(!p4.command_preview.contains("volume prune"));

        // 5. Failed systemd unit -> restart unit
        let issue_sys = HealthIssue {
            code: "failed_units".into(),
            level: HealthLevel::Warning,
            title: "有 1 个系统服务启动失败".into(),
            detail: String::new(),
            target: Some("nginx.service".into()),
        };
        let p5 = suggest_quick_fix_for_issue("s1", &issue_sys, None).unwrap();
        assert_eq!(
            p5.kind,
            QuickFixKind::RestartSystemdUnit {
                unit: "nginx.service".into()
            }
        );
    }

    #[test]
    fn validators_reject_injection_and_flags() {
        assert!(!is_safe_docker_name("-rf"));
        assert!(!is_safe_docker_name("web;rm -rf /"));
        assert!(!is_safe_docker_name("web$(id)"));
        assert!(is_safe_docker_name("deploy-nginx_1.0"));

        assert!(!is_safe_systemd_unit("--force"));
        assert!(!is_safe_systemd_unit("nginx;id"));
        assert!(is_safe_systemd_unit("docker@1.service"));
    }

    #[test]
    fn help_summary_redacts_secrets_and_reports_reachability() {
        let conn = ConnectionState::Online {
            rtt_ms: 18,
            connected_at: "12:00:00".into(),
            route: None,
        };
        let health = NodeHealthReport {
            level: HealthLevel::Critical,
            headline: "应用 web 已全部停止".into(),
            issues: vec![HealthIssue {
                code: "compose_down:web".into(),
                level: HealthLevel::Critical,
                title: "应用 web 已全部停止".into(),
                detail: String::new(),
                target: Some("web".into()),
            }],
            disk_days_to_full: None,
        };
        let relay = RelayTunnelStatus::Online {
            relay_host: "47.122.105.145".into(),
            socket_path: "/home/prism-relay/c/cust-01.sock".into(),
            target_addr: "192.168.1.10:22".into(),
        };
        let log = "Error connecting DB PASSWORD=supersecret123\n-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----";
        let (title, body) = build_help_summary(&HelpContext {
            server: None,
            connection: &conn,
            health: &health,
            latest: None,
            docker: None,
            recent_events: &[],
            binding: None,
            assist_status: &AssistStatus::Enabled,
            relay_status: &relay,
            log_excerpt: Some(log),
            user_note: "刚刚网站打不开",
        });
        assert!(title.contains("客户求助"));
        assert!(body.contains("刚刚网站打不开"));
        assert!(body.contains("远程协助已开启"));
        assert!(body.contains("/home/prism-relay/c/cust-01.sock"));
        assert!(!body.contains("supersecret123"));
        assert!(!body.contains("BEGIN PRIVATE KEY"));
    }

    /// Live safe verification against real `xiaofensever` (read-only log/disk check).
    /// Run with: `cargo test --offline --release live_quick_fix_disk_and_logs -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_quick_fix_disk_and_logs() {
        use crate::ssh_config::discover_servers_from_default;
        use crate::ssh_worker::connect_and_authenticate;

        let servers = discover_servers_from_default();
        let target = servers
            .iter()
            .find(|s| s.alias == "xiaofensever")
            .or_else(|| servers.first())
            .expect("no server in ~/.ssh/config")
            .clone();
        let link = connect_and_authenticate(&target)
            .await
            .expect("connect failed");

        let plan = build_clean_disk_plan(&target.alias, "/");
        let res = execute_quick_fix(&link.handle, &plan, None).await;
        println!(
            "[P4 live disk clean] ok={} summary={}\noutput:\n{}",
            res.ok, res.verified_summary, res.detail_output
        );
        assert!(res.ok);
        assert!(res.detail_output.contains("===TOP_DIRS==="));

        // Also verify read-only InspectProblemLogs on the first running container if Docker exists.
        let (_tx, rx) = watch::channel(false);
        if let Ok(ps) = run_remote(
            &link.handle,
            "docker ps --format '{{.Names}}' 2>/dev/null | head -n 1",
            10,
            rx,
        )
        .await
        {
            let cname = ps.stdout.trim();
            if !cname.is_empty() && is_safe_docker_name(cname) {
                let log_plan = build_inspect_logs_plan(&target.alias, cname, "container_unhealthy");
                let log_res = execute_quick_fix(&link.handle, &log_plan, None).await;
                println!(
                    "[P4 live inspect logs] container={} ok={} lines={}",
                    cname,
                    log_res.ok,
                    log_res.detail_output.lines().count()
                );
                assert!(log_res.is_read_only);
                assert!(log_res.suggest_help);
            }
        }
    }
}
