//! Alerting engine: deduplication, recovery tracking, OS desktop notifications, and
//! WeCom (企业微信) / DingTalk (钉钉) / Feishu (飞书) webhook dispatch.

use crate::agent::config::config_dir;
use crate::health::HealthThresholds;
use crate::model::{
    AlertChannelKind, ConnectionState, DockerSnapshot, HealthLevel, NodeHealthReport,
    TimelineEvent,
};
use base64::Engine as _;
use chrono::Local;
use hmac::{Hmac, KeyInit, Mac};
use rig_reqwest::reqwest;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertSettings {
    pub desktop_enabled: bool,
    pub notify_warning: bool,
    pub cooldown_mins: u64,
    pub thresholds: HealthThresholds,
    pub wecom_webhook: String,
    pub dingtalk_webhook: String,
    pub dingtalk_secret: String,
    pub feishu_webhook: String,
    pub feishu_secret: String,
}

impl Default for AlertSettings {
    fn default() -> Self {
        Self {
            desktop_enabled: true,
            notify_warning: true,
            cooldown_mins: 30,
            thresholds: HealthThresholds::default(),
            wecom_webhook: String::new(),
            dingtalk_webhook: String::new(),
            dingtalk_secret: String::new(),
            feishu_webhook: String::new(),
            feishu_secret: String::new(),
        }
    }
}

impl AlertSettings {
    fn file_path() -> Option<PathBuf> {
        config_dir().map(|d| d.join("alerts.json"))
    }

    pub fn load() -> Self {
        Self::file_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::file_path().ok_or("无法定位配置目录")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_private_file(&path, &json).map_err(|e| format!("保存告警配置失败: {}", e))
    }

    #[allow(dead_code)]
    pub fn has_any_webhook(&self) -> bool {
        !self.wecom_webhook.trim().is_empty()
            || !self.dingtalk_webhook.trim().is_empty()
            || !self.feishu_webhook.trim().is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct AlertNotification {
    pub alias: String,
    pub level: HealthLevel,
    pub is_recovery: bool,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone)]
struct ActiveAlert {
    level: HealthLevel,
    title: String,
    notified: bool,
    last_notified_ts: i64,
}

/// Stateful transition tracker producing timeline events and deduplicated notifications.
#[derive(Default)]
pub struct AlertManager {
    /// `(alias, issue_code)` -> active alert record
    active: HashMap<(String, String), ActiveAlert>,
    /// `alias` -> last known online status (`Some(true)` = online, `Some(false)` = offline)
    last_online: HashMap<String, bool>,
    /// `alias` -> `(container_name -> state)` for recording container start/stop transitions
    last_containers: HashMap<String, HashMap<String, String>>,
}

#[derive(Default)]
pub struct AlertTransitionOutput {
    pub events: Vec<TimelineEvent>,
    pub notifications: Vec<AlertNotification>,
}

impl AlertManager {
    pub fn process_connection_change(
        &mut self,
        alias: &str,
        state: &ConnectionState,
        now_ts: i64,
        next_id: &mut impl FnMut() -> u64,
    ) -> Option<TimelineEvent> {
        let online = state.is_online();
        let prev = self.last_online.insert(alias.to_string(), online);
        match (prev, online) {
            (Some(false), true) => Some(TimelineEvent {
                id: next_id(),
                ts: now_ts,
                alias: alias.to_string(),
                level: HealthLevel::Healthy,
                kind: "online".into(),
                code: "conn_online".into(),
                title: format!("服务器 {} 已恢复上线", alias),
                detail: state.short_label(),
                resolved: true,
            }),
            (Some(true), false) if !matches!(state, ConnectionState::Connecting) => {
                Some(TimelineEvent {
                    id: next_id(),
                    ts: now_ts,
                    alias: alias.to_string(),
                    level: HealthLevel::Warning,
                    kind: "offline".into(),
                    code: "conn_offline".into(),
                    title: format!("服务器 {} 连接中断", alias),
                    detail: state
                        .detail_message()
                        .unwrap_or("SSH 连接断开")
                        .to_string(),
                    resolved: false,
                })
            }
            _ => None,
        }
    }

