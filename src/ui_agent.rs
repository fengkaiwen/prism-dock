//! Right-side "运维助手" chat panel (state + views). Logic lives in `agent::runtime`.

use crate::agent::config::{preset_by_id, AgentSettings, PROVIDER_PRESETS};
use crate::agent::risk::RiskLevel;
use crate::agent::runtime::{AgentEvent, ConfirmRequest};
use crate::theme::{with_alpha, GlassPalette};
use crate::ui::{
    destructive_filled_button, ghost_border_button, glass_card_style, labeled_field,
    primary_filled_button, segmented_pill_item, styled_text_input, tinted_pill, Message, MONO_FONT,
};
use iced::widget::{
    button, column, container, mouse_area, row, scrollable, space, text, text_input, Column, Row,
};
use iced::{Alignment, Background, Border, Element, Length, Padding};

const UI_OUTPUT_LIMIT: usize = 20_000;

#[derive(Debug, Clone)]
pub enum ChatItem {
    User(String),
    Assistant(String),
    Tool {
        call_id: u64,
        title: String,
        detail: String,
        output: Option<String>,
        ok: bool,
        expanded: bool,
    },
    Confirm {
        req: ConfirmRequest,
        decided: Option<bool>,
        armed: bool,
        show_raw_cmd: bool,
    },
    Notice {
        text: String,
        is_error: bool,
    },
}

#[derive(Debug, Clone, Default)]
pub struct AgentPanelState {
    pub open: bool,
    pub input: String,
    pub items: Vec<ChatItem>,
    pub busy: bool,
    pub settings_open: bool,
    pub settings_draft: AgentSettings,
    pub key_draft: String,
    pub key_configured: bool,
}

impl AgentPanelState {
    /// Apply a runtime event. Returns `Some(open add-server request)` for the caller to handle.
    pub fn apply(&mut self, ev: AgentEvent) {
        match ev {
            AgentEvent::SettingsLoaded { settings, key_configured } => {
                self.settings_draft = settings;
                self.key_configured = key_configured;
                self.key_draft.clear();
            }
            AgentEvent::AssistantText { text } => self.items.push(ChatItem::Assistant(text)),
            AgentEvent::ToolStarted { call_id, title, detail } => self.items.push(ChatItem::Tool {
                call_id,
                title,
                detail,
                output: None,
                ok: false,
                expanded: false,
            }),
            AgentEvent::ToolFinished { call_id, ok: done_ok, output: out } => {
                for it in self.items.iter_mut().rev() {
                    if let ChatItem::Tool { call_id: id, output, ok, .. } = it {
                        if *id == call_id {
                            *output = Some(out);
                            *ok = done_ok;
                            break;
                        }
                    }
                }
            }
            AgentEvent::ConfirmRequest(req) => {
                self.open = true;
                self.settings_open = false;
                self.items.push(ChatItem::Confirm {
                    req,
                    decided: None,
                    armed: false,
                    show_raw_cmd: false,
                });
            }
            AgentEvent::Notice { text, is_error } => self.items.push(ChatItem::Notice { text, is_error }),
            AgentEvent::Busy(b) => {
                self.busy = b;
                if !b {
                    // Any confirmation still pending is void once the turn ends.
                    for it in self.items.iter_mut() {
                        if let ChatItem::Confirm { decided, .. } = it {
                            if decided.is_none() {
                                *decided = Some(false);
                            }
                        }
                    }
                }
            }
            AgentEvent::OpenAddServer { .. } | AgentEvent::TurnFinished => {}
        }
    }

    pub fn tool_output(&self, call_id: u64) -> Option<String> {
        self.items.iter().find_map(|it| match it {
            ChatItem::Tool { call_id: id, output: Some(o), .. } if *id == call_id => Some(o.clone()),
            _ => None,
        })
    }

    pub fn toggle_tool(&mut self, call_id: u64) {
        for it in self.items.iter_mut() {
            if let ChatItem::Tool { call_id: id, expanded, .. } = it {
                if *id == call_id {
                    *expanded = !*expanded;
                }
            }
        }
    }

    pub fn toggle_confirm_raw_cmd(&mut self, request_id: u64) {
        for it in self.items.iter_mut() {
            if let ChatItem::Confirm { req, show_raw_cmd, .. } = it {
                if req.request_id == request_id {
                    *show_raw_cmd = !*show_raw_cmd;
                }
            }
        }
    }

