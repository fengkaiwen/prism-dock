//! Health verdict banner, 24h event timeline ("昨晚发生了什么"), and Alert Settings modal.

use crate::alerts::AlertSettings;
use crate::model::{
    AlertChannelKind, DockerSnapshot, HealthLevel, NodeHealthReport, TimelineEvent,
};
use crate::quick_fix::suggest_quick_fix_for_issue;
use crate::theme::{with_alpha, GlassPalette};
use crate::ui::{
    ghost_border_button, glass_card_style, glass_divider, labeled_field, modal_dialog_style,
    primary_filled_button, styled_text_input, tinted_pill, Message, MONO_FONT,
};
use chrono::{Local, TimeZone};
use iced::widget::{column, container, row, scrollable, space, text, Column};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

#[derive(Debug, Clone)]
pub struct AlertSettingsModalState {
    pub desktop_enabled: bool,
    pub notify_warning: bool,
    pub cooldown_mins: String,
    pub disk_warn_pct: String,
    pub disk_crit_pct: String,
    pub mem_avail_warn_pct: String,
    pub offline_grace_secs: String,
    pub wecom_webhook: String,
    pub dingtalk_webhook: String,
    pub dingtalk_secret: String,
    pub feishu_webhook: String,
    pub feishu_secret: String,
    pub test_feedback: Option<(bool, String)>,
}

impl AlertSettingsModalState {
    pub fn from_settings(s: &AlertSettings) -> Self {
        Self {
            desktop_enabled: s.desktop_enabled,
            notify_warning: s.notify_warning,
            cooldown_mins: s.cooldown_mins.to_string(),
            disk_warn_pct: format!("{:.0}", s.thresholds.disk_warn_pct),
            disk_crit_pct: format!("{:.0}", s.thresholds.disk_crit_pct),
            mem_avail_warn_pct: format!("{:.0}", s.thresholds.mem_avail_warn_pct),
            offline_grace_secs: s.thresholds.offline_grace_secs.to_string(),
            wecom_webhook: s.wecom_webhook.clone(),
            dingtalk_webhook: s.dingtalk_webhook.clone(),
            dingtalk_secret: s.dingtalk_secret.clone(),
            feishu_webhook: s.feishu_webhook.clone(),
            feishu_secret: s.feishu_secret.clone(),
            test_feedback: None,
        }
    }

    pub fn to_settings(&self, base: &AlertSettings) -> AlertSettings {
        let mut out = base.clone();
        out.desktop_enabled = self.desktop_enabled;
        out.notify_warning = self.notify_warning;
        if let Ok(v) = self.cooldown_mins.trim().parse::<u64>() {
            out.cooldown_mins = v.min(1440);
        }
        if let Ok(v) = self.disk_warn_pct.trim().parse::<f32>() {
            out.thresholds.disk_warn_pct = v.clamp(50.0, 98.0);
        }
        if let Ok(v) = self.disk_crit_pct.trim().parse::<f32>() {
            out.thresholds.disk_crit_pct = v.clamp(out.thresholds.disk_warn_pct, 99.5);
        }
        if let Ok(v) = self.mem_avail_warn_pct.trim().parse::<f32>() {
            out.thresholds.mem_avail_warn_pct = v.clamp(2.0, 40.0);
            out.thresholds.mem_avail_crit_pct = (out.thresholds.mem_avail_warn_pct * 0.5).max(1.0);
        }
        if let Ok(v) = self.offline_grace_secs.trim().parse::<i64>() {
            out.thresholds.offline_grace_secs = v.clamp(10, 600);
        }
        out.wecom_webhook = self.wecom_webhook.trim().to_string();
        out.dingtalk_webhook = self.dingtalk_webhook.trim().to_string();
        out.dingtalk_secret = self.dingtalk_secret.trim().to_string();
        out.feishu_webhook = self.feishu_webhook.trim().to_string();
        out.feishu_secret = self.feishu_secret.trim().to_string();
        out
    }
}

