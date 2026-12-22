//! Vendor Center modal (Customer binding code / Operator Mode & customer directory),
//! Remote Assistance status strip, and server-side Vendor Audit Log viewer.

use crate::relay::{OnlineRelayCustomer, RelayTunnelStatus};
use crate::remote_assist::{AssistStatus, RemoteAssistAuditView};
use crate::theme::{with_alpha, GlassPalette};
use crate::ui::{
    destructive_filled_button, ghost_border_button, glass_card_style, glass_divider, labeled_field,
    modal_dialog_style, primary_filled_button, segmented_pill_item, styled_text_input, tinted_pill,
    Message, MONO_FONT,
};
use crate::vendor::{
    AppMode, BindingPayload, CustomerAccessMode, CustomerRecord, OperatorProfile, VendorProfile,
    VendorRuntimeState,
};
use iced::widget::{column, container, row, scrollable, space, text, Column, Row};
use iced::{Alignment, Background, Border, Element, Length, Padding};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VendorModalTab {
    #[default]
    CustomerBind,
    OperatorSetup,
    Customers,
}

#[derive(Debug, Clone)]
pub struct VendorCenterModalState {
    pub tab: VendorModalTab,
    // Customer binding code input & live decoded preview
    pub binding_code_input: String,
    pub binding_preview: Option<Result<BindingPayload, String>>,
    // Operator mode profile draft
    pub op_vendor_id: String,
    pub op_vendor_name: String,
    pub op_contact: String,
    pub op_pubkey: String,
    pub op_privkey_path: String,
    pub op_relay_host: String,
    pub op_relay_port: String,
    pub op_relay_user: String,
    pub op_relay_privkey_pem: Option<String>,
    pub op_relay_pubkey_preview: String,
    pub op_help_wecom: String,
    pub op_help_dingtalk_url: String,
    pub op_help_dingtalk_secret: String,
    pub op_help_feishu_url: String,
    pub op_help_feishu_secret: String,
    pub op_low_freq: bool,
    // Customer directory editor
    pub cust_id: String,
    pub cust_name: String,
    pub cust_contact: String,
    pub cust_access: CustomerAccessMode,
    pub cust_notes: String,
    pub relay_remote_user: String,
    pub online_relay_customers: Option<Result<Vec<OnlineRelayCustomer>, String>>,
    pub relay_loading: bool,
    pub generated_binding_code: Option<(String, String)>,
    pub feedback: Option<(bool, String)>,
}

impl VendorCenterModalState {
    pub fn from_state(vs: &VendorRuntimeState) -> Self {
        let default_tab = match vs.mode {
            AppMode::Customer => VendorModalTab::CustomerBind,
            AppMode::Operator => VendorModalTab::Customers,
        };
        let op = vs.operator.clone().unwrap_or_default();
        let relay_pub = crate::ssh_config::user_home_dir()
            .join(".ssh")
            .join("id_ed25519_prismdock_relay.pub");
        let op_relay_pubkey_preview = std::fs::read_to_string(relay_pub)
            .ok()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        Self {
            tab: default_tab,
            binding_code_input: String::new(),
            binding_preview: None,
            op_vendor_id: op.profile.vendor_id,
            op_vendor_name: op.profile.vendor_name,
            op_contact: op.profile.contact_info,
            op_pubkey: op.profile.support_public_key,
            op_privkey_path: op.support_private_key_path,
            op_relay_host: if op.profile.relay_host.is_empty() {
                "47.122.105.145".into()
            } else {
                op.profile.relay_host
            },
            op_relay_port: op.profile.relay_port.to_string(),
            op_relay_user: if op.profile.relay_user.is_empty() {
                "prism-relay".into()
            } else {
                op.profile.relay_user
            },
            op_relay_privkey_pem: op.profile.relay_private_key_pem,
            op_relay_pubkey_preview,
            op_help_wecom: op.profile.help_wecom_webhook,
            op_help_dingtalk_url: op.profile.help_dingtalk_webhook,
            op_help_dingtalk_secret: op.profile.help_dingtalk_secret,
            op_help_feishu_url: op.profile.help_feishu_webhook,
            op_help_feishu_secret: op.profile.help_feishu_secret,
            op_low_freq: op.low_freq_polling_enabled,
            cust_id: String::new(),
            cust_name: String::new(),
            cust_contact: String::new(),
            cust_access: CustomerAccessMode::Direct,
            cust_notes: String::new(),
            relay_remote_user: "root".into(),
            online_relay_customers: None,
            relay_loading: false,
            generated_binding_code: None,
            feedback: None,
        }
    }