    pub fn process_docker_transitions(
        &mut self,
        alias: &str,
        docker: &DockerSnapshot,
        now_ts: i64,
        next_id: &mut impl FnMut() -> u64,
    ) -> Vec<TimelineEvent> {
        if !docker.available {
            return Vec::new();
        }
        let mut curr: HashMap<String, String> = HashMap::new();
        for c in &docker.containers {
            curr.insert(c.name.clone(), c.state.clone());
        }
        let Some(prev) = self.last_containers.insert(alias.to_string(), curr.clone()) else {
            return Vec::new(); // First observation establishes baseline without noisy burst
        };

        let mut events = Vec::new();
        for (name, new_state) in &curr {
            if let Some(old_state) = prev.get(name) {
                if old_state != new_state {
                    let (level, title, resolved) = if new_state == "running" {
                        (
                            HealthLevel::Healthy,
                            format!("容器 {} 已恢复运行", name),
                            true,
                        )
                    } else if new_state == "restarting" {
                        (
                            HealthLevel::Critical,
                            format!("容器 {} 进入重启状态", name),
                            false,
                        )
                    } else {
                        (
                            HealthLevel::Warning,
                            format!("容器 {} 状态变为 {}", name, new_state),
                            false,
                        )
                    };
                    events.push(TimelineEvent {
                        id: next_id(),
                        ts: now_ts,
                        alias: alias.to_string(),
                        level,
                        kind: "container".into(),
                        code: format!("container_state:{}", name),
                        title,
                        detail: format!("{} -> {}", old_state, new_state),
                        resolved,
                    });
                }
            }
        }
        events
    }

