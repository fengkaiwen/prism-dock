//! Plain-Chinese Customer Simple View, One-Click Fix confirmation/result modal,
//! and One-Click Help modal.

use crate::model::{
    format_bytes, format_uptime, ContainerServiceInfo, HealthLevel, TimelineEvent,
};
use crate::quick_fix::{
    build_clean_disk_plan, build_start_compose_plan, build_start_container_plan,
    suggest_quick_fix_for_issue, QuickFixPlan, QuickFixResult,
};
use crate::relay::RelayTunnelStatus;
use crate::theme::{with_alpha, GlassPalette};
use crate::ui::{
    ghost_border_button, glass_card_style, glass_divider, mini_bar, modal_dialog_style,
    primary_filled_button, styled_text_input, tinted_pill, Message, NodeViewState, MONO_FONT,
};
use crate::ui_alerts::{health_color, view_timeline_section};
use crate::ui_vendor::view_remote_assist_bar;
use crate::vendor::VendorProfile;
use iced::widget::{column, container, row, scrollable, space, text, Column, Row};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    Simple,
    Pro,
}

impl ViewMode {
    pub fn label_cn(self) -> &'static str {
        match self {
            ViewMode::Simple => "简洁视图",
            ViewMode::Pro => "专业视图",
        }
    }
}

#[derive(Debug, Clone)]
pub struct QuickFixModalState {
    pub plan: QuickFixPlan,
    pub show_raw_command: bool,
    pub running: bool,
    pub result: Option<QuickFixResult>,
}