    /// Returns `Some(approve)` when the decision should be sent to the runtime now.
    pub fn decide(&mut self, request_id: u64, approve: bool) -> Option<bool> {
        for it in self.items.iter_mut() {
            if let ChatItem::Confirm { req, decided, armed, .. } = it {
                if req.request_id != request_id || decided.is_some() {
                    continue;
                }
                if approve && req.risk == RiskLevel::High && !*armed {
                    *armed = true;
                    return None;
                }
                *decided = Some(approve);
                return Some(approve);
            }
        }
        None
    }

    pub fn select_preset(&mut self, id: &str) {
        if let Some(p) = preset_by_id(id) {
            self.settings_draft.preset = p.id.to_string();
            if p.id != "custom" {
                self.settings_draft.base_url = p.base_url.to_string();
                self.settings_draft.model = p.model.to_string();
            }
        }
    }
}

fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    format!(
        "{}\n（界面保留头尾共 {} 字节，完整内容请点「复制全文」）",
        crate::agent::exec::truncate_middle(s, max),
        max
    )
}

fn shorten_model_name(name: &str, max_chars: usize) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return "未配置".to_string();
    }
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

pub fn view_agent_panel<'a>(
    st: &'a AgentPanelState,
    panel_width: f32,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let narrow = panel_width < 340.0;
    let status_pill = if st.busy {
        tinted_pill("思考中…", pal.warning, pal)
    } else {
        tinted_pill(
            shorten_model_name(&st.settings_draft.model, if narrow { 14 } else { 18 }),
            pal.primary,
            pal,
        )
    };
    let controls = row![
        ghost_border_button(
            if st.settings_open { "对话" } else { "设置" },
            Message::AgentToggleSettings,
            pal.fg_secondary,
            pal
        ),
        ghost_border_button("清空", Message::AgentReset, pal.fg_secondary, pal),
        ghost_border_button("✕", Message::ToggleAgentPanel, pal.fg_secondary, pal),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    let header_content: Element<'a, Message> = if narrow {
        column![
            row![
                text("✦ 运维助手")
                    .size(14)
                    .color(pal.fg)
                    .wrapping(text::Wrapping::None),
                space::horizontal(),
                controls,
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            status_pill,
        ]
        .spacing(5)
        .into()
    } else {
        row![
            text("✦ 运维助手")
                .size(15)
                .color(pal.fg)
                .wrapping(text::Wrapping::None),
            status_pill,
            space::horizontal(),
            controls,
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    };

    // Header supports dragging the window and double-click maximize like the other titlebars.
    let header = mouse_area(container(header_content).width(Length::Fill))
        .on_press(Message::StartWindowDrag)
        .on_double_click(Message::TrafficMaximizeClicked);

    let body: Element<'a, Message> = if st.settings_open {
        view_settings(st, pal)
    } else {
        view_chat(st, pal)
    };

    container(column![header, body].spacing(10).height(Length::Fill))
        .padding(12)
        .width(Length::Fixed(panel_width))
        .height(Length::Fill)
        .clip(true)
        .style(move |_t| glass_card_style(pal))
        .into()
}

fn view_chat<'a>(st: &'a AgentPanelState, pal: GlassPalette) -> Element<'a, Message> {
    let mut list = Column::new().spacing(8).padding(Padding::from([2, 6]));
    if st.items.is_empty() {
        let hint = if st.key_configured {
            "试试：\n· 哪台服务器磁盘快满了？\n· 看看 tencent-old 上有哪些容器\n· 重启 aliyun-new 上的 nginx 容器\n· 添加一台服务器 1.2.3.4\n\n查询自动执行；任何改动都会先请你确认。"
        } else {
            "尚未配置模型 API Key。\n点击右上角「设置」选择厂商（DeepSeek / 通义千问 / Kimi / OpenAI / Ollama …），填写 API Key 后即可用自然语言管理服务器。"
        };
        list = list.push(
            text(hint)
                .size(12)
                .color(pal.fg_secondary)
                .wrapping(text::Wrapping::WordOrGlyph),
        );
    }
    for it in &st.items {
        list = list.push(view_item(it, pal));
    }

    let chat = scrollable(list).height(Length::Fill).anchor_bottom();

    let input = text_input("用自然语言描述你要做的事…（Enter 发送）", &st.input)
        .on_input(Message::AgentInputChanged)
        .on_submit(Message::AgentSend)
        .padding([8, 11])
        .size(12.5)
        .style(move |_t, status| {
            let border_col = match status {
                text_input::Status::Focused { .. } => pal.primary,
                _ => pal.border,
            };
            text_input::Style {
                background: Background::Color(pal.input_bg),
                border: Border { color: border_col, width: 1.0, radius: 8.0.into() },
                icon: pal.fg_muted,
                placeholder: pal.fg_muted,
                value: pal.fg,
                selection: with_alpha(pal.primary, 0.30),
            }
        });
    let action: Element<'a, Message> = if st.busy {
        destructive_filled_button("停止", Message::AgentStop, pal)
    } else {
        primary_filled_button("发送", Message::AgentSend, pal, false)
    };

    column![chat, row![input, action].spacing(8).align_y(Alignment::Center)]
        .spacing(8)
        .height(Length::Fill)
        .into()
}