    pub fn process_health_report(
        &mut self,
        alias: &str,
        report: &NodeHealthReport,
        settings: &AlertSettings,
        now_ts: i64,
        next_id: &mut impl FnMut() -> u64,
    ) -> AlertTransitionOutput {
        let mut out = AlertTransitionOutput::default();
        let current_codes: HashSet<&str> = report.issues.iter().map(|i| i.code.as_str()).collect();
        let cooldown_secs = (settings.cooldown_mins as i64).saturating_mul(60);

        // 1. New or escalated issues
        for issue in &report.issues {
            // Brief offline blip under grace period doesn't fire a webhook alert yet
            if issue.code == "offline_brief" {
                continue;
            }
            let key = (alias.to_string(), issue.code.clone());
            let should_notify_level =
                issue.level == HealthLevel::Critical || settings.notify_warning;

            match self.active.get_mut(&key) {
                None => {
                    let notify = should_notify_level;
                    self.active.insert(
                        key,
                        ActiveAlert {
                            level: issue.level,
                            title: issue.title.clone(),
                            notified: notify,
                            last_notified_ts: if notify { now_ts } else { 0 },
                        },
                    );
                    out.events.push(TimelineEvent {
                        id: next_id(),
                        ts: now_ts,
                        alias: alias.to_string(),
                        level: issue.level,
                        kind: "alert_open".into(),
                        code: issue.code.clone(),
                        title: issue.title.clone(),
                        detail: issue.detail.clone(),
                        resolved: false,
                    });
                    if notify {
                        out.notifications.push(AlertNotification {
                            alias: alias.to_string(),
                            level: issue.level,
                            is_recovery: false,
                            title: format!("{} [{}] {}", issue.level.emoji(), alias, issue.title),
                            body: issue.detail.clone(),
                        });
                    }
                }
                Some(prev) => {
                    let escalated = issue.level > prev.level;
                    let cooldown_passed = cooldown_secs > 0
                        && prev.notified
                        && now_ts.saturating_sub(prev.last_notified_ts) >= cooldown_secs;
                    prev.title = issue.title.clone();
                    if escalated {
                        prev.level = issue.level;
                        out.events.push(TimelineEvent {
                            id: next_id(),
                            ts: now_ts,
                            alias: alias.to_string(),
                            level: issue.level,
                            kind: "alert_open".into(),
                            code: issue.code.clone(),
                            title: format!("级别升级: {}", issue.title),
                            detail: issue.detail.clone(),
                            resolved: false,
                        });
                        if should_notify_level {
                            prev.notified = true;
                            prev.last_notified_ts = now_ts;
                            out.notifications.push(AlertNotification {
                                alias: alias.to_string(),
                                level: issue.level,
                                is_recovery: false,
                                title: format!(
                                    "{} [{}] {}",
                                    issue.level.emoji(),
                                    alias,
                                    issue.title
                                ),
                                body: issue.detail.clone(),
                            });
                        }
                    } else if cooldown_passed && should_notify_level {
                        // Do not re-spam on low-priority reminders like reboot_required
                        if issue.code != "reboot_required" {
                            prev.last_notified_ts = now_ts;
                            out.notifications.push(AlertNotification {
                                alias: alias.to_string(),
                                level: issue.level,
                                is_recovery: false,
                                title: format!(
                                    "{} [{}] 持续异常：{}",
                                    issue.level.emoji(),
                                    alias,
                                    issue.title
                                ),
                                body: issue.detail.clone(),
                            });
                        }
                    }
                }
            }
        }

        // 2. Resolved issues for this node
        let resolved_keys: Vec<(String, String)> = self
            .active
            .keys()
            .filter(|(a, code)| a == alias && !current_codes.contains(code.as_str()))
            .cloned()
            .collect();

        for key in resolved_keys {
            if let Some(old) = self.active.remove(&key) {
                out.events.push(TimelineEvent {
                    id: next_id(),
                    ts: now_ts,
                    alias: alias.to_string(),
                    level: HealthLevel::Healthy,
                    kind: "alert_resolved".into(),
                    code: key.1,
                    title: format!("已恢复: {}", old.title),
                    detail: "问题已消除，指标恢复正常。".into(),
                    resolved: true,
                });
                if old.notified {
                    out.notifications.push(AlertNotification {
                        alias: alias.to_string(),
                        level: HealthLevel::Healthy,
                        is_recovery: true,
                        title: format!("✅ [{}] 已恢复：{}", alias, old.title),
                        body: "服务器该项异常已消除，恢复正常状态。".into(),
                    });
                }
            }
        }

        out
    }

    pub fn remove_node(&mut self, alias: &str) {
        self.active.retain(|(a, _), _| a != alias);
        self.last_online.remove(alias);
        self.last_containers.remove(alias);
    }

    #[allow(dead_code)]
    pub fn active_count(&self) -> usize {
        self.active.len()
    }
}

/// Dispatches an alert to desktop notification + configured webhooks (when `send_webhooks` is true).
pub async fn dispatch_notification(
    settings: &AlertSettings,
    notif: &AlertNotification,
    send_webhooks: bool,
) {
    if settings.desktop_enabled {
        send_desktop_notification(&notif.title, &notif.body, notif.level == HealthLevel::Critical)
            .await;
    }
    if !send_webhooks {
        return;
    }

    let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let client = match build_webhook_client() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("构建告警 HTTP 客户端失败: {}", e);
            return;
        }
    };

    if !settings.wecom_webhook.trim().is_empty() {
        if let Err(e) =
            send_wecom(&client, settings.wecom_webhook.trim(), notif, &now_str).await
        {
            tracing::warn!("企业微信推送失败: {}", e);
        }
    }
    if !settings.dingtalk_webhook.trim().is_empty() {
        if let Err(e) = send_dingtalk(
            &client,
            settings.dingtalk_webhook.trim(),
            settings.dingtalk_secret.trim(),
            notif,
            &now_str,
        )
        .await
        {
            tracing::warn!("钉钉推送失败: {}", e);
        }
    }
    if !settings.feishu_webhook.trim().is_empty() {
        if let Err(e) = send_feishu(
            &client,
            settings.feishu_webhook.trim(),
            settings.feishu_secret.trim(),
            notif,
            &now_str,
        )
        .await
        {
            tracing::warn!("飞书推送失败: {}", e);
        }
    }
}