impl QuickFixModalState {
    pub fn new(plan: QuickFixPlan) -> Self {
        Self {
            plan,
            show_raw_command: false,
            running: false,
            result: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HelpModalState {
    pub alias: String,
    pub user_note: String,
    pub focus_container: Option<String>,
    pub extra_log_excerpt: Option<String>,
    pub sending: bool,
    pub result: Option<crate::quick_fix::HelpSendResult>,
}

impl HelpModalState {
    pub fn new(
        alias: String,
        focus_container: Option<String>,
        extra_log_excerpt: Option<String>,
    ) -> Self {
        Self {
            alias,
            user_note: String::new(),
            focus_container,
            extra_log_excerpt,
            sending: false,
            result: None,
        }
    }
}

/// Customer-friendly plain-Chinese main view:
/// 1. Traffic-light health verdict + inline one-click fixes + One-Click Help button
/// 2. Remote-assistance transparent status bar (if bound to a vendor)
/// 3. Simple 3-card resource gauges (CPU / Memory / Disk) with plain-Chinese status
/// 4. Plain-Chinese application cards (Compose groups & standalone apps)
/// 5. Recent 24h timeline ("最近 24 小时发生了什么")
pub fn view_simple_workspace<'a>(
    node: &'a NodeViewState,
    timeline_events: &'a [TimelineEvent],
    vendor_profile: Option<&'a VendorProfile>,
    relay_status: &'a RelayTunnelStatus,
    compact: bool,
    show_agent_action: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let mut content = Column::new()
        .spacing(12)
        .padding(Padding::from([2, 4]))
        .width(Length::Fill);

    // 1. Hero traffic-light health & quick-fix card
    content = content.push(view_simple_health_hero(
        node,
        vendor_profile,
        show_agent_action,
        pal,
    ));

    // 2. Remote assistance status bar (customer always sees & controls vendor access)
    if let Some(profile) = vendor_profile {
        content = content.push(view_remote_assist_bar(
            &node.config.alias,
            &node.assist_status,
            relay_status,
            profile,
            node.assist_busy,
            pal,
        ));
    }

    // 3. Three plain-Chinese resource gauges (CPU / Memory / Disk)
    content = content.push(view_simple_resource_cards(node, compact, pal));

    // 4. Plain-Chinese applications section
    content = content.push(view_simple_apps_section(node, pal));

    // 5. Recent 24h timeline
    content = content.push(view_timeline_section(
        &node.config.alias,
        timeline_events,
        pal,
    ));

    // 6. Gentle link to Pro View
    content = content.push(
        container(
            row![
                text("想查看实时监控曲线、网络连接端口或底层进程信息？")
                    .size(12)
                    .color(pal.fg_muted),
                space::horizontal(),
                ghost_border_button(
                    "切换到专业视图 ->",
                    Message::SetViewMode(ViewMode::Pro),
                    pal.primary,
                    pal,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([10, 14])
        .width(Length::Fill)
        .style(move |_t| container::Style {
            background: Some(Background::Color(pal.subtle_row_bg)),
            border: Border {
                color: pal.border,
                width: 1.0,
                radius: 10.0.into(),
            },
            ..Default::default()
        }),
    );

    scrollable(content).height(Length::Fill).into()
}

fn view_simple_health_hero<'a>(
    node: &'a NodeViewState,
    vendor_profile: Option<&'a VendorProfile>,
    show_agent_action: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let accent = health_color(node.health.level, pal);
    let (big_title, sub_hint) = match node.health.level {
        HealthLevel::Healthy => (
            "服务器运行正常，您可以放心使用".to_string(),
            if node.sys_info.uptime_secs > 0 {
                format!(
                    "已连续稳定运行 {} · 如遇网页打不开或业务疑问，可随时点右侧向服务商求助。",
                    format_uptime(node.sys_info.uptime_secs)
                )
            } else {
                "各项核心指标健康，暂无需要处理的问题。".to_string()
            },
        ),
        HealthLevel::Warning => (
            format!("发现需要注意的情况：{}", node.health.headline),
            "建议按下方提示点「一键修复」处理，或直接向服务商求助。".to_string(),
        ),
        HealthLevel::Critical => (
            format!("需要立即处理：{}", node.health.headline),
            "您可以先尝试下方的一键修复；若不方便操作或修复后未恢复，请立刻点击「向服务商求助」。"
                .to_string(),
        ),
    };

    let help_label = match vendor_profile {
        Some(p) => format!("向「{}」一键求助", p.vendor_name),
        None => "生成求助诊断包".to_string(),
    };

    let mut header_row = row![
        text("●").size(22).color(accent),
        column![
            text(big_title)
                .size(16.5)
                .color(pal.fg)
                .wrapping(text::Wrapping::WordOrGlyph),
            text(sub_hint)
                .size(12)
                .color(pal.fg_secondary)
                .wrapping(text::Wrapping::WordOrGlyph),
        ]
        .spacing(3)
        .width(Length::Fill),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    if show_agent_action && node.health.level != HealthLevel::Healthy {
        header_row = header_row.push(ghost_border_button(
            "✦ 让助手看看",
            Message::AskAgentAboutIssue {
                alias: node.config.alias.clone(),
                issue_title: node.health.headline.clone(),
                issue_detail: node
                    .health
                    .issues
                    .first()
                    .map(|i| i.detail.clone())
                    .unwrap_or_default(),
            },
            pal.primary,
            pal,
        ));
    }

    header_row = header_row.push(if node.health.level == HealthLevel::Critical {
        primary_filled_button(
            help_label,
            Message::OpenHelpModal {
                alias: node.config.alias.clone(),
                focus_container: None,
                extra_log: None,
            },
            pal,
            false,
        )
    } else {
        ghost_border_button(
            help_label,
            Message::OpenHelpModal {
                alias: node.config.alias.clone(),
                focus_container: None,
                extra_log: None,
            },
            pal.primary,
            pal,
        )
    });

    let mut body = column![header_row].spacing(10).width(Length::Fill);

    if !node.health.issues.is_empty() {
        body = body.push(glass_divider(pal));
        let docker_ref = node.docker.available.then_some(&node.docker);
        let mut list = Column::new().spacing(8).width(Length::Fill);
        for issue in &node.health.issues {
            let ic = health_color(issue.level, pal);
            let plan_opt =
                suggest_quick_fix_for_issue(&node.config.alias, issue, docker_ref);
            let mut item_row = row![
                text("●").size(11).color(ic),
                column![
                    text(&issue.title)
                        .size(13)
                        .color(pal.fg)
                        .wrapping(text::Wrapping::WordOrGlyph),
                    text(&issue.detail)
                        .size(11.5)
                        .color(pal.fg_secondary)
                        .wrapping(text::Wrapping::WordOrGlyph),
                ]
                .spacing(2)
                .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center);

            if let Some(plan) = plan_opt {
                let lbl = plan.button_label.clone();
                if plan.is_read_only {
                    item_row = item_row.push(ghost_border_button(
                        lbl,
                        Message::OpenQuickFixModal(plan),
                        pal.primary,
                        pal,
                    ));
                } else {
                    item_row = item_row.push(primary_filled_button(
                        lbl,
                        Message::OpenQuickFixModal(plan),
                        pal,
                        false,
                    ));
                }
            }
            list = list.push(
                container(item_row)
                    .padding([8, 12])
                    .width(Length::Fill)
                    .style(move |_t| container::Style {
                        background: Some(Background::Color(pal.subtle_row_bg)),
                        border: Border {
                            color: with_alpha(ic, 0.35),
                            width: 1.0,
                            radius: 9.0.into(),
                        },
                        ..Default::default()
                    }),
            );
        }
        body = body.push(list);
    }

    let bg_tint = if node.health.level == HealthLevel::Healthy {
        pal.card_bg
    } else {
        // Blend subtle status tint into opaque card_bg so contrast stays crisp on any wallpaper.
        let t = if pal.is_light { 0.08 } else { 0.14 };
        Color {
            r: pal.card_bg.r * (1.0 - t) + accent.r * t,
            g: pal.card_bg.g * (1.0 - t) + accent.g * t,
            b: pal.card_bg.b * (1.0 - t) + accent.b * t,
            a: pal.card_bg.a,
        }
    };
    let border_col = if node.health.level == HealthLevel::Healthy {
        with_alpha(pal.success, 0.45)
    } else {
        with_alpha(accent, 0.55)
    };

    container(body)
        .padding([16, 18])
        .width(Length::Fill)
        .style(move |_t| container::Style {
            background: Some(Background::Color(bg_tint)),
            border: Border {
                color: border_col,
                width: 1.2,
                radius: 14.0.into(),
            },
            shadow: pal.card_shadow(),
            ..Default::default()
        })
        .into()
}

fn plain_level_tag(pct: f32, warn: f32, crit: f32, pal: GlassPalette) -> (&'static str, Color) {
    if pct >= crit {
        ("偏紧", pal.destructive)
    } else if pct >= warn {
        ("较忙", pal.warning)
    } else if pct >= 45.0 {
        ("正常", pal.primary)
    } else {
        ("充裕", pal.success)
    }
}

fn view_simple_resource_cards<'a>(
    node: &'a NodeViewState,
    compact: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let latest = node.history.latest();

    // CPU card
    let (cpu_pct, cpu_tag, cpu_col, cpu_desc) = if let Some(m) = latest {
        let (tag, col) = plain_level_tag(m.cpu_total_pct, 75.0, 90.0, pal);
        let cores = node.sys_info.cpu_cores.max(1);
        (
            m.cpu_total_pct,
            tag,
            col,
            format!("{} 核处理器 · 当前处理速度{}", cores, if m.cpu_total_pct < 60.0 { "流畅" } else { "偏忙" }),
        )
    } else {
        (0.0, "采集中", pal.fg_muted, "正在读取服务器状态...".into())
    };
    let cpu_card = simple_metric_card(
        "处理器忙碌度",
        format!("{:.0}%", cpu_pct),
        cpu_tag,
        cpu_col,
        cpu_pct,
        cpu_desc,
        None,
        pal,
    );

    // Memory card
    let (mem_pct, mem_val, mem_tag, mem_col, mem_desc) = if let Some(m) = latest {
        let pct = m.mem_pct();
        let (tag, col) = plain_level_tag(pct, 80.0, 92.0, pal);
        (
            pct,
            format!("{:.0}%", pct),
            tag,
            col,
            format!(
                "已用 {} / 共 {}（剩余可用 {}）",
                format_bytes(m.mem_used_bytes),
                format_bytes(m.mem_total_bytes),
                format_bytes(m.mem_available_bytes)
            ),
        )
    } else {
        (0.0, "--".into(), "采集中", pal.fg_muted, "等待采样...".into())
    };
    let mem_card = simple_metric_card(
        "运行内存占用",
        mem_val,
        mem_tag,
        mem_col,
        mem_pct,
        mem_desc,
        None,
        pal,
    );

    // Disk card (root mount or fullest mount)
    let root_disk = latest.and_then(|m| {
        m.disks
            .iter()
            .find(|d| d.mount_point == "/")
            .or_else(|| m.disks.first())
    });
    let (disk_pct, disk_val, disk_tag, disk_col, disk_desc, disk_action) = if let Some(d) = root_disk
    {
        let pct = d.used_pct();
        let (tag, col) = plain_level_tag(pct, 80.0, 92.0, pal);
        let eta = node
            .health
            .disk_days_to_full
            .filter(|&days| days > 0.0 && days <= 30.0)
            .map(|days| format!(" · 预计约 {:.0} 天写满", days))
            .unwrap_or_default();
        let action = if pct >= 70.0 {
            Some(ghost_border_button(
                "一键清理空间",
                Message::OpenQuickFixModal(build_clean_disk_plan(
                    &node.config.alias,
                    &d.mount_point,
                )),
                if pct >= 85.0 { pal.warning } else { pal.primary },
                pal,
            ))
        } else {
            None
        };
        (
            pct,
            format!("剩余 {}", format_bytes(d.avail_bytes)),
            tag,
            col,
            format!(
                "已用 {:.0}%（{} / {}）{}",
                pct,
                format_bytes(d.used_bytes),
                format_bytes(d.total_bytes),
                eta
            ),
            action,
        )
    } else {
        (0.0, "--".into(), "采集中", pal.fg_muted, "等待读取硬盘容量...".into(), None)
    };
    let disk_card = simple_metric_card(
        "硬盘剩余空间",
        disk_val,
        disk_tag,
        disk_col,
        disk_pct,
        disk_desc,
        disk_action,
        pal,
    );

    if compact {
        column![cpu_card, mem_card, disk_card]
            .spacing(10)
            .width(Length::Fill)
            .into()
    } else {
        row![cpu_card, mem_card, disk_card]
            .spacing(10)
            .width(Length::Fill)
            .into()
    }
}

#[allow(clippy::too_many_arguments)]
fn simple_metric_card<'a>(
    title: &'a str,
    big_value: String,
    tag: &'a str,
    accent: Color,
    bar_pct: f32,
    desc: String,
    action: Option<Element<'a, Message>>,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let mut top = row![
        text(title).size(13).color(pal.fg_secondary),
        space::horizontal(),
        tinted_pill(tag, accent, pal),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    if let Some(btn) = action {
        top = top.push(btn);
    }

    container(
        column![
            top,
            text(big_value).size(22).color(pal.fg).font(MONO_FONT),
            mini_bar(bar_pct, accent, pal),
            text(desc)
                .size(11.5)
                .color(pal.fg_muted)
                .wrapping(text::Wrapping::WordOrGlyph),
        ]
        .spacing(7),
    )
    .padding([13, 15])
    .width(Length::Fill)
    .style(move |_t| glass_card_style(pal))
    .into()
}

fn view_simple_apps_section<'a>(
    node: &'a NodeViewState,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let containers = &node.topology.containers;
    let running = containers.iter().filter(|c| c.is_running()).count();

    let header = row![
        text("应用运行情况").size(15).color(pal.fg),
        tinted_pill(
            format!("{} / {} 运行中", running, containers.len()),
            if containers.is_empty() {
                pal.fg_secondary
            } else if running == containers.len() {
                pal.success
            } else if running == 0 {
                pal.destructive
            } else {
                pal.warning
            },
            pal,
        ),
        space::horizontal(),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if containers.is_empty() {
        return container(
            column![
                header,
                text("当前服务器未检测到容器部署的应用（如果您使用传统网站/软件，可查看上方资源与系统健康结论）。")
                    .size(12)
                    .color(pal.fg_muted),
            ]
            .spacing(8),
        )
        .padding([14, 16])
        .width(Length::Fill)
        .style(move |_t| glass_card_style(pal))
        .into();
    }

    let mut groups: BTreeMap<&str, Vec<&ContainerServiceInfo>> = BTreeMap::new();
    let mut standalone: Vec<&ContainerServiceInfo> = Vec::new();
    for c in containers {
        if let Some(ref proj) = c.compose_project {
            groups.entry(proj.as_str()).or_default().push(c);
        } else {
            standalone.push(c);
        }
    }

    let mut list = Column::new().spacing(8).width(Length::Fill);

    for (proj, items) in groups {
        let total = items.len();
        let up = items.iter().filter(|c| c.is_running()).count();
        let any_unhealthy = items
            .iter()
            .any(|c| c.health.as_deref() == Some("unhealthy") || c.state == "restarting");
        let (badge, col) = if up == total && !any_unhealthy {
            ("全部正常运行", pal.success)
        } else if up == 0 {
            ("已全部停止", pal.destructive)
        } else {
            ("部分异常", pal.warning)
        };
        let stopped_names: Vec<String> = items
            .iter()
            .filter(|c| !c.is_running())
            .map(|c| c.name.clone())
            .collect();
        let needs_auto = items
            .iter()
            .any(|c| matches!(c.restart_policy.as_deref(), None | Some("") | Some("no")));

        let mut row_el = row![
            text("●").size(11).color(col),
            column![
                row![
                    text(format!("应用组：{}", proj)).size(13.5).color(pal.fg),
                    tinted_pill(badge, col, pal),
                    text(format!("({}/{} 个组件)", up, total))
                        .size(11.5)
                        .color(pal.fg_muted),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                text(if needs_auto {
                    "提示：存在组件未开启「服务器重启后自动启动」"
                } else {
                    "已配置开机自动启动"
                })
                .size(11)
                .color(if needs_auto { pal.warning } else { pal.fg_muted }),
            ]
            .spacing(3)
            .width(Length::Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        if !stopped_names.is_empty() {
            let plan = build_start_compose_plan(
                &node.config.alias,
                proj,
                stopped_names,
                needs_auto,
            );
            row_el = row_el.push(primary_filled_button(
                plan.button_label.clone(),
                Message::OpenQuickFixModal(plan),
                pal,
                false,
            ));
        } else if let Some(first) = items.first() {
            row_el = row_el.push(ghost_border_button(
                "查看运行日志",
                Message::OpenContainerLogs {
                    alias: node.config.alias.clone(),
                    container_id: first.id.clone(),
                    container_name: first.name.clone(),
                },
                pal.fg_secondary,
                pal,
            ));
        }

        list = list.push(
            container(row_el)
                .padding([10, 12])
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(pal.subtle_row_bg)),
                    border: Border {
                        color: pal.border,
                        width: 1.0,
                        radius: 10.0.into(),
                    },
                    ..Default::default()
                }),
        );
    }

    for c in standalone {
        let (badge, col) = if c.is_running() && c.health.as_deref() != Some("unhealthy") {
            ("运行中", pal.success)
        } else if c.state == "restarting" {
            ("反复重启", pal.destructive)
        } else if c.health.as_deref() == Some("unhealthy") {
            ("自检异常", pal.destructive)
        } else {
            ("已停止", pal.warning)
        };
        let needs_auto = matches!(c.restart_policy.as_deref(), None | Some("") | Some("no"));

        let mut row_el = row![
            text("●").size(11).color(col),
            column![
                row![
                    text(&c.name).size(13.5).color(pal.fg),
                    tinted_pill(badge, col, pal),
                    tinted_pill(&c.service_role, pal.primary, pal),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                text(format!(
                    "内存占用 {} · 开机自动启动：{}",
                    format_bytes(c.mem_usage_bytes),
                    if needs_auto { "未开启" } else { "已开启" }
                ))
                .size(11)
                .color(pal.fg_muted),
            ]
            .spacing(3)
            .width(Length::Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        if !c.is_running() {
            let plan = build_start_container_plan(&node.config.alias, &c.name, needs_auto);
            row_el = row_el.push(primary_filled_button(
                plan.button_label.clone(),
                Message::OpenQuickFixModal(plan),
                pal,
                false,
            ));
        } else {
            row_el = row_el.push(ghost_border_button(
                "查看日志",
                Message::OpenContainerLogs {
                    alias: node.config.alias.clone(),
                    container_id: c.id.clone(),
                    container_name: c.name.clone(),
                },
                pal.fg_secondary,
                pal,
            ));
        }

        list = list.push(
            container(row_el)
                .padding([10, 12])
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(pal.subtle_row_bg)),
                    border: Border {
                        color: pal.border,
                        width: 1.0,
                        radius: 10.0.into(),
                    },
                    ..Default::default()
                }),
        );
    }

    container(column![header, list].spacing(10))
        .padding([14, 16])
        .width(Length::Fill)
        .style(move |_t| glass_card_style(pal))
        .into()
}

// ── Quick-Fix Confirmation & Result Modal ─────────────────────────────────

pub fn view_quick_fix_modal<'a>(
    modal: &'a QuickFixModalState,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let plan = &modal.plan;

    let mut body = Column::new().spacing(12).width(Length::Fill);

    body = body.push(
        row![
            text(if plan.is_read_only {
                "🔍 排查说明"
            } else {
                "🛠 一键修复确认"
            })
            .size(16)
            .color(pal.fg),
            space::horizontal(),
            tinted_pill(&plan.alias, pal.primary, pal),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );
    body = body.push(glass_divider(pal));

    if let Some(ref res) = modal.result {
        let accent = if res.ok { pal.success } else { pal.warning };
        body = body.push(
            container(
                column![
                    row![
                        text(if res.ok { "✓" } else { "!" }).size(16).color(accent),
                        text(&res.plan_title).size(14).color(pal.fg),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                    text(&res.verified_summary)
                        .size(12.5)
                        .color(pal.fg_secondary)
                        .wrapping(text::Wrapping::WordOrGlyph),
                ]
                .spacing(6),
            )
            .padding(12)
            .width(Length::Fill)
            .style(move |_t| container::Style {
                background: Some(Background::Color(with_alpha(accent, 0.10))),
                border: Border {
                    color: with_alpha(accent, 0.45),
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            }),
        );

        if !res.detail_output.trim().is_empty() {
            body = body.push(text("执行详情（已自动脱敏）：").size(12).color(pal.fg_secondary));
            body = body.push(
                container(
                    scrollable(
                        text(&res.detail_output)
                            .size(11.5)
                            .color(pal.fg)
                            .font(MONO_FONT)
                            .wrapping(text::Wrapping::WordOrGlyph),
                    )
                    .height(Length::Fixed(210.0)),
                )
                .padding(10)
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(pal.code_bg)),
                    border: Border {
                        color: pal.border,
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }),
            );
        }

        let mut footer = Row::new().spacing(8).align_y(Alignment::Center);
        footer = footer.push(space::horizontal());
        if res.suggest_help {
            footer = footer.push(primary_filled_button(
                "带着这份结果一键求助服务商",
                Message::OpenHelpModal {
                    alias: res.alias.clone(),
                    focus_container: res.target_container.clone(),
                    extra_log: Some(res.detail_output.clone()),
                },
                pal,
                false,
            ));
        }
        footer = footer.push(ghost_border_button(
            "完成关闭",
            Message::CloseOverlay,
            pal.fg,
            pal,
        ));
        body = body.push(footer);
    } else {
        body = body.push(text(&plan.title).size(14.5).color(pal.fg));

        body = body.push(info_box("会做什么", &plan.what_it_does, pal.primary, pal));
        body = body.push(info_box(
            "对网站 / 业务有没有影响",
            &plan.service_impact,
            pal.success,
            pal,
        ));
        body = body.push(info_box("能不能撤销", &plan.reversible, pal.fg_secondary, pal));

        body = body.push(
            row![
                ghost_border_button(
                    if modal.show_raw_command {
                        "收起底层命令 ▲"
                    } else {
                        "查看底层技术命令 ▼"
                    },
                    Message::QuickFixToggleRawCmd,
                    pal.fg_muted,
                    pal,
                ),
                space::horizontal(),
            ]
            .align_y(Alignment::Center),
        );

        if modal.show_raw_command {
            body = body.push(
                container(
                    text(&plan.command_preview)
                        .size(11.5)
                        .color(pal.fg_secondary)
                        .font(MONO_FONT)
                        .wrapping(text::Wrapping::WordOrGlyph),
                )
                .padding(10)
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(pal.code_bg)),
                    border: Border {
                        color: pal.border,
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }),
            );
        }

        if modal.running {
            body = body.push(
                text("正在服务器上安全执行并自动复查，请稍候...")
                    .size(12.5)
                    .color(pal.primary),
            );
        }

        body = body.push(
            row![
                space::horizontal(),
                ghost_border_button("取消", Message::CloseOverlay, pal.fg_secondary, pal),
                primary_filled_button(
                    if modal.running {
                        "执行中..."
                    } else if plan.is_read_only {
                        "立即读取日志"
                    } else {
                        "确认执行修复"
                    },
                    Message::ConfirmExecuteQuickFix,
                    pal,
                    modal.running,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }

    container(body)
        .padding(22)
        .width(Length::Fixed(580.0))
        .style(move |_t| modal_dialog_style(pal))
        .into()
}

fn info_box<'a>(
    label: &'a str,
    body: &'a str,
    accent: Color,
    pal: GlassPalette,
) -> Element<'a, Message> {
    container(
        column![
            text(label).size(12).color(accent),
            text(body)
                .size(12.5)
                .color(pal.fg)
                .wrapping(text::Wrapping::WordOrGlyph),
        ]
        .spacing(4),
    )
    .padding([9, 12])
    .width(Length::Fill)
    .style(move |_t| container::Style {
        background: Some(Background::Color(pal.subtle_row_bg)),
        border: Border {
            color: pal.border,
            width: 1.0,
            radius: 9.0.into(),
        },
        ..Default::default()
    })
    .into()
}

// ── One-Click Help Modal ──────────────────────────────────────────────────

pub fn view_help_modal<'a>(
    modal: &'a HelpModalState,
    vendor_profile: Option<&'a VendorProfile>,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let mut body = Column::new().spacing(12).width(Length::Fill);

    let title_str = match vendor_profile {
        Some(p) => format!("🆘 向服务商「{}」一键求助", p.vendor_name),
        None => "🆘 生成服务器诊断求助包".to_string(),
    };

    body = body.push(
        row![
            text(title_str).size(16).color(pal.fg),
            space::horizontal(),
            tinted_pill(&modal.alias, pal.primary, pal),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );
    body = body.push(glass_divider(pal));

    if let Some(p) = vendor_profile {
        if !p.contact_info.trim().is_empty() {
            body = body.push(
                text(format!("服务商联系方式：{}", p.contact_info))
                    .size(12)
                    .color(pal.fg_secondary),
            );
        }
    }

    if let Some(ref res) = modal.result {
        let (banner_col, status_msg) = if !res.sent_channels.is_empty() {
            (
                pal.success,
                format!(
                    "求助已推送成功（{}）！服务商已收到您的诊断信息。",
                    res.sent_channels.join("、")
                ),
            )
        } else if !res.has_any_webhook {
            (
                pal.primary,
                "已为您生成完整脱敏诊断摘要！当前未配置服务商机器人自动推送，点击下方「复制诊断摘要」发给服务商即可。".into(),
            )
        } else {
            (
                pal.warning,
                format!(
                    "自动推送失败（{}），您仍可点击下方「复制诊断摘要」直接发微信给服务商。",
                    res.failed_channels.join("；")
                ),
            )
        };

        body = body.push(
            container(
                text(status_msg)
                    .size(12.5)
                    .color(pal.fg)
                    .wrapping(text::Wrapping::WordOrGlyph),
            )
            .padding(12)
            .width(Length::Fill)
            .style(move |_t| container::Style {
                background: Some(Background::Color(with_alpha(banner_col, 0.10))),
                border: Border {
                    color: with_alpha(banner_col, 0.45),
                    width: 1.0,
                    radius: 9.0.into(),
                },
                ..Default::default()
            }),
        );

        body = body.push(
            container(
                scrollable(
                    text(&res.packet_text)
                        .size(11.5)
                        .color(pal.fg)
                        .font(MONO_FONT)
                        .wrapping(text::Wrapping::WordOrGlyph),
                )
                .height(Length::Fixed(220.0)),
            )
            .padding(10)
            .width(Length::Fill)
            .style(move |_t| container::Style {
                background: Some(Background::Color(pal.code_bg)),
                border: Border {
                    color: pal.border,
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            }),
        );

        body = body.push(
            row![
                space::horizontal(),
                ghost_border_button(
                    "复制诊断摘要",
                    Message::CopyTextToClipboard(res.packet_text.clone()),
                    pal.primary,
                    pal,
                ),
                primary_filled_button("完成关闭", Message::CloseOverlay, pal, false),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    } else {
        body = body.push(
            text("系统将自动打包以下信息（密码/密钥等敏感内容会自动脱敏隐藏）：\n• 客户名称、服务器地址与当前健康结论\n• 最近 24 小时关键异常事件与异常应用日志摘要\n• 服务商当前是否具备远程接入条件（远程协助开关与内网中转状态）")
                .size(12)
                .color(pal.fg_secondary)
                .wrapping(text::Wrapping::WordOrGlyph),
        );

        body = body.push(
            column![
                text("您想补充说明什么？（可选，例如：打不开网站 / 客户反映提交不了订单）")
                    .size(12)
                    .color(pal.fg),
                styled_text_input(
                    "选填：简述您遇到的问题...",
                    &modal.user_note,
                    Message::HelpNoteChanged,
                    false,
                    pal,
                ),
            ]
            .spacing(5),
        );

        if modal.sending {
            body = body.push(
                text("正在收集脱敏日志并推送给服务商，请稍候...")
                    .size(12)
                    .color(pal.primary),
            );
        }

        let has_webhook = vendor_profile
            .map(|p| {
                !p.help_wecom_webhook.trim().is_empty()
                    || !p.help_dingtalk_webhook.trim().is_empty()
                    || !p.help_feishu_webhook.trim().is_empty()
            })
            .unwrap_or(false);

        body = body.push(
            row![
                space::horizontal(),
                ghost_border_button("取消", Message::CloseOverlay, pal.fg_secondary, pal),
                primary_filled_button(
                    if modal.sending {
                        "发送中..."
                    } else if has_webhook {
                        "一键发送给服务商"
                    } else {
                        "生成脱敏诊断摘要"
                    },
                    Message::SubmitHelpRequest,
                    pal,
                    modal.sending,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }

    container(body)
        .padding(22)
        .width(Length::Fixed(580.0))
        .style(move |_t| modal_dialog_style(pal))
        .into()
}