pub fn health_color(level: HealthLevel, pal: GlassPalette) -> Color {
    match level {
        HealthLevel::Healthy => pal.success,
        HealthLevel::Warning => pal.warning,
        HealthLevel::Critical => pal.destructive,
    }
}

/// Top-of-overview health verdict card: traffic light + one-sentence headline + active issues.
pub fn view_health_banner<'a>(
    alias: &'a str,
    health: &'a NodeHealthReport,
    docker: Option<&'a DockerSnapshot>,
    show_agent_action: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let accent = health_color(health.level, pal);

    let mut head_row = row![
        text("●").size(15).color(accent),
        tinted_pill(health.level.label_cn(), accent, pal),
        text(&health.headline)
            .size(13.5)
            .color(pal.fg)
            .width(Length::Fill)
            .wrapping(text::Wrapping::WordOrGlyph),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if let Some(days) = health.disk_days_to_full {
        if days > 0.0 && days <= 30.0 {
            let label = if days < 1.0 {
                "系统盘预计 <1 天写满".to_string()
            } else {
                format!("系统盘预计约 {:.0} 天写满", days)
            };
            head_row = head_row.push(tinted_pill(label, pal.warning, pal));
        }
    }
    if show_agent_action && health.level != HealthLevel::Healthy {
        head_row = head_row.push(ghost_border_button(
            "✦ 让助手看看",
            Message::AskAgentAboutIssue {
                alias: alias.to_string(),
                issue_title: health.headline.clone(),
                issue_detail: health
                    .issues
                    .first()
                    .map(|i| i.detail.clone())
                    .unwrap_or_default(),
            },
            pal.primary,
            pal,
        ));
    }

    let mut col = column![head_row].spacing(7);

    if !health.issues.is_empty() {
        let mut list = Column::new().spacing(5);
        for issue in health.issues.iter().take(6) {
            let ic = health_color(issue.level, pal);
            let plan_opt = suggest_quick_fix_for_issue(alias, issue, docker);
            let mut top_issue_row = row![
                tinted_pill(issue.level.label_cn(), ic, pal),
                text(&issue.title)
                    .size(12)
                    .color(pal.fg)
                    .width(Length::Fill)
                    .wrapping(text::Wrapping::WordOrGlyph),
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            if let Some(plan) = plan_opt {
                top_issue_row = top_issue_row.push(ghost_border_button(
                    plan.button_label.clone(),
                    Message::OpenQuickFixModal(plan),
                    pal.primary,
                    pal,
                ));
            }
            list = list.push(
                container(
                    column![
                        top_issue_row,
                        text(&issue.detail)
                            .size(11)
                            .color(pal.fg_secondary)
                            .wrapping(text::Wrapping::WordOrGlyph),
                    ]
                    .spacing(3),
                )
                .padding([7, 10])
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(with_alpha(ic, 0.07))),
                    border: Border {
                        color: with_alpha(ic, 0.28),
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }),
            );
        }
        col = col.push(list);
    }

    container(col)
        .padding([11, 14])
        .width(Length::Fill)
        .style(move |_t| container::Style {
            background: Some(Background::Color(if health.level == HealthLevel::Healthy {
                pal.card_bg
            } else {
                with_alpha(accent, if pal.is_light { 0.06 } else { 0.11 })
            })),
            border: Border {
                color: if health.level == HealthLevel::Healthy {
                    pal.border
                } else {
                    with_alpha(accent, 0.45)
                },
                width: 1.0,
                radius: 13.0.into(),
            },
            shadow: pal.card_shadow(),
            ..Default::default()
        })
        .into()
}