pub async fn send_test_notification(
    channel: AlertChannelKind,
    settings: &AlertSettings,
) -> Result<String, String> {
    let notif = AlertNotification {
        alias: "PrismDock 测试".into(),
        level: HealthLevel::Healthy,
        is_recovery: false,
        title: "🔔 PrismDock 告警通道测试成功".into(),
        body: "这是一条来自棱镜监控的测试消息，收到说明推送通道配置正常。".into(),
    };
    let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    match channel {
        AlertChannelKind::Desktop => {
            send_desktop_notification(&notif.title, &notif.body, false).await;
            Ok("已发送本机桌面测试通知".into())
        }
        AlertChannelKind::WeCom => {
            let url = settings.wecom_webhook.trim();
            if url.is_empty() {
                return Err("请先填写企业微信机器人 Webhook 地址".into());
            }
            let client = build_webhook_client()?;
            send_wecom(&client, url, &notif, &now_str).await?;
            Ok("企业微信测试消息发送成功 ✓".into())
        }
        AlertChannelKind::DingTalk => {
            let url = settings.dingtalk_webhook.trim();
            if url.is_empty() {
                return Err("请先填写钉钉机器人 Webhook 地址".into());
            }
            let client = build_webhook_client()?;
            send_dingtalk(
                &client,
                url,
                settings.dingtalk_secret.trim(),
                &notif,
                &now_str,
            )
            .await?;
            Ok("钉钉测试消息发送成功 ✓".into())
        }
        AlertChannelKind::Feishu => {
            let url = settings.feishu_webhook.trim();
            if url.is_empty() {
                return Err("请先填写飞书机器人 Webhook 地址".into());
            }
            let client = build_webhook_client()?;
            send_feishu(
                &client,
                url,
                settings.feishu_secret.trim(),
                &notif,
                &now_str,
            )
            .await?;
            Ok("飞书测试消息发送成功 ✓".into())
        }
    }
}

fn build_webhook_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .no_proxy() // CN webhook endpoints (qyapi.weixin.qq.com / oapi.dingtalk.com / open.feishu.cn) should go direct
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {}", e))
}

pub fn build_wecom_payload(notif: &AlertNotification, time_str: &str) -> serde_json::Value {
    let color = if notif.is_recovery {
        "info"
    } else if notif.level == HealthLevel::Critical {
        "warning"
    } else {
        "comment"
    };
    let content = format!(
        "### <font color=\"{}\">{}</font>\n> 服务器：**{}**\n> 详情：{}\n> 时间：{}",
        color, notif.title, notif.alias, notif.body, time_str
    );
    serde_json::json!({
        "msgtype": "markdown",
        "markdown": { "content": content }
    })
}

async fn send_wecom(
    client: &reqwest::Client,
    url: &str,
    notif: &AlertNotification,
    time_str: &str,
) -> Result<(), String> {
    let body = build_wecom_payload(notif, time_str);
    let resp = client
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("请求失败: {}", e))?;
    let status = resp.status();
    let txt = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {}: {}", status, txt));
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
        if let Some(code) = v.get("errcode").and_then(|c| c.as_i64()) {
            if code != 0 {
                let msg = v.get("errmsg").and_then(|m| m.as_str()).unwrap_or(&txt);
                return Err(format!("企业微信返回错误 ({}): {}", code, msg));
            }
        }
    }
    Ok(())
}