    pub fn to_operator_profile(&self, existing: Option<&OperatorProfile>) -> Result<OperatorProfile, String> {
        let mut base = existing.cloned().unwrap_or_default();
        base.profile.vendor_id = self.op_vendor_id.trim().to_string();
        base.profile.vendor_name = self.op_vendor_name.trim().to_string();
        base.profile.contact_info = self.op_contact.trim().to_string();
        base.profile.support_public_key = self.op_pubkey.trim().to_string();
        base.profile.relay_host = self.op_relay_host.trim().to_string();
        base.profile.relay_port = self
            .op_relay_port
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|&p| p >= 1)
            .unwrap_or(22);
        base.profile.relay_user = if self.op_relay_user.trim().is_empty() {
            "prism-relay".into()
        } else {
            self.op_relay_user.trim().to_string()
        };
        if self.op_relay_privkey_pem.is_some() {
            base.profile.relay_private_key_pem = self.op_relay_privkey_pem.clone();
        }
        base.profile.help_wecom_webhook = self.op_help_wecom.trim().to_string();
        base.profile.help_dingtalk_webhook = self.op_help_dingtalk_url.trim().to_string();
        base.profile.help_dingtalk_secret = self.op_help_dingtalk_secret.trim().to_string();
        base.profile.help_feishu_webhook = self.op_help_feishu_url.trim().to_string();
        base.profile.help_feishu_secret = self.op_help_feishu_secret.trim().to_string();
        base.support_private_key_path = self.op_privkey_path.trim().to_string();
        base.low_freq_polling_enabled = self.op_low_freq;
        base.profile.validate()?;
        Ok(base)
    }
}