fn bubble<'a>(content: Element<'a, Message>, bg: iced::Color, border: iced::Color) -> Element<'a, Message> {
    container(content)
        .padding([8, 11])
        .clip(true)
        .style(move |_t| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { color: border, width: 1.0, radius: 10.0.into() },
            ..Default::default()
        })
        .into()
}

fn view_item<'a>(it: &'a ChatItem, pal: GlassPalette) -> Element<'a, Message> {
    match it {
        ChatItem::User(t) => row![
            space::horizontal().width(Length::FillPortion(1)),
            container(bubble(
                text(t)
                    .size(12.5)
                    .color(pal.fg)
                    .wrapping(text::Wrapping::WordOrGlyph)
                    .into(),
                with_alpha(pal.primary, 0.14),
                with_alpha(pal.primary, 0.35),
            ))
            .width(Length::FillPortion(5))
            .align_right(Length::FillPortion(5)),
        ]
        .into(),
        ChatItem::Assistant(t) => bubble(
            view_markdown_content(t, pal),
            pal.subtle_row_bg,
            pal.border,
        ),
        ChatItem::Notice { text: t, is_error } => text(t)
            .size(11.5)
            .color(if *is_error { pal.destructive } else { pal.fg_muted })
            .wrapping(text::Wrapping::WordOrGlyph)
            .into(),
        ChatItem::Tool { call_id, title, detail, output, ok, expanded } => {
            let (status, col) = match output {
                None => ("执行中…", pal.warning),
                Some(_) if *ok => ("✓", pal.success),
                Some(_) => ("✗", pal.destructive),
            };
            let head = button(
                row![
                    text(if *expanded { "▾" } else { "▸" }).size(11).color(pal.fg_muted),
                    text(title)
                        .size(11.5)
                        .color(pal.fg_secondary)
                        .width(Length::Fill)
                        .wrapping(text::Wrapping::WordOrGlyph),
                    text(status)
                        .size(11.5)
                        .color(col)
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([4, 8])
            .width(Length::Fill)
            .on_press(Message::AgentToggleTool(*call_id))
            .style(move |_t, s| button::Style {
                background: Some(Background::Color(if matches!(s, button::Status::Hovered) { pal.card_hover_bg } else { pal.subtle_row_bg })),
                text_color: pal.fg,
                border: Border { color: pal.border, width: 1.0, radius: 8.0.into() },
                ..Default::default()
            });
            let mut c = column![head].spacing(4);
            if *expanded {
                c = c.push(
                    text(format!("$ {}", detail))
                        .size(11)
                        .font(MONO_FONT)
                        .color(pal.fg_secondary)
                        .wrapping(text::Wrapping::WordOrGlyph),
                );
                if let Some(o) = output {
                    c = c.push(
                        row![
                            text(format!("输出 {} 字节", o.len())).size(10.5).color(pal.fg_muted),
                            space::horizontal(),
                            ghost_border_button("复制全文", Message::AgentCopyToolOutput(*call_id), pal.fg_secondary, pal),
                        ]
                        .align_y(Alignment::Center),
                    );
                    c = c.push(
                        container(
                            text(clip(o, UI_OUTPUT_LIMIT))
                                .size(11)
                                .font(MONO_FONT)
                                .color(pal.fg)
                                .wrapping(text::Wrapping::WordOrGlyph),
                        )
                        .padding(8)
                        .width(Length::Fill)
                        .clip(true)
                        .style(move |_t| container::Style {
                            background: Some(Background::Color(pal.code_bg)),
                            border: Border { color: pal.border, width: 1.0, radius: 6.0.into() },
                            ..Default::default()
                        }),
                    );
                }
            }
            c.into()
        }
        ChatItem::Confirm { req, decided, armed, show_raw_cmd } => {
            view_confirm(req, *decided, *armed, *show_raw_cmd, pal)
        }
    }
}

/// Lightweight Markdown renderer for assistant replies: fenced code blocks, headings, bullets,
/// and inline `**bold**` cleanup so responses look crisp without raw syntax clutter.
fn view_markdown_content<'a>(raw: &'a str, pal: GlassPalette) -> Element<'a, Message> {
    let mut children: Vec<Element<'a, Message>> = Vec::new();
    let mut in_code = false;
    let mut code_lines: Vec<&str> = Vec::new();
    let mut para_lines: Vec<String> = Vec::new();

    let flush_para = |out: &mut Vec<Element<'a, Message>>, para: &mut Vec<String>| {
        if !para.is_empty() {
            let joined = para.join("\n");
            para.clear();
            out.push(
                text(joined)
                    .size(12.5)
                    .color(pal.fg)
                    .wrapping(text::Wrapping::WordOrGlyph)
                    .into(),
            );
        }
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if in_code {
                in_code = false;
                let code_text = code_lines.join("\n");
                code_lines.clear();
                children.push(
                    container(
                        text(code_text)
                            .size(11)
                            .font(MONO_FONT)
                            .color(pal.fg)
                            .wrapping(text::Wrapping::WordOrGlyph),
                    )
                    .padding([6, 8])
                    .width(Length::Fill)
                    .clip(true)
                    .style(move |_t| container::Style {
                        background: Some(Background::Color(pal.code_bg)),
                        border: Border {
                            color: pal.border,
                            width: 1.0,
                            radius: 6.0.into(),
                        },
                        ..Default::default()
                    })
                    .into(),
                );
            } else {
                flush_para(&mut children, &mut para_lines);
                in_code = true;
            }
            continue;
        }

        if in_code {
            code_lines.push(line);
            continue;
        }

        if trimmed.is_empty() {
            flush_para(&mut children, &mut para_lines);
            continue;
        }

        if let Some(h) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            flush_para(&mut children, &mut para_lines);
            children.push(
                text(strip_inline_md(h))
                    .size(13.5)
                    .color(pal.primary)
                    .wrapping(text::Wrapping::WordOrGlyph)
                    .into(),
            );
            continue;
        }

        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            flush_para(&mut children, &mut para_lines);
            children.push(
                row![
                    text("•").size(12).color(pal.primary),
                    text(strip_inline_md(item))
                        .size(12.5)
                        .color(pal.fg)
                        .width(Length::Fill)
                        .wrapping(text::Wrapping::WordOrGlyph),
                ]
                .spacing(6)
                .into(),
            );
            continue;
        }

        para_lines.push(strip_inline_md(line));
    }

    if in_code && !code_lines.is_empty() {
        let code_text = code_lines.join("\n");
        children.push(
            container(
                text(code_text)
                    .size(11)
                    .font(MONO_FONT)
                    .color(pal.fg)
                    .wrapping(text::Wrapping::WordOrGlyph),
            )
            .padding([6, 8])
            .width(Length::Fill)
            .style(move |_t| container::Style {
                background: Some(Background::Color(pal.code_bg)),
                border: Border {
                    color: pal.border,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            })
            .into(),
        );
    } else {
        flush_para(&mut children, &mut para_lines);
    }

    Column::with_children(children)
        .spacing(5)
        .width(Length::Fill)
        .into()
}