/// Sends a customer one-click help packet to all configured vendor help webhooks
/// (WeCom / DingTalk / Feishu). Returns `(sent_channel_names, failed_channel_messages)`.
pub async fn send_help_webhooks(
    profile: &crate::vendor::VendorProfile,
    title: &str,
    alias: &str,
    body: &str,
) -> (Vec<String>, Vec<String>) {
    let mut sent = Vec::new();
    let mut failed = Vec::new();
    let client = match build_webhook_client() {
        Ok(c) => c,
        Err(e) => {
            failed.push(e);
            return (sent, failed);
        }
    };
    let notif = AlertNotification {
        alias: alias.to_string(),
        level: HealthLevel::Critical,
        is_recovery: false,
        title: title.to_string(),
        body: body.to_string(),
    };
    let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    if !profile.help_wecom_webhook.trim().is_empty() {
        match send_wecom(&client, profile.help_wecom_webhook.trim(), &notif, &now_str).await {
            Ok(()) => sent.push("企业微信".into()),
            Err(e) => failed.push(format!("企业微信: {}", e)),
        }
    }
    if !profile.help_dingtalk_webhook.trim().is_empty() {
        match send_dingtalk(
            &client,
            profile.help_dingtalk_webhook.trim(),
            profile.help_dingtalk_secret.trim(),
            &notif,
            &now_str,
        )
        .await
        {
            Ok(()) => sent.push("钉钉".into()),
            Err(e) => failed.push(format!("钉钉: {}", e)),
        }
    }
    if !profile.help_feishu_webhook.trim().is_empty() {
        match send_feishu(
            &client,
            profile.help_feishu_webhook.trim(),
            profile.help_feishu_secret.trim(),
            &notif,
            &now_str,
        )
        .await
        {
            Ok(()) => sent.push("飞书".into()),
            Err(e) => failed.push(format!("飞书: {}", e)),
        }
    }
    (sent, failed)
}
pub fn sign_dingtalk_url(base_url: &str, secret: &str, timestamp_ms: i64) -> Result<String, String> {
    let mut parsed =
        url::Url::parse(base_url).map_err(|e| format!("钉钉 Webhook 地址无效: {}", e))?;
    if !secret.is_empty() {
        let string_to_sign = format!("{}\n{}", timestamp_ms, secret);
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
            .map_err(|e| format!("HMAC 初始化失败: {}", e))?;
        mac.update(string_to_sign.as_bytes());
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        parsed
            .query_pairs_mut()
            .append_pair("timestamp", &timestamp_ms.to_string())
            .append_pair("sign", &sig_b64);
    }
    Ok(parsed.to_string())
}

pub fn build_dingtalk_payload(notif: &AlertNotification, time_str: &str) -> serde_json::Value {
    let md = format!(
        "### {}\n\n- **服务器**：{}\n- **详情**：{}\n- **时间**：{}",
        notif.title, notif.alias, notif.body, time_str
    );
    serde_json::json!({
        "msgtype": "markdown",
        "markdown": {
            "title": notif.title,
            "text": md
        }
    })
}

async fn send_dingtalk(
    client: &reqwest::Client,
    url: &str,
    secret: &str,
    notif: &AlertNotification,
    time_str: &str,
) -> Result<(), String> {
    let ts_ms = Local::now().timestamp_millis();
    let final_url = sign_dingtalk_url(url, secret, ts_ms)?;
    let body = build_dingtalk_payload(notif, time_str);
    let resp = client
        .post(&final_url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("请求失败: {}", e))?;
    let status = resp.status();
    let txt = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {}: {}", status, txt));
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
        if let Some(code) = v.get("errcode").and_then(|c| c.as_i64()) {
            if code != 0 {
                let msg = v.get("errmsg").and_then(|m| m.as_str()).unwrap_or(&txt);
                return Err(format!("钉钉返回错误 ({}): {}", code, msg));
            }
        }
    }
    Ok(())
}

/// Computes Feishu custom-bot HMAC-SHA256 signature (`key = "{timestamp}\n{secret}"`, empty message).
pub fn compute_feishu_sign(secret: &str, timestamp_secs: i64) -> Result<String, String> {
    let key = format!("{}\n{}", timestamp_secs, secret);
    let mut mac =
        HmacSha256::new_from_slice(key.as_bytes()).map_err(|e| format!("HMAC 失败: {}", e))?;
    mac.update(b"");
    Ok(base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes()))
}