/// Compact bar shown on a connected server whenever a vendor profile is active.
/// Customers see transparent status + one-click revoke/enable + audit log inspection.
pub fn view_remote_assist_bar<'a>(
    alias: &'a str,
    status: &'a AssistStatus,
    relay_status: &'a RelayTunnelStatus,
    profile: &'a VendorProfile,
    busy: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let (pill_col, status_desc) = match status {
        AssistStatus::Enabled => (
            pal.success,
            format!("服务商「{}」远程协助：已开启（可随时一键关闭）", profile.vendor_name),
        ),
        AssistStatus::Disabled => (
            pal.fg_secondary,
            format!("服务商「{}」远程协助：已关闭（服务商无法登录此服务器）", profile.vendor_name),
        ),
        AssistStatus::Unknown => (
            pal.primary,
            format!("服务商「{}」远程协助：正在检测授权状态...", profile.vendor_name),
        ),
        AssistStatus::Error(e) => (
            pal.warning,
            format!("远程协助授权状态检测失败：{}", e),
        ),
    };

    let mut action_row = Row::new().spacing(6).align_y(Alignment::Center);
    if !busy {
        match status {
            AssistStatus::Enabled => {
                action_row = action_row.push(ghost_border_button(
                    "一键关闭协助",
                    Message::ToggleRemoteAssist {
                        alias: alias.to_string(),
                        enable: false,
                    },
                    pal.destructive,
                    pal,
                ));
            }
            AssistStatus::Disabled | AssistStatus::Unknown | AssistStatus::Error(_) => {
                action_row = action_row.push(ghost_border_button(
                    "开启远程协助",
                    Message::ToggleRemoteAssist {
                        alias: alias.to_string(),
                        enable: true,
                    },
                    pal.success,
                    pal,
                ));
            }
        }
        action_row = action_row.push(ghost_border_button(
            "查看服务商操作记录",
            Message::OpenRemoteAssistAudit(alias.to_string()),
            pal.primary,
            pal,
        ));
    } else {
        action_row = action_row.push(
            text("正在同步服务器授权...")
                .size(11.5)
                .color(pal.warning),
        );
    }

    let mut left_row = Row::new()
        .spacing(8)
        .align_y(Alignment::Center)
        .push(tinted_pill(status.label_cn(), pill_col, pal));

    match relay_status {
        RelayTunnelStatus::Online { .. } => {
            left_row = left_row.push(tinted_pill("内网中转: 在线", pal.primary, pal));
        }
        RelayTunnelStatus::Connecting { .. } => {
            left_row = left_row.push(tinted_pill("内网中转: 连接中", pal.warning, pal));
        }
        RelayTunnelStatus::Error(_) => {
            left_row = left_row.push(tinted_pill("内网中转: 异常", pal.destructive, pal));
        }
        RelayTunnelStatus::Inactive => {}
    }

    container(
        row![
            left_row,
            text(status_desc)
                .size(12)
                .color(pal.fg)
                .width(Length::Fill)
                .wrapping(text::Wrapping::WordOrGlyph),
            action_row,
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([8, 13])
    .width(Length::Fill)
    .style(move |_t| glass_card_style(pal))
    .into()
}

pub fn view_vendor_center_dialog<'a>(
    form: &'a VendorCenterModalState,
    vendor_state: &'a VendorRuntimeState,
    server_order: &'a [String],
    show_agent_in_customer_mode: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let tabs = container(
        row![
            segmented_pill_item(
                "客户绑定服务商",
                form.tab == VendorModalTab::CustomerBind,
                Message::VendorTabSelected(VendorModalTab::CustomerBind),
                pal,
            ),
            segmented_pill_item(
                "运维模式配置（服务商）",
                form.tab == VendorModalTab::OperatorSetup,
                Message::VendorTabSelected(VendorModalTab::OperatorSetup),
                pal,
            ),
            segmented_pill_item(
                format!("客户档案 ({})", vendor_state.customers.customers.len()),
                form.tab == VendorModalTab::Customers,
                Message::VendorTabSelected(VendorModalTab::Customers),
                pal,
            ),
        ]
        .spacing(4),
    )
    .padding(3)
    .style(move |_t| container::Style {
        background: Some(Background::Color(pal.subtle_row_bg)),
        border: Border {
            color: pal.border,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..Default::default()
    });

    let tab_body: Element<'a, Message> = match form.tab {
        VendorModalTab::CustomerBind => {
            view_customer_bind_tab(form, vendor_state, show_agent_in_customer_mode, pal)
        }
        VendorModalTab::OperatorSetup => view_operator_setup_tab(form, vendor_state, pal),
        VendorModalTab::Customers => view_customers_tab(form, vendor_state, server_order, pal),
    };

    let mut outer = column![
        row![
            text("服务商与运维中心").size(16.5).color(pal.fg),
            tinted_pill(
                vendor_state.mode.label_cn(),
                if vendor_state.mode == AppMode::Operator {
                    pal.primary
                } else {
                    pal.success
                },
                pal,
            ),
            space::horizontal(),
            ghost_border_button("关闭", Message::CloseOverlay, pal.fg_secondary, pal),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        tabs,
        glass_divider(pal),
        scrollable(
            container(tab_body).padding(Padding {
                top: 0.0,
                right: 8.0,
                bottom: 0.0,
                left: 0.0,
            })
        )
        .height(Length::Fixed(470.0)),
    ]
    .spacing(10)
    .width(Length::Fixed(700.0));

    if let Some((ok, ref msg)) = form.feedback {
        let c = if ok { pal.success } else { pal.destructive };
        outer = outer.push(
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

    container(outer)
        .padding(22)
        .style(move |_t| modal_dialog_style(pal))
        .into()
}

fn view_customer_bind_tab<'a>(
    form: &'a VendorCenterModalState,
    vendor_state: &'a VendorRuntimeState,
    show_agent_in_customer_mode: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let mut col = Column::new().spacing(11);

    if let Some(ref b) = vendor_state.customer_binding {
        let fp = b
            .profile
            .public_key_fingerprint()
            .unwrap_or_else(|_| "无效公钥".into());
        let src_label = if b.from_embedded {
            "定制客户版内置"
        } else {
            "通过绑定码绑定"
        };
        let mut status_box = column![
            row![
                tinted_pill("已绑定服务商", pal.success, pal),
                text(&b.profile.vendor_name).size(14).color(pal.fg),
                tinted_pill(src_label, pal.primary, pal),
                space::horizontal(),
                if !b.from_embedded {
                    ghost_border_button(
                        "解除绑定",
                        Message::VendorClearCustomerBinding,
                        pal.destructive,
                        pal,
                    )
                } else {
                    space::horizontal().width(1).into()
                },
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(format!(
                "客户标识: {} ({}) · 联系方式: {}",
                b.customer_name,
                b.customer_id,
                if b.profile.contact_info.is_empty() {
                    "未填写"
                } else {
                    &b.profile.contact_info
                }
            ))
            .size(12)
            .color(pal.fg_secondary),
            text(format!("服务商公钥指纹: {}", fp))
                .size(11.5)
                .color(pal.fg_muted)
                .font(MONO_FONT),
        ]
        .spacing(5);
        if !b.profile.relay_host.is_empty() {
            status_box = status_box.push(
                text(format!(
                    "内网中转地址: {}:{}",
                    b.profile.relay_host, b.profile.relay_port
                ))
                .size(11.5)
                .color(pal.fg_muted)
                .font(MONO_FONT),
            );
        }
        col = col.push(
            container(status_box)
                .padding(12)
                .width(Length::Fill)
                .style(move |_t| glass_card_style(pal)),
        );
    } else {
        col = col.push(
            text("当前尚未绑定服务商。如果您有运维服务商，请粘贴对方发给您的「服务商绑定码」完成绑定；之后可在每台服务器上随时开关远程协助并查看操作记录。")
                .size(12)
                .color(pal.fg_secondary),
        );
    }

    col = col.push(labeled_field(
        "粘贴服务商绑定码 (PRISM-BIND-V1:...)",
        styled_text_input(
            "粘贴 PRISM-BIND-V1:... 字符串",
            &form.binding_code_input,
            Message::VendorBindingCodeChanged,
            false,
            pal,
        ),
        pal,
    ));

    if let Some(ref preview) = form.binding_preview {
        match preview {
            Ok(payload) => {
                let fp = payload
                    .profile
                    .public_key_fingerprint()
                    .unwrap_or_default();
                col = col.push(
                    container(
                        column![
                            row![
                                tinted_pill("绑定码有效", pal.success, pal),
                                text(format!(
                                    "将绑定服务商：{}",
                                    payload.profile.vendor_name
                                ))
                                .size(13.5)
                                .color(pal.fg),
                            ]
                            .spacing(8)
                            .align_y(Alignment::Center),
                            text(format!(
                                "客户档案：{} ({}) · 联系方式：{}",
                                payload.customer_name,
                                payload.customer_id,
                                payload.profile.contact_info
                            ))
                            .size(12)
                            .color(pal.fg_secondary),
                            text(format!("公钥指纹：{}", fp))
                                .size(11.5)
                                .color(pal.fg_muted)
                                .font(MONO_FONT),
                            text("确认绑定后，添加新服务器时将默认启用该服务商远程协助；您随时可在面板一键关闭并收回权限。")
                                .size(11)
                                .color(pal.fg_muted),
                            row![
                                space::horizontal(),
                                primary_filled_button(
                                    "确认绑定此服务商",
                                    Message::VendorConfirmApplyBinding,
                                    pal,
                                    false,
                                ),
                            ],
                        ]
                        .spacing(6),
                    )
                    .padding(12)
                    .width(Length::Fill)
                    .style(move |_t| container::Style {
                        background: Some(Background::Color(with_alpha(pal.success, 0.08))),
                        border: Border {
                            color: with_alpha(pal.success, 0.45),
                            width: 1.0,
                            radius: 10.0.into(),
                        },
                        ..Default::default()
                    }),
                );
            }
            Err(err) => {
                col = col.push(text(err).size(12).color(pal.destructive));
            }
        }
    }

    col = col.push(glass_divider(pal));
    col = col.push(
        container(
            row![
                column![
                    text("高级选项：AI 运维助手").size(12.5).color(pal.fg),
                    text("客户模式默认隐藏 AI 运维助手以保持界面简洁；如您有自己的大模型 API Key，可在此开启。")
                        .size(11)
                        .color(pal.fg_muted),
                ]
                .spacing(2)
                .width(Length::Fill),
                ghost_border_button(
                    if show_agent_in_customer_mode {
                        "✓ 已在客户模式显示"
                    } else {
                        "○ 客户模式默认隐藏"
                    },
                    Message::ToggleCustomerAgentVisibility,
                    if show_agent_in_customer_mode {
                        pal.success
                    } else {
                        pal.fg_secondary
                    },
                    pal,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([9, 12])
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

    col.into()
}

fn view_operator_setup_tab<'a>(
    form: &'a VendorCenterModalState,
    vendor_state: &'a VendorRuntimeState,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let mut col = Column::new().spacing(10);

    col = col.push(
        text("运维模式仅在服务商本机启用（保存 ~/.config/prism-dock/operator.json）。启用后：侧栏按客户分组管理全部服务器、未选中服务器自动切为 60 秒低频巡检以支持 100-200 台规模、运维助手执行变更会自动向客户服务器写入透明审计日志。")
            .size(11.5)
            .color(pal.fg_secondary),
    );

    col = col.push(
        row![
            labeled_field(
                "服务商 ID (英文/数字/横线) *",
                styled_text_input("例如 feng-ops", &form.op_vendor_id, Message::OpVendorIdChanged, false, pal),
                pal
            )
            .width(Length::FillPortion(2)),
            labeled_field(
                "服务商名称 *",
                styled_text_input("例如 小风服务器管家", &form.op_vendor_name, Message::OpVendorNameChanged, false, pal),
                pal
            )
            .width(Length::FillPortion(3)),
            labeled_field(
                "联系方式 (展示给客户)",
                styled_text_input("微信号 / 电话", &form.op_contact, Message::OpContactChanged, false, pal),
                pal
            )
            .width(Length::FillPortion(3)),
        ]
        .spacing(8),
    );

    col = col.push(
        column![
            row![
                text("服务商远程协助公钥 (OpenSSH 公钥，写入客户服务器 authorized_keys) *")
                    .size(11.5)
                    .color(pal.fg_secondary),
                space::horizontal(),
                ghost_border_button(
                    "一键生成服务商密钥对",
                    Message::OpGenerateKeypair,
                    pal.primary,
                    pal,
                ),
            ]
            .align_y(Alignment::Center),
            styled_text_input(
                "ssh-ed25519 AAAA...",
                &form.op_pubkey,
                Message::OpPubkeyChanged,
                false,
                pal,
            ),
        ]
        .spacing(4),
    );

    if !form.op_privkey_path.is_empty() {
        col = col.push(
            text(format!("本机对应私钥: {}", form.op_privkey_path))
                .size(11)
                .color(pal.fg_muted)
                .font(MONO_FONT),
        );
    }

    col = col.push(
        row![
            labeled_field(
                "中转服务器地址（内网客户反连入口）",
                styled_text_input("47.122.105.145", &form.op_relay_host, Message::OpRelayHostChanged, false, pal),
                pal
            )
            .width(Length::FillPortion(3)),
            labeled_field(
                "中转端口",
                styled_text_input("22", &form.op_relay_port, Message::OpRelayPortChanged, false, pal),
                pal
            )
            .width(Length::FillPortion(1)),
            labeled_field(
                "中转受限账号",
                styled_text_input("prism-relay", &form.op_relay_user, Message::OpRelayUserChanged, false, pal),
                pal
            )
            .width(Length::FillPortion(2)),
        ]
        .spacing(8),
    );

    let relay_key_status = if form.op_relay_privkey_pem.is_some() {
        "已配置中转专用密钥（生成绑定码时会自动包含，客户端开着即可反连中转机）"
    } else {
        "尚未生成中转专用密钥（点击右侧按钮一键生成，然后用 scripts/setup-relay-server.sh 初始化中转机）"
    };
    col = col.push(
        container(
            column![
                row![
                    text(relay_key_status)
                        .size(11.5)
                        .color(if form.op_relay_privkey_pem.is_some() {
                            pal.success
                        } else {
                            pal.fg_secondary
                        })
                        .width(Length::Fill)
                        .wrapping(text::Wrapping::WordOrGlyph),
                    ghost_border_button(
                        "一键生成中转密钥",
                        Message::OpGenerateRelayKeypair,
                        pal.primary,
                        pal,
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                if !form.op_relay_pubkey_preview.is_empty() {
                    text(format!(
                        "中转公钥 (~/.ssh/id_ed25519_prismdock_relay.pub): {}",
                        form.op_relay_pubkey_preview.chars().take(68).collect::<String>()
                    ))
                    .size(10.5)
                    .color(pal.fg_muted)
                    .font(MONO_FONT)
                } else {
                    text("提示：中转机运行 `sudo bash scripts/setup-relay-server.sh ~/.ssh/id_ed25519_prismdock_relay.pub`")
                        .size(10.5)
                        .color(pal.fg_muted)
                },
            ]
            .spacing(4),
        )
        .padding([8, 10])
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

    col = col.push(
        container(
            column![
                text("客户「一键求助」接收群机器人（将随绑定码发给客户，客户点求助时直达您的运维群）")
                    .size(12)
                    .color(pal.primary),
                labeled_field(
                    "企业微信群机器人 Webhook",
                    styled_text_input(
                        "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=...",
                        &form.op_help_wecom,
                        Message::OpHelpWeComChanged,
                        false,
                        pal,
                    ),
                    pal,
                ),
                row![
                    labeled_field(
                        "钉钉群机器人 Webhook",
                        styled_text_input(
                            "https://oapi.dingtalk.com/robot/send?access_token=...",
                            &form.op_help_dingtalk_url,
                            Message::OpHelpDingTalkUrlChanged,
                            false,
                            pal,
                        ),
                        pal,
                    )
                    .width(Length::FillPortion(3)),
                    labeled_field(
                        "钉钉加签密钥 (可选)",
                        styled_text_input(
                            "SEC...",
                            &form.op_help_dingtalk_secret,
                            Message::OpHelpDingTalkSecretChanged,
                            true,
                            pal,
                        ),
                        pal,
                    )
                    .width(Length::FillPortion(2)),
                ]
                .spacing(8),
                row![
                    labeled_field(
                        "飞书群机器人 Webhook",
                        styled_text_input(
                            "https://open.feishu.cn/open-apis/bot/v2/hook/...",
                            &form.op_help_feishu_url,
                            Message::OpHelpFeishuUrlChanged,
                            false,
                            pal,
                        ),
                        pal,
                    )
                    .width(Length::FillPortion(3)),
                    labeled_field(
                        "飞书签名密钥 (可选)",
                        styled_text_input(
                            "飞书机器人加签密钥",
                            &form.op_help_feishu_secret,
                            Message::OpHelpFeishuSecretChanged,
                            true,
                            pal,
                        ),
                        pal,
                    )
                    .width(Length::FillPortion(2)),
                ]
                .spacing(8),
            ]
            .spacing(7),
        )
        .padding([10, 12])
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

    col = col.push(
        row![
            ghost_border_button(
                if form.op_low_freq {
                    "✓ 未选中节点自动 60 秒低频巡检（推荐，适合管理多客户）"
                } else {
                    "○ 未选中节点自动 60 秒低频巡检（当前全部 2 秒实时）"
                },
                Message::OpToggleLowFreq,
                if form.op_low_freq { pal.success } else { pal.fg_secondary },
                pal,
            ),
        ]
        .align_y(Alignment::Center),
    );

    let mut btns = Row::new().spacing(10).align_y(Alignment::Center);
    if vendor_state.mode == AppMode::Operator {
        btns = btns.push(destructive_filled_button(
            "退出运维模式（切回客户模式）",
            Message::OpExitOperatorMode,
            pal,
        ));
    }
    btns = btns
        .push(space::horizontal())
        .push(primary_filled_button(
            if vendor_state.mode == AppMode::Operator {
                "保存运维模式配置"
            } else {
                "启用运维模式"
            },
            Message::OpSaveProfile,
            pal,
            false,
        ));
    col = col.push(btns);

    col.into()
}

fn view_customers_tab<'a>(
    form: &'a VendorCenterModalState,
    vendor_state: &'a VendorRuntimeState,
    server_order: &'a [String],
    pal: GlassPalette,
) -> Element<'a, Message> {
    let mut col = Column::new().spacing(10);

    // Online relay customers panel (Operator live discovery via relay server)
    if vendor_state.mode == AppMode::Operator {
        let mut relay_col = column![
            row![
                text("当前在线可远程客户（经内网中转通道）")
                    .size(13)
                    .color(pal.primary),
                space::horizontal(),
                text("登录账号:").size(11).color(pal.fg_muted),
                container(styled_text_input(
                    "root",
                    &form.relay_remote_user,
                    Message::RelayRemoteUserChanged,
                    false,
                    pal,
                ))
                .width(Length::Fixed(92.0)),
                ghost_border_button(
                    if form.relay_loading {
                        "扫描中..."
                    } else {
                        "刷新在线客户"
                    },
                    Message::RefreshOnlineRelayCustomers,
                    pal.primary,
                    pal,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        ]
        .spacing(6);

        match &form.online_relay_customers {
            None => {
                relay_col = relay_col.push(
                    text("点击「刷新在线客户」扫描中转服务器上当前已连通反向通道的内网客户。")
                        .size(11.5)
                        .color(pal.fg_muted),
                );
            }
            Some(Err(e)) => {
                relay_col = relay_col.push(text(e).size(11.5).color(pal.destructive));
            }
            Some(Ok(list)) if list.is_empty() => {
                relay_col = relay_col.push(
                    text("当前没有在线的内网中转客户（客户打开 PrismDock 客户端后会自动上线）。")
                        .size(11.5)
                        .color(pal.fg_muted),
                );
            }
            Some(Ok(list)) => {
                for item in list {
                    let display_name = item
                        .customer_name
                        .clone()
                        .unwrap_or_else(|| item.customer_id.clone());
                    let already_monitored = server_order.iter().any(|a| a == &item.customer_id);
                    relay_col = relay_col.push(
                        row![
                            text("●").size(10).color(pal.success),
                            text(display_name.clone()).size(12.5).color(pal.fg),
                            tinted_pill(&item.customer_id, pal.primary, pal),
                            text(&item.socket_path)
                                .size(10.5)
                                .color(pal.fg_muted)
                                .font(MONO_FONT)
                                .width(Length::Fill),
                            if already_monitored {
                                tinted_pill("已在监控列表", pal.success, pal)
                            } else {
                                primary_filled_button(
                                    "一键接入监控",
                                    Message::ConnectOnlineRelayCustomer {
                                        customer_id: item.customer_id.clone(),
                                        customer_name: display_name,
                                        socket_path: item.socket_path.clone(),
                                    },
                                    pal,
                                    false,
                                )
                            },
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    );
                }
            }
        }

        col = col.push(
            container(relay_col)
                .padding(11)
                .width(Length::Fill)
                .style(move |_t| glass_card_style(pal)),
        );
    }

    // Add / edit customer form
    let access_row = row![
        text("接入方式:").size(11.5).color(pal.fg_secondary),
        segmented_pill_item(
            "公网直连",
            form.cust_access == CustomerAccessMode::Direct,
            Message::CustAccessChanged(CustomerAccessMode::Direct),
            pal,
        ),
        segmented_pill_item(
            "跳板机",
            form.cust_access == CustomerAccessMode::JumpHost,
            Message::CustAccessChanged(CustomerAccessMode::JumpHost),
            pal,
        ),
        segmented_pill_item(
            "内网中转",
            form.cust_access == CustomerAccessMode::Relay,
            Message::CustAccessChanged(CustomerAccessMode::Relay),
            pal,
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    col = col.push(
        container(
            column![
                text("新增 / 更新客户档案").size(13).color(pal.fg),
                row![
                    labeled_field(
                        "客户 ID (如 cust-acme) *",
                        styled_text_input("cust-001", &form.cust_id, Message::CustIdChanged, false, pal),
                        pal
                    )
                    .width(Length::FillPortion(2)),
                    labeled_field(
                        "客户名称 *",
                        styled_text_input("星辰餐饮", &form.cust_name, Message::CustNameChanged, false, pal),
                        pal
                    )
                    .width(Length::FillPortion(3)),
                    labeled_field(
                        "联系人",
                        styled_text_input("张老板 138...", &form.cust_contact, Message::CustContactChanged, false, pal),
                        pal
                    )
                    .width(Length::FillPortion(3)),
                ]
                .spacing(8),
                row![
                    access_row,
                    space::horizontal(),
                    primary_filled_button("保存客户", Message::CustSaveRecord, pal, false),
                ]
                .align_y(Alignment::Center),
            ]
            .spacing(8),
        )
        .padding(11)
        .width(Length::Fill)
        .style(move |_t| glass_card_style(pal)),
    );

    if let Some((ref cname, ref code)) = form.generated_binding_code {
        let preview: String = code.chars().take(72).collect();
        col = col.push(
            container(
                column![
                    row![
                        tinted_pill(format!("{} 专属绑定码", cname), pal.success, pal),
                        space::horizontal(),
                        primary_filled_button(
                            "复制绑定码发给客户",
                            Message::CopyTextToClipboard(code.clone()),
                            pal,
                            false,
                        ),
                    ]
                    .align_y(Alignment::Center),
                    text(format!("{}...", preview))
                        .size(11)
                        .color(pal.fg_secondary)
                        .font(MONO_FONT),
                ]
                .spacing(5),
            )
            .padding(10)
            .width(Length::Fill)
            .style(move |_t| container::Style {
                background: Some(Background::Color(with_alpha(pal.success, 0.08))),
                border: Border {
                    color: with_alpha(pal.success, 0.45),
                    width: 1.0,
                    radius: 9.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    if vendor_state.customers.customers.is_empty() {
        col = col.push(
            text("还没有客户档案。新建客户后，可以把下方服务器归类到对应客户名下，并一键生成客户绑定码。")
                .size(12)
                .color(pal.fg_muted),
        );
    } else {
        for cust in &vendor_state.customers.customers {
            col = col.push(view_single_customer_card(cust, server_order, pal));
        }
    }

    col.into()
}

fn view_single_customer_card<'a>(
    cust: &'a CustomerRecord,
    server_order: &'a [String],
    pal: GlassPalette,
) -> Element<'a, Message> {
    let mut alias_row = Row::new().spacing(5).align_y(Alignment::Center);
    alias_row = alias_row.push(text("关联服务器:").size(11).color(pal.fg_muted));
    for alias in server_order {
        let assigned = cust.server_aliases.iter().any(|a| a == alias);
        alias_row = alias_row.push(ghost_border_button(
            if assigned {
                format!("✓ {}", alias)
            } else {
                format!("+ {}", alias)
            },
            Message::CustAssignServer {
                customer_id: if assigned { None } else { Some(cust.id.clone()) },
                alias: alias.clone(),
            },
            if assigned { pal.success } else { pal.fg_secondary },
            pal,
        ));
    }

    container(
        column![
            row![
                text(&cust.name).size(13.5).color(pal.fg),
                tinted_pill(&cust.id, pal.primary, pal),
                tinted_pill(cust.access_mode.label_cn(), pal.data_1, pal),
                space::horizontal(),
                ghost_border_button(
                    "生成绑定码",
                    Message::CustGenerateBindingCode(cust.id.clone()),
                    pal.primary,
                    pal,
                ),
                ghost_border_button(
                    "删除",
                    Message::CustDeleteRecord(cust.id.clone()),
                    pal.destructive,
                    pal,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            if !cust.contact.is_empty() {
                text(format!("联系人：{}", cust.contact))
                    .size(11.5)
                    .color(pal.fg_secondary)
            } else {
                text("未填写联系人").size(11).color(pal.fg_muted)
            },
            alias_row.wrap().vertical_spacing(4),
        ]
        .spacing(6),
    )
    .padding(11)
    .width(Length::Fill)
    .style(move |_t| glass_card_style(pal))
    .into()
}

/// Server-side Vendor Audit & OS SSH Login Log viewer modal (transparent trust for customers).
pub fn view_assist_audit_dialog<'a>(
    loading_alias: Option<&'a str>,
    view: Option<&'a RemoteAssistAuditView>,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let mut col = column![
        row![
            text("服务商远程协助透明记录").size(16.5).color(pal.fg),
            space::horizontal(),
            ghost_border_button("关闭", Message::CloseOverlay, pal.fg_secondary, pal),
        ]
        .align_y(Alignment::Center),
        glass_divider(pal),
    ]
    .spacing(10)
    .width(Length::Fixed(680.0));

    let Some(v) = view else {
        col = col.push(
            text(format!(
                "正在从服务器 `{}` 读取服务商操作审计与系统登录日志...",
                loading_alias.unwrap_or("-")
            ))
            .size(13)
            .color(pal.fg_secondary),
        );
        return container(col)
            .padding(22)
            .style(move |_t| modal_dialog_style(pal))
            .into();
    };

    let status_col = match v.status {
        AssistStatus::Enabled => pal.success,
        AssistStatus::Disabled => pal.fg_secondary,
        _ => pal.warning,
    };

    col = col.push(
        row![
            text(format!("服务器：{} · 服务商：{}", v.alias, v.vendor_name))
                .size(13)
                .color(pal.fg),
            tinted_pill(format!("协助权限: {}", v.status.label_cn()), status_col, pal),
            space::horizontal(),
            if v.status == AssistStatus::Enabled {
                destructive_filled_button(
                    "立即关闭协助权限",
                    Message::ToggleRemoteAssist {
                        alias: v.alias.clone(),
                        enable: false,
                    },
                    pal,
                )
            } else {
                ghost_border_button(
                    "重新开启协助",
                    Message::ToggleRemoteAssist {
                        alias: v.alias.clone(),
                        enable: true,
                    },
                    pal.success,
                    pal,
                )
            },
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );

    col = col.push(
        text(format!(
            "服务商公钥指纹：{}（用于核对下方系统真实登录记录）",
            v.vendor_fingerprint
        ))
        .size(11)
        .color(pal.fg_muted)
        .font(MONO_FONT),
    );

    let mut list = Column::new().spacing(8);

    // 1. Server-side audit log (`~/.prismdock/vendor-audit.log`)
    list = list.push(
        text(format!(
            "1. 服务商操作记录（~/.prismdock/vendor-audit.log，共 {} 条）",
            v.audit_entries.len()
        ))
        .size(12.5)
        .color(pal.primary),
    );
    if v.audit_entries.is_empty() {
        list = list.push(
            text("暂无服务商远程操作记录。")
                .size(11.5)
                .color(pal.fg_muted),
        );
    } else {
        for e in &v.audit_entries {
            let ec = if e.ok { pal.success } else { pal.destructive };
            list = list.push(
                container(
                    column![
                        row![
                            text("●").size(10).color(ec),
                            text(&e.ts).size(11).color(pal.fg_muted).font(MONO_FONT),
                            text(&e.action).size(12).color(pal.fg),
                            tinted_pill(&e.vendor_name, pal.primary, pal),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                        text(&e.summary)
                            .size(11.5)
                            .color(pal.fg_secondary)
                            .font(MONO_FONT)
                            .wrapping(text::Wrapping::WordOrGlyph),
                    ]
                    .spacing(3),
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

    // 2. OS SSH login logs matched by fingerprint
    list = list.push(glass_divider(pal));
    list = list.push(
        text(format!(
            "2. 系统 SSH 登录记录（按公钥指纹核验，服务商无法篡改，共 {} 条）",
            v.login_entries.len()
        ))
        .size(12.5)
        .color(pal.primary),
    );
    if v.login_entries.is_empty() {
        if let Some(ref note) = v.note {
            list = list.push(text(note).size(11.5).color(pal.fg_muted));
        }
    } else {
        for l in &v.login_entries {
            list = list.push(
                container(
                    text(&l.line)
                        .size(11)
                        .color(pal.fg_secondary)
                        .font(MONO_FONT)
                        .wrapping(text::Wrapping::WordOrGlyph),
                )
                .padding([6, 9])
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(pal.code_bg)),
                    border: Border {
                        color: pal.border,
                        width: 1.0,
                        radius: 7.0.into(),
                    },
                    ..Default::default()
                }),
            );
        }
    }

    col = col.push(scrollable(list).height(Length::Fixed(400.0)));

    container(col)
        .padding(22)
        .style(move |_t| modal_dialog_style(pal))
        .into()
}