fn strip_inline_md(s: &str) -> String {
    s.replace("**", "").replace("__", "")
}

fn view_confirm<'a>(
    req: &'a ConfirmRequest,
    decided: Option<bool>,
    armed: bool,
    show_raw_cmd: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let high = req.risk == RiskLevel::High;
    let accent = if high { pal.destructive } else { pal.warning };
    let mut c = column![
        row![
            text(if high { "⚠ 高危操作需二次确认" } else { "操作前请确认" })
                .size(12.5)
                .color(accent)
                .width(Length::Fill)
                .wrapping(text::Wrapping::WordOrGlyph),
            tinted_pill(req.alias.clone(), pal.primary, pal),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
        text(&req.title)
            .size(12.5)
            .color(pal.fg)
            .wrapping(text::Wrapping::WordOrGlyph),
    ]
    .spacing(6);

    // Plain-Chinese effect / impact / reversible summary card
    let mut plain_box = Column::new().spacing(4);
    if !req.effect.is_empty() {
        plain_box = plain_box.push(
            text(format!("将要做什么：{}", req.effect))
                .size(11.5)
                .color(pal.fg)
                .wrapping(text::Wrapping::WordOrGlyph),
        );
    }
    if !req.impact.is_empty() {
        plain_box = plain_box.push(
            text(format!("对业务影响：{}", req.impact))
                .size(11.5)
                .color(pal.fg_secondary)
                .wrapping(text::Wrapping::WordOrGlyph),
        );
    }
    if !req.reversible.is_empty() {
        plain_box = plain_box.push(
            text(format!("能否撤销：{}", req.reversible))
                .size(11.5)
                .color(pal.fg_secondary)
                .wrapping(text::Wrapping::WordOrGlyph),
        );
    }
    if !req.reason.is_empty() && req.reason.trim() != req.effect.trim() {
        plain_box = plain_box.push(
            text(format!("助手理由：{}", req.reason))
                .size(11.5)
                .color(pal.fg_muted)
                .wrapping(text::Wrapping::WordOrGlyph),
        );
    }
    c = c.push(
        container(plain_box)
            .padding([7, 9])
            .width(Length::Fill)
            .style(move |_t| container::Style {
                background: Some(Background::Color(pal.subtle_row_bg)),
                border: Border {
                    color: pal.border,
                    width: 1.0,
                    radius: 7.0.into(),
                },
                ..Default::default()
            }),
    );

    if !req.risk_reasons.is_empty() {
        c = c.push(
            text(format!("⚠ 风险提示：{}", req.risk_reasons.join("；")))
                .size(11.5)
                .color(pal.destructive)
                .wrapping(text::Wrapping::WordOrGlyph),
        );
    }
    if let Some(extra) = &req.extra {
        c = c.push(
            text(extra)
                .size(11)
                .color(pal.fg_muted)
                .wrapping(text::Wrapping::WordOrGlyph),
        );
    }

    // Raw command folded by default (expandable for transparency)
    c = c.push(
        row![
            ghost_border_button(
                if show_raw_cmd {
                    "收起底层命令 ▲"
                } else {
                    "查看底层命令 ▼"
                },
                Message::AgentToggleConfirmRawCmd(req.request_id),
                pal.fg_muted,
                pal,
            ),
            space::horizontal(),
        ],
    );
    if show_raw_cmd {
        c = c.push(
            container(
                text(&req.command)
                    .size(11)
                    .font(MONO_FONT)
                    .color(pal.fg)
                    .wrapping(text::Wrapping::WordOrGlyph),
            )
            .padding(8)
            .width(Length::Fill)
            .clip(true)
            .style(move |_t| container::Style {
                background: Some(Background::Color(pal.code_bg)),
                border: Border {
                    color: with_alpha(accent, 0.5),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    let footer: Element<'a, Message> = match decided {
        Some(true) => text("已批准执行").size(11.5).color(pal.success).into(),
        Some(false) => text("已拒绝 / 已失效").size(11.5).color(pal.fg_muted).into(),
        None => {
            let run_label = if high && armed {
                "⚠ 再次点击确认高危执行"
            } else {
                "确认执行"
            };
            let run_btn = if high {
                destructive_filled_button(run_label, Message::AgentConfirm(req.request_id, true), pal)
            } else {
                primary_filled_button(run_label, Message::AgentConfirm(req.request_id, true), pal, false)
            };
            row![run_btn, ghost_border_button("拒绝", Message::AgentConfirm(req.request_id, false), pal.fg_secondary, pal)]
                .spacing(8)
                .wrap()
                .vertical_spacing(6)
                .into()
        }
    };
    c = c.push(footer);
    container(c)
        .padding(10)
        .width(Length::Fill)
        .clip(true)
        .style(move |_t| container::Style {
            background: Some(Background::Color(with_alpha(accent, 0.07))),
            border: Border { color: with_alpha(accent, 0.6), width: if high { 1.5 } else { 1.0 }, radius: 10.0.into() },
            ..Default::default()
        })
        .into()
}

fn view_settings<'a>(st: &'a AgentPanelState, pal: GlassPalette) -> Element<'a, Message> {
    let mut presets = Row::new().spacing(4);
    for p in PROVIDER_PRESETS {
        presets = presets.push(segmented_pill_item(
            p.label,
            st.settings_draft.preset == p.id,
            Message::AgentPresetSelected(p.id),
            pal,
        ));
    }
    let key_placeholder = if st.key_configured { "已配置（留空表示不修改）" } else { "sk-..." };
    let form = column![
        text("模型厂商").size(11.5).color(pal.fg_secondary),
        presets.wrap().vertical_spacing(4),
        labeled_field("Base URL（OpenAI 兼容接口）", styled_text_input("https://api.example.com/v1", &st.settings_draft.base_url, Message::AgentBaseUrlChanged, false, pal), pal),
        labeled_field("模型名（需支持 function calling）", styled_text_input("deepseek-chat", &st.settings_draft.model, Message::AgentModelChanged, false, pal), pal),
        labeled_field("API Key（保存到系统凭据库）", styled_text_input(key_placeholder, &st.key_draft, Message::AgentKeyChanged, true, pal), pal),
        labeled_field("HTTP 代理（留空=国内/本地直连，海外跟系统；填 direct 强制直连）", styled_text_input("留空自动 / direct / http://127.0.0.1:7897", &st.settings_draft.proxy, Message::AgentProxyChanged, false, pal), pal),
        row![
            primary_filled_button("保存", Message::AgentSaveSettings, pal, false),
            ghost_border_button("测试连接", Message::AgentTestConnection, pal.primary, pal),
        ]
        .spacing(8)
        .wrap()
        .vertical_spacing(6),
        text("隐私提示：服务器状态、日志与命令输出会发送给所选模型厂商；发送前会自动将私钥、密码、Token、AccessKey 等敏感值替换为 ***。服务器登录密码永远不会发送给模型。所有工具调用记录在本地 agent_audit.jsonl。")
            .size(11)
            .color(pal.fg_muted)
            .wrapping(text::Wrapping::WordOrGlyph),
    ]
    .spacing(10);

    // Recent notices (e.g. test-connection result) stay visible under the form.
    let mut notices = Column::new().spacing(4);
    for it in st.items.iter().rev().take(3) {
        if let ChatItem::Notice { text: t, is_error } = it {
            notices = notices.push(
                text(t)
                    .size(11.5)
                    .color(if *is_error { pal.destructive } else { pal.success })
                    .wrapping(text::Wrapping::WordOrGlyph),
            );
        }
    }

    scrollable(column![form, notices].spacing(12).padding(Padding::from([2, 6])))
        .height(Length::Fill)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(id: u64, risk: RiskLevel) -> ConfirmRequest {
        ConfirmRequest {
            request_id: id,
            alias: "web".into(),
            title: "t".into(),
            command: "c".into(),
            reason: String::new(),
            effect: "会做什么".into(),
            impact: "无影响".into(),
            reversible: "可撤销".into(),
            risk,
            risk_reasons: vec![],
            extra: None,
        }
    }

    #[test]
    fn high_risk_requires_two_clicks() {
        let mut st = AgentPanelState::default();
        st.apply(AgentEvent::ConfirmRequest(req(1, RiskLevel::High)));
        st.apply(AgentEvent::ConfirmRequest(req(2, RiskLevel::Normal)));
        assert_eq!(st.decide(1, true), None);
        assert_eq!(st.decide(1, true), Some(true));
        assert_eq!(st.decide(1, true), None, "already decided");
        assert_eq!(st.decide(2, true), Some(true));
    }

    #[test]
    fn turn_end_voids_pending_confirmations() {
        let mut st = AgentPanelState::default();
        st.apply(AgentEvent::ConfirmRequest(req(3, RiskLevel::Normal)));
        st.apply(AgentEvent::Busy(false));
        assert_eq!(st.decide(3, true), None);
    }

    #[test]
    fn confirm_request_leaves_settings_page() {
        let mut st = AgentPanelState { settings_open: true, ..Default::default() };
        st.apply(AgentEvent::ConfirmRequest(req(9, RiskLevel::Normal)));
        assert!(st.open && !st.settings_open);
    }

    #[test]
    fn shorten_model_name_caps_long_ids() {
        assert_eq!(shorten_model_name("", 18), "未配置");
        assert_eq!(shorten_model_name("deepseek-chat", 18), "deepseek-chat");
        let s = shorten_model_name("kimi-k2-turbo-preview", 14);
        assert_eq!(s.chars().count(), 14);
        assert!(s.ends_with('…'));
    }

    #[test]
    fn preset_fills_url_and_model() {
        let mut st = AgentPanelState::default();
        st.select_preset("qwen");
        assert!(st.settings_draft.base_url.contains("dashscope"));
        st.settings_draft.base_url = "http://my".into();
        st.select_preset("custom");
        assert_eq!(st.settings_draft.base_url, "http://my");
    }
}