pub fn build_feishu_payload(
    notif: &AlertNotification,
    time_str: &str,
    secret: &str,
    timestamp_secs: i64,
) -> Result<serde_json::Value, String> {
    let template = if notif.is_recovery {
        "green"
    } else if notif.level == HealthLevel::Critical {
        "red"
    } else {
        "orange"
    };
    let mut payload = serde_json::json!({
        "msg_type": "interactive",
        "card": {
            "header": {
                "title": { "tag": "plain_text", "content": notif.title },
                "template": template
            },
            "elements": [
                {
                    "tag": "div",
                    "text": {
                        "tag": "lark_md",
                        "content": format!("**服务器**：{}\n**详情**：{}\n**时间**：{}", notif.alias, notif.body, time_str)
                    }
                }
            ]
        }
    });
    if !secret.is_empty() {
        let sign = compute_feishu_sign(secret, timestamp_secs)?;
        payload["timestamp"] = serde_json::json!(timestamp_secs.to_string());
        payload["sign"] = serde_json::json!(sign);
    }
    Ok(payload)
}

async fn send_feishu(
    client: &reqwest::Client,
    url: &str,
    secret: &str,
    notif: &AlertNotification,
    time_str: &str,
) -> Result<(), String> {
    let ts_secs = Local::now().timestamp();
    let body = build_feishu_payload(notif, time_str, secret, ts_secs)?;
    let resp = client
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("请求失败: {}", e))?;
    let status = resp.status();
    let txt = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {}: {}", status, txt));
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
        let code = v
            .get("code")
            .or_else(|| v.get("StatusCode"))
            .and_then(|c| c.as_i64())
            .unwrap_or(0);
        if code != 0 {
            let msg = v
                .get("msg")
                .or_else(|| v.get("StatusMessage"))
                .and_then(|m| m.as_str())
                .unwrap_or(&txt);
            return Err(format!("飞书返回错误 ({}): {}", code, msg));
        }
    }
    Ok(())
}

/// Best-effort native OS desktop notification across Linux, macOS, and Windows.
pub async fn send_desktop_notification(title: &str, body: &str, is_critical: bool) {
    #[cfg(target_os = "linux")]
    {
        let urgency = if is_critical { "critical" } else { "normal" };
        let _ = tokio::process::Command::new("notify-send")
            .arg("-a")
            .arg("PrismDock")
            .arg("-u")
            .arg(urgency)
            .arg("--")
            .arg(title)
            .arg(body)
            .output()
            .await;
    }

    #[cfg(target_os = "macos")]
    {
        let _ = is_critical;
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            esc(body),
            esc(title)
        );
        let _ = tokio::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .output()
            .await;
    }

    #[cfg(target_os = "windows")]
    {
        let _ = is_critical;
        let xml_esc = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
                .replace('\'', "&apos;")
        };
        let t = xml_esc(title).replace('\'', "''");
        let b = xml_esc(body).replace('\'', "''");
        let ps = format!(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
             $xml = New-Object Windows.Data.Xml.Dom.XmlDocument; \
             $xml.LoadXml('<toast><visual><binding template=\"ToastText02\"><text id=\"1\">{t}</text><text id=\"2\">{b}</text></binding></visual></toast>'); \
             $toast = New-Object Windows.UI.Notifications.ToastNotification $xml; \
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('PrismDock').Show($toast)"
        );
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let _ = cmd
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .output()
            .await;
    }
}