/// Recent 24h event timeline for the selected server ("昨晚发生了什么").
pub fn view_timeline_section<'a>(
    alias: &'a str,
    all_events: &'a [TimelineEvent],
    pal: GlassPalette,
) -> Element<'a, Message> {
    let node_events: Vec<&TimelineEvent> = all_events
        .iter()
        .filter(|e| e.alias == alias)
        .take(25)
        .collect();

    let header = row![
        text("最近 24 小时事件记录").size(14.5).color(pal.fg),
        tinted_pill(
            format!("{} 条", node_events.len()),
            if node_events.iter().any(|e| e.level == HealthLevel::Critical && !e.resolved) {
                pal.destructive
            } else if node_events.is_empty() {
                pal.success
            } else {
                pal.primary
            },
            pal,
        ),
        space::horizontal(),
        text("重启软件后仍保留，方便回顾昨晚发生了什么")
            .size(11)
            .color(pal.fg_muted),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .wrap()
    .vertical_spacing(4);

    let mut body = Column::new().spacing(6);
    if node_events.is_empty() {
        body = body.push(
            text("最近 24 小时未记录到离线、告警或容器异常事件，服务器运行平稳。")
                .size(12)
                .color(pal.fg_secondary),
        );
    } else {
        for ev in node_events {
            let ec = if ev.resolved {
                pal.success
            } else {
                health_color(ev.level, pal)
            };
            let ts_str = Local
                .timestamp_opt(ev.ts, 0)
                .single()
                .map(|dt| dt.format("%m-%d %H:%M:%S").to_string())
                .unwrap_or_else(|| ev.ts.to_string());

            body = body.push(
                container(
                    row![
                        text("●").size(10).color(ec),
                        text(ts_str)
                            .size(11)
                            .color(pal.fg_muted)
                            .font(MONO_FONT)
                            .wrapping(text::Wrapping::None),
                        column![
                            text(&ev.title)
                                .size(12)
                                .color(pal.fg)
                                .wrapping(text::Wrapping::WordOrGlyph),
                            text(&ev.detail)
                                .size(11)
                                .color(pal.fg_secondary)
                                .wrapping(text::Wrapping::WordOrGlyph),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding([7, 10])
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(pal.subtle_row_bg)),
                    border: Border {
                        color: pal.border,
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }),
            );
        }
    }

    container(column![header, body].spacing(9))
        .padding(14)
        .width(Length::Fill)
        .style(move |_t| glass_card_style(pal))
        .into()
}

pub fn view_alert_settings_dialog<'a>(
    form: &'a AlertSettingsModalState,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let toggle_btn = |label: &'static str, active: bool, msg: Message| {
        ghost_border_button(
            if active {
                format!("✓ {}", label)
            } else {
                format!("○ {}", label)
            },
            msg,
            if active { pal.success } else { pal.fg_secondary },
            pal,
        )
    };

    let toggles = row![
        toggle_btn(
            "启用本机桌面弹窗通知",
            form.desktop_enabled,
            Message::AlertToggleDesktop
        ),
        toggle_btn(
            "预警级别也推送",
            form.notify_warning,
            Message::AlertToggleWarning
        ),
        space::horizontal(),
        ghost_border_button(
            "测试桌面弹窗",
            Message::AlertTestChannel(AlertChannelKind::Desktop),
            pal.primary,
            pal,
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .wrap()
    .vertical_spacing(6);

    let thresholds_row = row![
        labeled_field(
            "磁盘预警 (%)",
            styled_text_input("85", &form.disk_warn_pct, Message::AlertDiskWarnChanged, false, pal),
            pal
        )
        .width(Length::FillPortion(1)),
        labeled_field(
            "磁盘严重 (%)",
            styled_text_input("95", &form.disk_crit_pct, Message::AlertDiskCritChanged, false, pal),
            pal
        )
        .width(Length::FillPortion(1)),
        labeled_field(
            "内存可用预警 (%)",
            styled_text_input("10", &form.mem_avail_warn_pct, Message::AlertMemWarnChanged, false, pal),
            pal
        )
        .width(Length::FillPortion(1)),
        labeled_field(
            "离线宽限 (秒)",
            styled_text_input("60", &form.offline_grace_secs, Message::AlertOfflineGraceChanged, false, pal),
            pal
        )
        .width(Length::FillPortion(1)),
        labeled_field(
            "重复提醒冷却 (分)",
            styled_text_input("30", &form.cooldown_mins, Message::AlertCooldownChanged, false, pal),
            pal
        )
        .width(Length::FillPortion(1)),
    ]
    .spacing(8);

    let wecom_block = column![
        row![
            text("企业微信群机器人 Webhook").size(12).color(pal.fg),
            space::horizontal(),
            ghost_border_button(
                "测试推送",
                Message::AlertTestChannel(AlertChannelKind::WeCom),
                pal.primary,
                pal,
            ),
        ]
        .align_y(Alignment::Center),
        styled_text_input(
            "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=...",
            &form.wecom_webhook,
            Message::AlertWeComChanged,
            false,
            pal,
        ),
    ]
    .spacing(5);

    let ding_block = column![
        row![
            text("钉钉群机器人 Webhook（可选加签密钥 SEC...）")
                .size(12)
                .color(pal.fg),
            space::horizontal(),
            ghost_border_button(
                "测试推送",
                Message::AlertTestChannel(AlertChannelKind::DingTalk),
                pal.primary,
                pal,
            ),
        ]
        .align_y(Alignment::Center),
        styled_text_input(
            "https://oapi.dingtalk.com/robot/send?access_token=...",
            &form.dingtalk_webhook,
            Message::AlertDingTalkUrlChanged,
            false,
            pal,
        ),
        styled_text_input(
            "加签密钥 SEC...（未开启加签可留空）",
            &form.dingtalk_secret,
            Message::AlertDingTalkSecretChanged,
            true,
            pal,
        ),
    ]
    .spacing(5);

    let feishu_block = column![
        row![
            text("飞书群机器人 Webhook（可选签名校验密钥）")
                .size(12)
                .color(pal.fg),
            space::horizontal(),
            ghost_border_button(
                "测试推送",
                Message::AlertTestChannel(AlertChannelKind::Feishu),
                pal.primary,
                pal,
            ),
        ]
        .align_y(Alignment::Center),
        styled_text_input(
            "https://open.feishu.cn/open-apis/bot/v2/hook/...",
            &form.feishu_webhook,
            Message::AlertFeishuUrlChanged,
            false,
            pal,
        ),
        styled_text_input(
            "签名校验密钥（未开启签名可留空）",
            &form.feishu_secret,
            Message::AlertFeishuSecretChanged,
            true,
            pal,
        ),
    ]
    .spacing(5);

    let mut content = column![
        toggles,
        glass_divider(pal),
        text("告警阈值与去重（同问题不重复刷屏，恢复时自动发送「已恢复」）")
            .size(11.5)
            .color(pal.fg_secondary),
        thresholds_row,
        glass_divider(pal),
        wecom_block,
        ding_block,
        feishu_block,
    ]
    .spacing(10)
    .padding(Padding {
        top: 0.0,
        right: 8.0,
        bottom: 0.0,
        left: 0.0,
    });

    if let Some((ok, ref msg)) = form.test_feedback {
        let c = if ok { pal.success } else { pal.destructive };
        content = content.push(
            container(text(msg).size(12).color(c))
                .padding([8, 12])
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(with_alpha(c, 0.12))),
                    border: Border {
                        color: with_alpha(c, 0.45),
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }),
        );
    }

    let modal_body = column![
        row![
            text("告警与群机器人推送设置").size(16.5).color(pal.fg),
            space::horizontal(),
            tinted_pill("自动去重 · 恢复通知", pal.primary, pal),
        ]
        .align_y(Alignment::Center),
        glass_divider(pal),
        scrollable(content).height(Length::Fixed(460.0)),
        glass_divider(pal),
        row![
            text("配置文件以本机私密权限 (0600) 保存")
                .size(11)
                .color(pal.fg_muted),
            space::horizontal(),
            ghost_border_button("取消", Message::CloseOverlay, pal.fg_secondary, pal),
            primary_filled_button("保存设置", Message::AlertSaveSettings, pal, false),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    ]
    .spacing(10)
    .width(Length::Fixed(640.0));

    container(modal_body)
        .padding(22)
        .style(move |_t| modal_dialog_style(pal))
        .into()
}