fn write_private_file(path: &Path, content: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(content.as_bytes())?;
        drop(f);
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(path)?;
            f.write_all(content.as_bytes())?;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::HealthIssue;

    fn report_with(issues: Vec<HealthIssue>) -> NodeHealthReport {
        let level = issues
            .iter()
            .map(|i| i.level)
            .max()
            .unwrap_or(HealthLevel::Healthy);
        let headline = issues
            .first()
            .map(|i| i.title.clone())
            .unwrap_or_else(|| "一切正常".into());
        NodeHealthReport {
            level,
            headline,
            issues,
            disk_days_to_full: None,
        }
    }

    #[test]
    fn alert_manager_dedups_escalates_and_recovers() {
        let mut mgr = AlertManager::default();
        let settings = AlertSettings::default();
        let mut id = 1u64;
        let mut next_id = || {
            let v = id;
            id += 1;
            v
        };

        // 1. Warning opens -> 1 event + 1 notification
        let warn_rep = report_with(vec![HealthIssue {
            code: "disk:/".into(),
            level: HealthLevel::Warning,
            title: "系统盘空间紧张（87%）".into(),
            detail: "详情".into(),
            target: Some("/".into()),
        }]);
        let out1 = mgr.process_health_report("srv1", &warn_rep, &settings, 1000, &mut next_id);
        assert_eq!(out1.events.len(), 1);
        assert_eq!(out1.notifications.len(), 1);
        assert!(!out1.notifications[0].is_recovery);

        // 2. Repeated tick 10s later -> deduped (0 events, 0 notifications)
        let out2 = mgr.process_health_report("srv1", &warn_rep, &settings, 1010, &mut next_id);
        assert!(out2.events.is_empty());
        assert!(out2.notifications.is_empty());

        // 3. Escalate Warning -> Critical -> emits escalation notification
        let crit_rep = report_with(vec![HealthIssue {
            code: "disk:/".into(),
            level: HealthLevel::Critical,
            title: "系统盘即将写满（96%）".into(),
            detail: "严重".into(),
            target: Some("/".into()),
        }]);
        let out3 = mgr.process_health_report("srv1", &crit_rep, &settings, 1020, &mut next_id);
        assert_eq!(out3.events.len(), 1);
        assert_eq!(out3.notifications.len(), 1);
        assert_eq!(out3.notifications[0].level, HealthLevel::Critical);

        // 4. Issue clears -> emits recovery event + recovery notification
        let ok_rep = report_with(vec![]);
        let out4 = mgr.process_health_report("srv1", &ok_rep, &settings, 1050, &mut next_id);
        assert_eq!(out4.events.len(), 1);
        assert!(out4.events[0].resolved);
        assert_eq!(out4.notifications.len(), 1);
        assert!(out4.notifications[0].is_recovery);
        assert_eq!(mgr.active_count(), 0);
    }

    #[test]
    fn webhook_payloads_and_hmac_signatures() {
        let notif = AlertNotification {
            alias: "prod-1".into(),
            level: HealthLevel::Critical,
            is_recovery: false,
            title: "🔴 [prod-1] 磁盘即将写满".into(),
            body: "已用 96%".into(),
        };

        let wc = build_wecom_payload(&notif, "2026-12-22 10:00:00");
        assert_eq!(wc["msgtype"], "markdown");
        assert!(wc["markdown"]["content"].as_str().unwrap().contains("prod-1"));

        let dt_url = sign_dingtalk_url(
            "https://oapi.dingtalk.com/robot/send?access_token=abc",
            "SECtest123",
            1700000000000,
        )
        .unwrap();
        assert!(dt_url.contains("timestamp=1700000000000"));
        assert!(dt_url.contains("sign="));

        let dt = build_dingtalk_payload(&notif, "2026-12-22 10:00:00");
        assert_eq!(dt["msgtype"], "markdown");

        let fs = build_feishu_payload(&notif, "2026-12-22 10:00:00", "secret123", 1700000000)
            .unwrap();
        assert_eq!(fs["msg_type"], "interactive");
        assert_eq!(fs["card"]["header"]["template"], "red");
        assert_eq!(fs["timestamp"], "1700000000");
        assert!(!fs["sign"].as_str().unwrap().is_empty());
    }
}
