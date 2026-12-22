use crate::agent::runtime::{AgentCommand, AgentEvent};
use crate::alerts::AlertSettings;
use crate::correlator::{correlate_topology, CorrelatedTopology};
use crate::model::{
    format_bytes, format_rate_bps, format_uptime, AlertChannelKind, BackendCommand, BackendEvent,
    ConnectionState, ContainerServiceInfo, DockerSnapshot, HealthLevel, HistoryRange,
    HostMetricsSample, LogEntry, MetricsHistory, NodeHealthReport, NodePollingMode,
    PortBindingInfo, PortExposureKind, RawHostListeningSocket, ServerConfig, SystemInfo,
    TimelineEvent, MAX_HISTORY_POINTS, MAX_LOG_LINES,
};
use crate::onboarding::{
    parse_smart_ssh_input, translate_connection_error, translate_provision_error, CloudGuideTab,
    FriendlyErrorAction,
};
use crate::quick_fix::{HelpRequestInput, QuickFixPlan};
use crate::relay::{generate_relay_keypair, RelayTunnelStatus};
use crate::remote_assist::{AssistStatus, RemoteAssistAuditView};
use crate::ssh_manage::{
    analyze_server_deletion, preview_generated_key_path, DeletionPlan, ProvisionAuth,
    ProvisionRequest,
};
use crate::ssh_worker::start_backend_stream;
use crate::theme::{with_alpha, GlassPalette, UiPreferences};
use crate::tray::{init_main_thread_tray, MainThreadTrayGuard, ICON_64_RGBA};
use crate::ui_agent::{view_agent_panel, AgentPanelState, ChatItem};
use crate::ui_alerts::{
    health_color, view_alert_settings_dialog, view_health_banner, view_timeline_section,
    AlertSettingsModalState,
};
use crate::ui_chart::{ChartKind, LiquidGlassBackdrop, MetricAreaChart};
use crate::ui_simple::{
    view_help_modal, view_quick_fix_modal, view_simple_workspace, HelpModalState,
    QuickFixModalState, ViewMode,
};
use crate::ui_vendor::{
    view_assist_audit_dialog, view_remote_assist_bar, view_vendor_center_dialog,
    VendorCenterModalState, VendorModalTab,
};
use crate::vendor::{
    generate_operator_support_keypair, AppMode, BindingPayload, CustomerAccessMode,
    CustomerBinding, CustomerRecord, VendorRuntimeState,
};
use iced::widget::{
    button, canvas, column, container, mouse_area, progress_bar, row, rule, scrollable, slider,
    space, stack, text, text_input, Column, Row,
};
use iced::{
    mouse, window, Alignment, Background, Border, Color, Element, Font, Length, Padding, Shadow,
    Size, Subscription, Task, Theme,
};
use std::collections::{BTreeMap, HashMap, VecDeque};
use tokio::sync::mpsc::UnboundedSender;

#[cfg(target_os = "linux")]
pub const UI_FONT: Font = Font::with_name("WenQuanYi Micro Hei");
#[cfg(target_os = "linux")]
pub const MONO_FONT: Font = Font::with_name("WenQuanYi Micro Hei Mono");

#[cfg(target_os = "macos")]
pub const UI_FONT: Font = Font::with_name("PingFang SC");
#[cfg(target_os = "macos")]
pub const MONO_FONT: Font = Font::with_name("Menlo");

#[cfg(target_os = "windows")]
pub const UI_FONT: Font = Font::with_name("Microsoft YaHei UI");
#[cfg(target_os = "windows")]
pub const MONO_FONT: Font = Font::with_name("Consolas");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceTab {
    Overview,
    Containers,
    Ports,
}

#[derive(Debug, Clone)]
pub struct NodeViewState {
    pub config: ServerConfig,
    pub connection: ConnectionState,
    pub sys_info: SystemInfo,
    pub history: MetricsHistory,
    /// Contiguous live samples (<= 30m) used for fast chart rendering.
    pub live_samples: Vec<HostMetricsSample>,
    /// Persisted history loaded for `Hours24` / `Days7` views.
    pub range_samples: Vec<HostMetricsSample>,
    pub range_loaded: HistoryRange,
    pub raw_sockets: Vec<RawHostListeningSocket>,
    pub docker: DockerSnapshot,
    pub topology: CorrelatedTopology,
    pub health: NodeHealthReport,
    pub polling_mode: NodePollingMode,
    pub assist_status: AssistStatus,
    pub assist_busy: bool,
}

impl NodeViewState {
    fn new(config: ServerConfig) -> Self {
        Self {
            config,
            connection: ConnectionState::Connecting,
            sys_info: SystemInfo::default(),
            history: MetricsHistory::default(),
            live_samples: Vec::new(),
            range_samples: Vec::new(),
            range_loaded: HistoryRange::Min30,
            raw_sockets: Vec::new(),
            docker: DockerSnapshot::default(),
            topology: CorrelatedTopology::default(),
            health: NodeHealthReport::default(),
            polling_mode: NodePollingMode::Realtime,
            assist_status: AssistStatus::Unknown,
            assist_busy: false,
        }
    }

    fn push_live_sample(&mut self, sample: HostMetricsSample) {
        self.history.push(sample.clone());
        if self.live_samples.len() >= MAX_HISTORY_POINTS {
            self.live_samples.remove(0);
        }
        self.live_samples.push(sample);
    }

    fn chart_samples_for(&self, range: HistoryRange) -> &[HostMetricsSample] {
        match range {
            HistoryRange::Min5 => {
                let len = self.live_samples.len();
                let start = len.saturating_sub(150);
                &self.live_samples[start..]
            }
            HistoryRange::Min30 => &self.live_samples,
            HistoryRange::Hours24 | HistoryRange::Days7 => {
                if self.range_loaded == range && !self.range_samples.is_empty() {
                    &self.range_samples
                } else {
                    &self.live_samples
                }
            }
        }
    }

    fn recompute_topology(&mut self) {
        self.topology =
            correlate_topology(&self.docker.containers, &HashMap::new(), &self.raw_sockets);
    }
}

#[derive(Debug, Clone)]
pub struct ActiveLogDrawer {
    pub alias: String,
    pub container_id: String,
    pub container_name: String,
    pub lines: VecDeque<LogEntry>,
    pub paused: bool,
    pub filter_query: String,
    pub status_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddAuthTab {
    #[default]
    Password,
    PrivateKey,
}

#[derive(Debug, Clone)]
pub struct AddServerModalState {
    pub hostname: String,
    pub port: String,
    pub user: String,
    pub auth_tab: AddAuthTab,
    pub password: String,
    pub pem_key_path: String,
    pub pem_passphrase: String,
    pub alias: String,
    pub alias_manually_edited: bool,
    pub comment_note: String,
    pub smart_parse_hint: Option<String>,
    pub show_guide: bool,
    pub guide_tab: CloudGuideTab,
    pub show_raw_error: bool,
    pub re_pair_mode: bool,
    pub is_submitting: bool,
    pub step: u8,
    pub progress_text: String,
    pub error_text: Option<String>,
    /// Set when the dialog was opened by the ops agent's `add_server` tool.
    pub agent_request_id: Option<u64>,
    /// Last provisioning failure, reported to the agent if the user then closes the dialog.
    pub last_error: Option<String>,
    /// Whether to install the bound vendor's remote-assistance key alongside the customer's key.
    pub install_vendor_assist: bool,
}

impl Default for AddServerModalState {
    fn default() -> Self {
        Self {
            hostname: String::new(),
            port: "22".to_string(),
            user: "root".to_string(),
            auth_tab: AddAuthTab::Password,
            password: String::new(),
            pem_key_path: String::new(),
            pem_passphrase: String::new(),
            alias: String::new(),
            alias_manually_edited: false,
            comment_note: String::new(),
            smart_parse_hint: None,
            show_guide: false,
            guide_tab: CloudGuideTab::Checklist,
            show_raw_error: false,
            re_pair_mode: false,
            is_submitting: false,
            step: 0,
            progress_text: String::new(),
            error_text: None,
            agent_request_id: None,
            last_error: None,
            install_vendor_assist: true,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ActiveOverlay {
    AddServer(AddServerModalState),
    ConfirmDelete {
        alias: String,
        plan: Result<DeletionPlan, String>,
        node_is_online: bool,
        remove_remote_key: bool,
        is_deleting: bool,
    },
    AlertSettings(AlertSettingsModalState),
    VendorCenter(VendorCenterModalState),
    RemoteAssistAudit {
        alias: String,
        view: Option<RemoteAssistAuditView>,
    },
    QuickFix(QuickFixModalState),
    Help(HelpModalState),
}

#[derive(Debug, Clone)]
pub struct ToastBanner {
    pub is_error: bool,
    pub message: String,
    pub undo_trash_dir: Option<std::path::PathBuf>,
}

impl ToastBanner {
    fn info(message: impl Into<String>) -> Self {
        Self {
            is_error: false,
            message: message.into(),
            undo_trash_dir: None,
        }
    }

    fn error(message: impl Into<String>) -> Self {
        Self {
            is_error: true,
            message: message.into(),
            undo_trash_dir: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct LayoutMetrics {
    sidebar_w: f32,
    agent_w: f32,
    main_w: f32,
    compact_header: bool,
    stack_toolbar: bool,
    short_tabs: bool,
    hw_cols: usize,
    stack_card_header: bool,
    compact_ports: bool,
}

impl LayoutMetrics {
    fn compute(win_w: f32, agent_open: bool) -> Self {
        let win_w = win_w.max(640.0);
        let sidebar_w = if win_w >= 1200.0 {
            272.0
        } else if win_w >= 940.0 {
            236.0
        } else {
            208.0
        };
        let agent_w = if !agent_open {
            0.0
        } else if win_w >= 1360.0 {
            400.0
        } else if win_w >= 1100.0 {
            340.0
        } else {
            ((win_w - 24.0 - sidebar_w - 24.0) * 0.44).clamp(240.0, 320.0)
        };
        let outer_and_gaps = 24.0 + 12.0 + if agent_open { 12.0 } else { 0.0 };
        let main_w = (win_w - outer_and_gaps - sidebar_w - agent_w).max(240.0);
        let hw_cols = if main_w < 640.0 { 1 } else { 2 };
        let card_w = if hw_cols == 2 {
            (main_w - 12.0) * 0.5
        } else {
            main_w
        };
        Self {
            sidebar_w,
            agent_w,
            main_w,
            compact_header: main_w < 840.0,
            stack_toolbar: main_w < 740.0,
            short_tabs: main_w < 500.0,
            hw_cols,
            stack_card_header: card_w < 430.0,
            compact_ports: main_w < 700.0,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    NoOp,
    WindowOpened(window::Id),
    WindowCloseRequested(window::Id),
    WindowResized(Size),
    StartWindowDrag,
    StartWindowResize(window::Direction),
    TrafficCloseClicked,
    TrafficMinimizeClicked,
    TrafficMaximizeClicked,
    Backend(BackendEvent),
    SelectServer(String),
    SwitchTab(WorkspaceTab),
    SearchFilterChanged(String),
    ReloadConfigClicked,
    ReconnectClicked(String),
    TrustNewHostKey {
        alias: String,
        host: String,
        port: u16,
    },
    // Theme & Liquid Glass controls
    ToggleLightDarkClicked,
    GlassAlphaSliderChanged(f32),
    // Modals & Provisioning / Deletion
    CloseOverlay,
    DismissToast,
    OpenAddServerModal,
    AddFormHostnameChanged(String),
    AddFormPortChanged(String),
    AddFormUserChanged(String),
    AddFormPasswordChanged(String),
    AddFormAliasChanged(String),
    AddFormNoteChanged(String),
    AddFormToggleVendorAssist,
    SubmitProvisionNewServer,
    RequestDeleteServer(String),
    ConfirmExecuteDeleteServer(String),
    // Container live logs
    OpenContainerLogs {
        alias: String,
        container_id: String,
        container_name: String,
    },
    CloseContainerLogs,
    TogglePauseLogs,
    ClearLogsView,
    LogFilterChanged(String),
    QuitAppClicked,
    // Ops agent panel
    ToggleAgentPanel,
    AgentInputChanged(String),
    AgentSend,
    AgentStop,
    AgentReset,
    AgentConfirm(u64, bool),
    AgentToggleConfirmRawCmd(u64),
    AgentToggleTool(u64),
    AgentCopyToolOutput(u64),
    AskAgentAboutIssue {
        alias: String,
        issue_title: String,
        issue_detail: String,
    },
    AgentToggleSettings,
    AgentPresetSelected(&'static str),
    AgentBaseUrlChanged(String),
    AgentModelChanged(String),
    AgentKeyChanged(String),
    AgentProxyChanged(String),
    AgentSaveSettings,
    AgentTestConnection,
    // Health, history range & alerts
    SelectHistoryRange(HistoryRange),
    OpenAlertSettingsModal,
    AlertToggleDesktop,
    AlertToggleWarning,
    AlertCooldownChanged(String),
    AlertDiskWarnChanged(String),
    AlertDiskCritChanged(String),
    AlertMemWarnChanged(String),
    AlertOfflineGraceChanged(String),
    AlertWeComChanged(String),
    AlertDingTalkUrlChanged(String),
    AlertDingTalkSecretChanged(String),
    AlertFeishuUrlChanged(String),
    AlertFeishuSecretChanged(String),
    AlertSaveSettings,
    AlertTestChannel(AlertChannelKind),
    // Vendor / Operator mode, customer binding, customer directory & remote assist
    SidebarSearchChanged(String),
    OpenVendorCenterModal,
    VendorTabSelected(VendorModalTab),
    VendorBindingCodeChanged(String),
    VendorConfirmApplyBinding,
    VendorClearCustomerBinding,
    OpVendorIdChanged(String),
    OpVendorNameChanged(String),
    OpContactChanged(String),
    OpPubkeyChanged(String),
    OpGenerateKeypair,
    OpRelayHostChanged(String),
    OpRelayPortChanged(String),
    OpRelayUserChanged(String),
    OpGenerateRelayKeypair,
    OpToggleLowFreq,
    OpSaveProfile,
    OpExitOperatorMode,
    CustIdChanged(String),
    CustNameChanged(String),
    CustContactChanged(String),
    CustAccessChanged(CustomerAccessMode),
    CustSaveRecord,
    CustDeleteRecord(String),
    CustAssignServer {
        customer_id: Option<String>,
        alias: String,
    },
    CustGenerateBindingCode(String),
    CopyTextToClipboard(String),
    ToggleRemoteAssist {
        alias: String,
        enable: bool,
    },
    OpenRemoteAssistAudit(String),
    RelayRemoteUserChanged(String),
    RefreshOnlineRelayCustomers,
    ConnectOnlineRelayCustomer {
        customer_id: String,
        customer_name: String,
        socket_path: String,
    },
    // Customer Simple View, One-Click Fix & One-Click Help (P4)
    SetViewMode(ViewMode),
    ToggleCustomerAgentVisibility,
    OpenQuickFixModal(QuickFixPlan),
    QuickFixToggleRawCmd,
    ConfirmExecuteQuickFix,
    OpenHelpModal {
        alias: String,
        focus_container: Option<String>,
        extra_log: Option<String>,
    },
    HelpNoteChanged(String),
    SubmitHelpRequest,
    OpHelpWeComChanged(String),
    OpHelpDingTalkUrlChanged(String),
    OpHelpDingTalkSecretChanged(String),
    OpHelpFeishuUrlChanged(String),
    OpHelpFeishuSecretChanged(String),
    // Onboarding, .pem import, re-pairing, safer delete & Undo (P5)
    ToggleHeaderMoreMenu,
    ToggleOfflineRawError,
    RePairServer(String),
    AddFormAuthTabChanged(AddAuthTab),
    AddFormPemPathChanged(String),
    AddFormPemPassphraseChanged(String),
    AddFormToggleGuide,
    AddFormGuideTabChanged(CloudGuideTab),
    AddFormToggleRawError,
    DeleteToggleRemoteKey,
    UndoDeleteServer(std::path::PathBuf),
}

pub struct MonitorApp {
    pub prefs: UiPreferences,
    native_tray: MainThreadTrayGuard,
    main_window: Option<window::Id>,
    window_size: Size,
    cmd_tx: Option<UnboundedSender<BackendCommand>>,
    server_order: Vec<String>,
    nodes: HashMap<String, NodeViewState>,
    selected_alias: Option<String>,
    active_tab: WorkspaceTab,
    history_range: HistoryRange,
    timeline_events: Vec<TimelineEvent>,
    alert_settings: AlertSettings,
    vendor: VendorRuntimeState,
    relay_status: RelayTunnelStatus,
    view_mode: ViewMode,
    view_mode_override: Option<ViewMode>,
    header_more_open: bool,
    offline_show_raw_error: bool,
    sidebar_search: String,
    search_query: String,
    log_drawer: Option<ActiveLogDrawer>,
    overlay: Option<ActiveOverlay>,
    toast: Option<ToastBanner>,
    agent: AgentPanelState,
}

fn build_transparent_window_settings() -> window::Settings {
    let mut s = window::Settings::default();
    s.size = Size::new(1440.0, 900.0);
    s.min_size = Some(Size::new(760.0, 480.0));
    s.resizable = true;
    s.decorations = false;
    s.transparent = true;
    s.blur = true;
    s.icon = window::icon::from_rgba(ICON_64_RGBA.to_vec(), 64, 64).ok();
    s
}

pub fn boot() -> (MonitorApp, Task<Message>) {
    let prefs = UiPreferences::load();
    let native_tray = init_main_thread_tray();
    let (win_id, open_task) = window::open(build_transparent_window_settings());

    let vendor = VendorRuntimeState::load_from_disk();
    let initial_view_mode = match vendor.mode {
        AppMode::Customer => ViewMode::Simple,
        AppMode::Operator => ViewMode::Pro,
    };

    let app = MonitorApp {
        prefs,
        native_tray,
        main_window: Some(win_id),
        window_size: Size::new(1440.0, 900.0),
        cmd_tx: None,
        server_order: Vec::new(),
        nodes: HashMap::new(),
        selected_alias: None,
        active_tab: WorkspaceTab::Overview,
        history_range: HistoryRange::Min30,
        timeline_events: Vec::new(),
        alert_settings: AlertSettings::default(),
        vendor,
        relay_status: RelayTunnelStatus::Inactive,
        view_mode: initial_view_mode,
        view_mode_override: None,
        header_more_open: false,
        offline_show_raw_error: false,
        sidebar_search: String::new(),
        search_query: String::new(),
        log_drawer: None,
        overlay: None,
        toast: None,
        agent: AgentPanelState::default(),
    };

    (app, open_task.map(Message::WindowOpened))
}

pub fn title(_state: &MonitorApp, _window: window::Id) -> String {
    "PrismDock".to_string()
}

pub fn theme(state: &MonitorApp, _window: window::Id) -> Theme {
    if state.prefs.is_light {
        Theme::Light
    } else {
        Theme::Dark
    }
}

pub fn daemon_style(state: &MonitorApp, _theme: &Theme) -> iced::theme::Style {
    let pal = GlassPalette::resolve(&state.prefs);
    iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: pal.fg,
    }
}

pub fn subscription(_state: &MonitorApp) -> Subscription<Message> {
    Subscription::batch([
        window::close_requests().map(Message::WindowCloseRequested),
        window::resize_events().map(|(_id, size)| Message::WindowResized(size)),
        Subscription::run(start_backend_stream).map(Message::Backend),
    ])
}

pub fn update(state: &mut MonitorApp, message: Message) -> Task<Message> {
    match message {
        Message::NoOp => Task::none(),
        Message::WindowOpened(id) => {
            state.main_window = Some(id);
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::SetWindowVisible(true));
            }
            #[cfg(target_os = "windows")]
            {
                win32_frameless::attach_resize_hook(id)
            }
            #[cfg(not(target_os = "windows"))]
            {
                Task::none()
            }
        }
        Message::WindowCloseRequested(id) => {
            if state.main_window == Some(id) {
                state.main_window = None;
                if let Some(ref tx) = state.cmd_tx {
                    let _ = tx.send(BackendCommand::SetWindowVisible(false));
                }
            }
            window::close(id)
        }
        Message::WindowResized(size) => {
            state.window_size = size;
            Task::none()
        }
        Message::StartWindowDrag => {
            if let Some(id) = state.main_window {
                #[cfg(target_os = "windows")]
                {
                    win32_frameless::start_drag(id)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    window::drag(id)
                }
            } else {
                Task::none()
            }
        }
        Message::StartWindowResize(dir) => {
            if let Some(id) = state.main_window {
                #[cfg(target_os = "windows")]
                {
                    win32_frameless::start_resize(id, dir)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    window::drag_resize(id, dir)
                }
            } else {
                Task::none()
            }
        }
        Message::TrafficCloseClicked => {
            if let Some(id) = state.main_window.take() {
                if let Some(ref tx) = state.cmd_tx {
                    let _ = tx.send(BackendCommand::SetWindowVisible(false));
                }
                window::close(id)
            } else {
                Task::none()
            }
        }
        Message::TrafficMinimizeClicked => {
            if let Some(id) = state.main_window {
                window::minimize(id, true)
            } else {
                Task::none()
            }
        }
        Message::TrafficMaximizeClicked => {
            if let Some(id) = state.main_window {
                window::toggle_maximize(id)
            } else {
                Task::none()
            }
        }
        Message::SelectServer(alias) => {
            state.header_more_open = false;
            state.offline_show_raw_error = false;
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::SetActiveNode {
                    alias: Some(alias.clone()),
                });
                if matches!(
                    state.history_range,
                    HistoryRange::Hours24 | HistoryRange::Days7
                ) {
                    let _ = tx.send(BackendCommand::RequestNodeHistory {
                        alias: alias.clone(),
                        range: state.history_range,
                    });
                }
            }
            state.selected_alias = Some(alias);
            Task::none()
        }
        Message::SwitchTab(tab) => {
            state.active_tab = tab;
            Task::none()
        }
        Message::SearchFilterChanged(q) => {
            state.search_query = q;
            Task::none()
        }
        Message::ReloadConfigClicked => {
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::ReloadSshConfig);
            }
            Task::none()
        }
        Message::ReconnectClicked(alias) => {
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::ReconnectNode { alias });
            }
            Task::none()
        }
        Message::TrustNewHostKey { alias, host, port } => {
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::TrustNewHostKey { alias, host, port });
            }
            Task::none()
        }
        Message::ToggleLightDarkClicked => {
            state.prefs.toggle_light_dark();
            Task::none()
        }
        Message::GlassAlphaSliderChanged(pct) => {
            state.prefs.glass_alpha = (pct / 100.0).clamp(0.42, 0.98);
            state.prefs.save();
            Task::none()
        }
        Message::CloseOverlay => {
            // Prevent accidental backdrop close while keygen/SSH provisioning is mid-flight
            let busy = matches!(
                state.overlay,
                Some(ActiveOverlay::AddServer(ref f)) if f.is_submitting
            ) || matches!(
                state.overlay,
                Some(ActiveOverlay::ConfirmDelete { is_deleting: true, .. })
            ) || matches!(
                state.overlay,
                Some(ActiveOverlay::QuickFix(ref q)) if q.running
            ) || matches!(
                state.overlay,
                Some(ActiveOverlay::Help(ref h)) if h.sending
            );
            if !busy {
                release_agent_dialog(state, "用户取消了添加");
                state.overlay = None;
            }
            Task::none()
        }
        Message::DismissToast => {
            state.toast = None;
            Task::none()
        }
        Message::OpenAddServerModal => {
            release_agent_dialog(state, "添加弹窗被用户重新打开，本次未添加");
            state.overlay = Some(ActiveOverlay::AddServer(AddServerModalState::default()));
            Task::none()
        }
        Message::AddFormHostnameChanged(v) => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if !f.is_submitting {
                    if let Some(parsed) = parse_smart_ssh_input(&v) {
                        f.hostname = parsed.hostname.clone();
                        let mut parts = vec![format!("地址 {}", parsed.hostname)];
                        if let Some(u) = parsed.user {
                            parts.push(format!("账号 {}", u));
                            f.user = u;
                        }
                        if let Some(p) = parsed.port {
                            parts.push(format!("端口 {}", p));
                            f.port = p.to_string();
                        }
                        if !f.alias_manually_edited && !f.re_pair_mode {
                            f.alias = derive_default_alias(&f.hostname);
                        }
                        f.smart_parse_hint = Some(format!("已自动拆分：{}", parts.join(" · ")));
                    } else {
                        if !f.alias_manually_edited && !f.re_pair_mode {
                            f.alias = derive_default_alias(&v);
                        }
                        f.hostname = v;
                        f.smart_parse_hint = None;
                    }
                    f.error_text = None;
                }
            }
            Task::none()
        }
        Message::AddFormPortChanged(v) => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if !f.is_submitting {
                    f.port = v.chars().filter(|c| c.is_ascii_digit()).take(5).collect();
                }
            }
            Task::none()
        }
        Message::AddFormUserChanged(v) => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if !f.is_submitting {
                    f.user = v;
                }
            }
            Task::none()
        }
        Message::AddFormPasswordChanged(v) => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if !f.is_submitting {
                    f.password = v;
                    f.error_text = None;
                }
            }
            Task::none()
        }
        Message::AddFormAliasChanged(v) => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if !f.is_submitting {
                    f.alias_manually_edited = !v.trim().is_empty();
                    f.alias = v;
                    f.error_text = None;
                }
            }
            Task::none()
        }
        Message::AddFormNoteChanged(v) => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if !f.is_submitting {
                    f.comment_note = v;
                }
            }
            Task::none()
        }
        Message::AddFormToggleVendorAssist => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if !f.is_submitting {
                    f.install_vendor_assist = !f.install_vendor_assist;
                }
            }
            Task::none()
        }
        Message::SubmitProvisionNewServer => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if f.is_submitting {
                    return Task::none();
                }
                let port_num = if f.port.trim().is_empty() {
                    22
                } else {
                    match f.port.trim().parse::<u16>() {
                        Ok(p) if p >= 1 => p,
                        _ => {
                            f.error_text =
                                Some("SSH 端口必须是 1 到 65535 之间的数字".to_string());
                            return Task::none();
                        }
                    }
                };
                if f.hostname.trim().is_empty() {
                    f.error_text = Some("请输入远端服务器的 IP 地址或域名".to_string());
                    return Task::none();
                }
                if f.alias.trim().is_empty() {
                    f.alias = derive_default_alias(&f.hostname);
                }
                if f.alias.trim().is_empty() {
                    f.error_text = Some("请输入节点连接别名（如 server-prod）".to_string());
                    return Task::none();
                }
                let auth = match f.auth_tab {
                    AddAuthTab::Password => {
                        if f.password.is_empty() {
                            f.error_text =
                                Some("请输入服务器一次性登录密码以自动部署生成的公钥".to_string());
                            return Task::none();
                        }
                        ProvisionAuth::Password(f.password.clone())
                    }
                    AddAuthTab::PrivateKey => {
                        if f.pem_key_path.trim().is_empty() {
                            f.error_text =
                                Some("请填写已有 .pem / 私钥文件的本机路径".to_string());
                            return Task::none();
                        }
                        ProvisionAuth::PrivateKeyFile {
                            path: f.pem_key_path.trim().to_string(),
                            passphrase: f.pem_passphrase.clone(),
                        }
                    }
                };
                let Some(ref tx) = state.cmd_tx else {
                    f.error_text = Some("后台服务正在初始化，请稍后再试".to_string());
                    return Task::none();
                };

                f.is_submitting = true;
                f.step = 1;
                f.progress_text = "正在启动自动配对流水线...".to_string();
                f.error_text = None;
                f.show_raw_error = false;

                let install_vendor_key = if f.install_vendor_assist {
                    state
                        .vendor
                        .active_vendor_profile()
                        .and_then(|p| {
                            p.normalized_authorized_key_line()
                                .ok()
                                .map(|line| (line, p.marker()))
                        })
                } else {
                    None
                };

                let req = ProvisionRequest {
                    alias: f.alias.trim().to_string(),
                    hostname: f.hostname.trim().to_string(),
                    port: port_num,
                    user: if f.user.trim().is_empty() {
                        "root".to_string()
                    } else {
                        f.user.trim().to_string()
                    },
                    auth,
                    comment_note: f.comment_note.trim().to_string(),
                    install_vendor_key,
                    replace_existing: f.re_pair_mode,
                };
                let _ = tx.send(BackendCommand::ProvisionNewServer(req));
            }
            Task::none()
        }
        Message::RequestDeleteServer(alias) => {
            state.header_more_open = false;
            release_agent_dialog(state, "添加弹窗被关闭，本次未添加");
            let plan = analyze_server_deletion(&alias);
            let node_is_online = state
                .nodes
                .get(&alias)
                .map(|n| n.connection.is_online())
                .unwrap_or(false);
            let has_exclusive_pub = plan
                .as_ref()
                .map(|p| {
                    p.exclusive_keys_to_remove
                        .iter()
                        .any(|k| k.to_string_lossy().ends_with(".pub"))
                })
                .unwrap_or(false);
            state.overlay = Some(ActiveOverlay::ConfirmDelete {
                alias,
                plan,
                node_is_online,
                remove_remote_key: node_is_online && has_exclusive_pub,
                is_deleting: false,
            });
            Task::none()
        }
        Message::ConfirmExecuteDeleteServer(alias) => {
            let mut remove_remote_key = false;
            if let Some(ActiveOverlay::ConfirmDelete {
                ref mut is_deleting,
                remove_remote_key: rrk,
                ..
            }) = state.overlay
            {
                *is_deleting = true;
                remove_remote_key = rrk;
            }
            if state
                .log_drawer
                .as_ref()
                .map(|d| d.alias == alias)
                .unwrap_or(false)
            {
                state.log_drawer = None;
                if let Some(ref tx) = state.cmd_tx {
                    let _ = tx.send(BackendCommand::StopContainerLogs);
                }
            }
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::DeleteServer {
                    alias,
                    remove_remote_key,
                });
            }
            Task::none()
        }
        Message::OpenContainerLogs {
            alias,
            container_id,
            container_name,
        } => {
            state.log_drawer = Some(ActiveLogDrawer {
                alias: alias.clone(),
                container_id: container_id.clone(),
                container_name: container_name.clone(),
                lines: VecDeque::new(),
                paused: false,
                filter_query: String::new(),
                status_error: None,
            });
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::StartContainerLogs {
                    alias,
                    container_id,
                    container_name,
                });
            }
            Task::none()
        }
        Message::CloseContainerLogs => {
            state.log_drawer = None;
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::StopContainerLogs);
            }
            Task::none()
        }
        Message::TogglePauseLogs => {
            if let Some(ref mut d) = state.log_drawer {
                d.paused = !d.paused;
            }
            Task::none()
        }
        Message::ClearLogsView => {
            if let Some(ref mut d) = state.log_drawer {
                d.lines.clear();
            }
            Task::none()
        }
        Message::LogFilterChanged(q) => {
            if let Some(ref mut d) = state.log_drawer {
                d.filter_query = q;
            }
            Task::none()
        }
        Message::QuitAppClicked => {
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::Shutdown);
            }
            crate::ssh_worker::cleanup_runtime_sock_dir();
            iced::exit()
        }
        Message::Backend(ev) => handle_backend_event(state, ev),
        Message::ToggleAgentPanel => {
            state.agent.open = !state.agent.open;
            Task::none()
        }
        Message::AgentInputChanged(v) => {
            state.agent.input = v;
            Task::none()
        }
        Message::AgentSend => {
            let text = state.agent.input.trim().to_string();
            if text.is_empty() || state.agent.busy {
                return Task::none();
            }
            state.agent.input.clear();
            state.agent.settings_open = false;
            state.agent.items.push(ChatItem::User(text.clone()));
            send_agent(state, AgentCommand::Prompt { text });
            Task::none()
        }
        Message::AgentStop => {
            send_agent(state, AgentCommand::Cancel);
            Task::none()
        }
        Message::AgentReset => {
            state.agent.items.clear();
            send_agent(state, AgentCommand::Reset);
            Task::none()
        }
        Message::AgentConfirm(request_id, approve) => {
            if let Some(approve) = state.agent.decide(request_id, approve) {
                send_agent(state, AgentCommand::Confirm { request_id, approve });
            }
            Task::none()
        }
        Message::AgentToggleConfirmRawCmd(request_id) => {
            state.agent.toggle_confirm_raw_cmd(request_id);
            Task::none()
        }
        Message::AskAgentAboutIssue {
            alias,
            issue_title,
            issue_detail,
        } => {
            state.agent.open = true;
            state.agent.settings_open = false;
            if !state.agent.busy {
                let prompt = if issue_detail.trim().is_empty() {
                    format!(
                        "服务器 `{}` 当前异常：{}。请先用只读诊断工具查明根因，并用通俗中文给出处理建议。",
                        alias, issue_title
                    )
                } else {
                    format!(
                        "服务器 `{}` 当前异常：{}（{}）。请先用只读诊断工具查明根因，并用通俗中文给出处理建议。",
                        alias, issue_title, issue_detail
                    )
                };
                state.agent.items.push(ChatItem::User(prompt.clone()));
                send_agent(state, AgentCommand::Prompt { text: prompt });
            }
            Task::none()
        }
        Message::AgentToggleTool(id) => {
            state.agent.toggle_tool(id);
            Task::none()
        }
        Message::AgentCopyToolOutput(id) => match state.agent.tool_output(id) {
            Some(full) => iced::clipboard::write(full),
            None => Task::none(),
        },
        Message::AgentToggleSettings => {
            state.agent.settings_open = !state.agent.settings_open;
            Task::none()
        }
        Message::AgentPresetSelected(id) => {
            state.agent.select_preset(id);
            Task::none()
        }
        Message::AgentBaseUrlChanged(v) => {
            state.agent.settings_draft.base_url = v;
            Task::none()
        }
        Message::AgentModelChanged(v) => {
            state.agent.settings_draft.model = v;
            Task::none()
        }
        Message::AgentKeyChanged(v) => {
            state.agent.key_draft = v;
            Task::none()
        }
        Message::AgentProxyChanged(v) => {
            state.agent.settings_draft.proxy = v;
            Task::none()
        }
        Message::AgentSaveSettings => {
            let key = state.agent.key_draft.trim().to_string();
            let settings = state.agent.settings_draft.clone();
            send_agent(
                state,
                AgentCommand::SaveSettings {
                    settings,
                    api_key: if key.is_empty() { None } else { Some(key) },
                },
            );
            Task::none()
        }
        Message::AgentTestConnection => {
            send_agent(state, AgentCommand::TestConnection);
            Task::none()
        }
        Message::SelectHistoryRange(range) => {
            state.history_range = range;
            if matches!(range, HistoryRange::Hours24 | HistoryRange::Days7) {
                if let (Some(ref alias), Some(ref tx)) = (&state.selected_alias, &state.cmd_tx) {
                    let _ = tx.send(BackendCommand::RequestNodeHistory {
                        alias: alias.clone(),
                        range,
                    });
                }
            }
            Task::none()
        }
        Message::OpenAlertSettingsModal => {
            release_agent_dialog(state, "添加弹窗被关闭，本次未添加");
            state.overlay = Some(ActiveOverlay::AlertSettings(
                AlertSettingsModalState::from_settings(&state.alert_settings),
            ));
            Task::none()
        }
        Message::AlertToggleDesktop => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.desktop_enabled = !f.desktop_enabled;
            }
            Task::none()
        }
        Message::AlertToggleWarning => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.notify_warning = !f.notify_warning;
            }
            Task::none()
        }
        Message::AlertCooldownChanged(v) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.cooldown_mins = v.chars().filter(|c| c.is_ascii_digit()).take(4).collect();
            }
            Task::none()
        }
        Message::AlertDiskWarnChanged(v) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.disk_warn_pct = v.chars().filter(|c| c.is_ascii_digit()).take(2).collect();
            }
            Task::none()
        }
        Message::AlertDiskCritChanged(v) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.disk_crit_pct = v.chars().filter(|c| c.is_ascii_digit()).take(2).collect();
            }
            Task::none()
        }
        Message::AlertMemWarnChanged(v) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.mem_avail_warn_pct = v.chars().filter(|c| c.is_ascii_digit()).take(2).collect();
            }
            Task::none()
        }
        Message::AlertOfflineGraceChanged(v) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.offline_grace_secs = v.chars().filter(|c| c.is_ascii_digit()).take(3).collect();
            }
            Task::none()
        }
        Message::AlertWeComChanged(v) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.wecom_webhook = v;
            }
            Task::none()
        }
        Message::AlertDingTalkUrlChanged(v) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.dingtalk_webhook = v;
            }
            Task::none()
        }
        Message::AlertDingTalkSecretChanged(v) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.dingtalk_secret = v;
            }
            Task::none()
        }
        Message::AlertFeishuUrlChanged(v) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.feishu_webhook = v;
            }
            Task::none()
        }
        Message::AlertFeishuSecretChanged(v) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.feishu_secret = v;
            }
            Task::none()
        }
        Message::AlertSaveSettings => {
            if let Some(ActiveOverlay::AlertSettings(ref f)) = state.overlay {
                let new_cfg = f.to_settings(&state.alert_settings);
                state.alert_settings = new_cfg.clone();
                if let Some(ref tx) = state.cmd_tx {
                    let _ = tx.send(BackendCommand::UpdateAlertSettings(new_cfg));
                }
                state.overlay = None;
                state.toast = Some(ToastBanner::info("告警与推送设置已保存并立即生效"));
            }
            Task::none()
        }
        Message::AlertTestChannel(channel) => {
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                let draft = f.to_settings(&state.alert_settings);
                f.test_feedback = Some((true, format!("正在发送 {} 测试消息...", channel.label())));
                if let Some(ref tx) = state.cmd_tx {
                    let _ = tx.send(BackendCommand::TestAlertChannel {
                        channel,
                        settings: draft,
                    });
                }
            }
            Task::none()
        }
        Message::SidebarSearchChanged(q) => {
            state.sidebar_search = q;
            Task::none()
        }
        Message::OpenVendorCenterModal => {
            release_agent_dialog(state, "添加弹窗被关闭，本次未添加");
            let mut modal = VendorCenterModalState::from_state(&state.vendor);
            if state.vendor.mode == AppMode::Operator {
                modal.relay_loading = true;
                if let Some(ref tx) = state.cmd_tx {
                    let _ = tx.send(BackendCommand::RefreshOnlineRelayCustomers);
                }
            }
            state.overlay = Some(ActiveOverlay::VendorCenter(modal));
            Task::none()
        }
        Message::VendorTabSelected(tab) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.tab = tab;
                f.feedback = None;
            }
            Task::none()
        }
        Message::VendorBindingCodeChanged(raw) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.binding_preview = if raw.trim().is_empty() {
                    None
                } else {
                    Some(BindingPayload::decode_binding_code(&raw))
                };
                f.binding_code_input = raw;
                f.feedback = None;
            }
            Task::none()
        }
        Message::VendorConfirmApplyBinding => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                match BindingPayload::decode_binding_code(&f.binding_code_input) {
                    Ok(payload) => {
                        let binding = CustomerBinding::from_payload(payload);
                        let vname = binding.profile.vendor_name.clone();
                        if let Some(ref tx) = state.cmd_tx {
                            let _ = tx.send(BackendCommand::ApplyCustomerBinding(binding));
                        }
                        f.binding_code_input.clear();
                        f.binding_preview = None;
                        f.feedback = Some((true, format!("已成功绑定服务商「{}」 ✓", vname)));
                    }
                    Err(e) => {
                        f.feedback = Some((false, e));
                    }
                }
            }
            Task::none()
        }
        Message::VendorClearCustomerBinding => {
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::ClearCustomerBinding);
            }
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.feedback = Some((true, "已解除服务商绑定（如需彻底取消访问，请在对应服务器关闭远程协助）".into()));
            }
            Task::none()
        }
        Message::OpVendorIdChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_vendor_id = v;
            }
            Task::none()
        }
        Message::OpVendorNameChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_vendor_name = v;
            }
            Task::none()
        }
        Message::OpContactChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_contact = v;
            }
            Task::none()
        }
        Message::OpPubkeyChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_pubkey = v;
            }
            Task::none()
        }
        Message::OpGenerateKeypair => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                let vid = if f.op_vendor_id.trim().len() >= 2 {
                    f.op_vendor_id.trim().to_string()
                } else {
                    "feng-ops".to_string()
                };
                f.op_vendor_id = vid.clone();
                match generate_operator_support_keypair(&vid) {
                    Ok((priv_path, pub_line)) => {
                        f.op_privkey_path = priv_path.display().to_string();
                        f.op_pubkey = pub_line;
                        f.feedback = Some((
                            true,
                            format!("已生成服务商远程协助密钥对（私钥：{}）", f.op_privkey_path),
                        ));
                    }
                    Err(e) => f.feedback = Some((false, e)),
                }
            }
            Task::none()
        }
        Message::OpRelayHostChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_relay_host = v;
            }
            Task::none()
        }
        Message::OpRelayPortChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_relay_port = v.chars().filter(|c| c.is_ascii_digit()).take(5).collect();
            }
            Task::none()
        }
        Message::OpRelayUserChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_relay_user = v;
            }
            Task::none()
        }
        Message::OpGenerateRelayKeypair => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                match generate_relay_keypair() {
                    Ok((priv_path, pem, pub_line)) => {
                        f.op_relay_privkey_pem = Some(pem);
                        f.op_relay_pubkey_preview = pub_line;
                        f.feedback = Some((
                            true,
                            format!(
                                "已生成中转专用密钥（{}），请记得点击「保存运维模式配置」并在中转机运行初始化脚本",
                                priv_path.display()
                            ),
                        ));
                    }
                    Err(e) => f.feedback = Some((false, e)),
                }
            }
            Task::none()
        }
        Message::OpToggleLowFreq => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_low_freq = !f.op_low_freq;
            }
            Task::none()
        }
        Message::OpSaveProfile => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                match f.to_operator_profile(state.vendor.operator.as_ref()) {
                    Ok(mut op) => {
                        // Sync current alert webhooks into help webhooks as sensible default
                        if op.profile.help_wecom_webhook.is_empty() {
                            op.profile.help_wecom_webhook = state.alert_settings.wecom_webhook.clone();
                        }
                        if op.profile.help_dingtalk_webhook.is_empty() {
                            op.profile.help_dingtalk_webhook =
                                state.alert_settings.dingtalk_webhook.clone();
                            op.profile.help_dingtalk_secret =
                                state.alert_settings.dingtalk_secret.clone();
                        }
                        if op.profile.help_feishu_webhook.is_empty() {
                            op.profile.help_feishu_webhook =
                                state.alert_settings.feishu_webhook.clone();
                            op.profile.help_feishu_secret =
                                state.alert_settings.feishu_secret.clone();
                        }
                        if let Some(ref tx) = state.cmd_tx {
                            let _ = tx.send(BackendCommand::SaveOperatorProfile(op));
                        }
                        f.feedback = Some((true, "运维模式已启用并保存配置 ✓".into()));
                    }
                    Err(e) => f.feedback = Some((false, e)),
                }
            }
            Task::none()
        }
        Message::OpExitOperatorMode => {
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::ExitOperatorMode);
            }
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.feedback = Some((true, "已退出运维模式，切换回客户模式".into()));
            }
            Task::none()
        }
        Message::CustIdChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.cust_id = v;
            }
            Task::none()
        }
        Message::CustNameChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.cust_name = v;
            }
            Task::none()
        }
        Message::CustContactChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.cust_contact = v;
            }
            Task::none()
        }
        Message::CustAccessChanged(m) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.cust_access = m;
            }
            Task::none()
        }
        Message::CustSaveRecord => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                let existing_aliases = state
                    .vendor
                    .customers
                    .customers
                    .iter()
                    .find(|c| c.id == f.cust_id.trim())
                    .map(|c| c.server_aliases.clone())
                    .unwrap_or_default();
                let mut reg = state.vendor.customers.clone();
                match reg.upsert(CustomerRecord {
                    id: f.cust_id.clone(),
                    name: f.cust_name.clone(),
                    contact: f.cust_contact.clone(),
                    server_aliases: existing_aliases,
                    access_mode: f.cust_access,
                    notes: f.cust_notes.clone(),
                }) {
                    Ok(()) => {
                        state.vendor.customers = reg.clone();
                        if let Some(ref tx) = state.cmd_tx {
                            let _ = tx.send(BackendCommand::SaveCustomerRegistry(reg));
                        }
                        f.cust_id.clear();
                        f.cust_name.clear();
                        f.cust_contact.clear();
                        f.feedback = Some((true, "客户档案已保存 ✓".into()));
                    }
                    Err(e) => f.feedback = Some((false, e)),
                }
            }
            Task::none()
        }
        Message::CustDeleteRecord(cid) => {
            let mut reg = state.vendor.customers.clone();
            reg.remove(&cid);
            state.vendor.customers = reg.clone();
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::SaveCustomerRegistry(reg));
            }
            Task::none()
        }
        Message::CustAssignServer { customer_id, alias } => {
            let mut reg = state.vendor.customers.clone();
            reg.assign_server(customer_id.as_deref(), &alias);
            state.vendor.customers = reg.clone();
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::SaveCustomerRegistry(reg));
            }
            Task::none()
        }
        Message::CustGenerateBindingCode(cid) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                let cust_opt = state
                    .vendor
                    .customers
                    .customers
                    .iter()
                    .find(|c| c.id == cid)
                    .cloned();
                let op_opt = state.vendor.operator.clone();
                match (cust_opt, op_opt) {
                    (Some(cust), Some(op)) => {
                        let payload = BindingPayload {
                            customer_id: cust.id,
                            customer_name: cust.name.clone(),
                            profile: op.profile,
                        };
                        match payload.encode_binding_code() {
                            Ok(code) => {
                                f.generated_binding_code = Some((cust.name, code));
                                f.feedback = Some((
                                    true,
                                    "已生成专属绑定码，点击「复制绑定码」发给客户粘贴即可绑定 ✓"
                                        .into(),
                                ));
                            }
                            Err(e) => f.feedback = Some((false, e)),
                        }
                    }
                    (_, None) => {
                        f.feedback = Some((
                            false,
                            "请先切换到「运维模式配置」标签填写服务商信息并生成密钥对".into(),
                        ));
                    }
                    (None, _) => {
                        f.feedback = Some((false, "未找到该客户档案".into()));
                    }
                }
            }
            Task::none()
        }
        Message::CopyTextToClipboard(text) => {
            state.toast = Some(ToastBanner::info("已复制到剪贴板 ✓"));
            iced::clipboard::write(text)
        }
        Message::ToggleRemoteAssist { alias, enable } => {
            if let Some(node) = state.nodes.get_mut(&alias) {
                node.assist_busy = true;
            }
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::ToggleRemoteAssist { alias, enable });
            }
            Task::none()
        }
        Message::OpenRemoteAssistAudit(alias) => {
            release_agent_dialog(state, "添加弹窗被关闭，本次未添加");
            state.overlay = Some(ActiveOverlay::RemoteAssistAudit {
                alias: alias.clone(),
                view: None,
            });
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::FetchRemoteAssistAudit { alias });
            }
            Task::none()
        }
        Message::RelayRemoteUserChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.relay_remote_user = v;
            }
            Task::none()
        }
        Message::RefreshOnlineRelayCustomers => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.relay_loading = true;
            }
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::RefreshOnlineRelayCustomers);
            }
            Task::none()
        }
        Message::ConnectOnlineRelayCustomer {
            customer_id,
            customer_name,
            socket_path,
        } => {
            let remote_user = match state.overlay {
                Some(ActiveOverlay::VendorCenter(ref f)) if !f.relay_remote_user.trim().is_empty() => {
                    f.relay_remote_user.trim().to_string()
                }
                _ => "root".to_string(),
            };
            let relay_host = state
                .vendor
                .operator
                .as_ref()
                .map(|o| o.profile.relay_host.trim().to_string())
                .unwrap_or_default();
            let jump_alias = state
                .nodes
                .values()
                .find(|n| n.config.hostname == relay_host || n.config.alias == relay_host)
                .map(|n| n.config.alias.clone())
                .unwrap_or(relay_host);
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::ConnectRelayCustomer {
                    customer_id,
                    customer_name,
                    remote_user,
                    relay_jump_alias: jump_alias,
                    socket_path,
                });
            }
            Task::none()
        }
        Message::SetViewMode(mode) => {
            state.view_mode = mode;
            state.view_mode_override = Some(mode);
            Task::none()
        }
        Message::ToggleCustomerAgentVisibility => {
            state.prefs.show_agent_in_customer_mode = !state.prefs.show_agent_in_customer_mode;
            state.prefs.save();
            Task::none()
        }
        Message::OpenQuickFixModal(plan) => {
            state.overlay = Some(ActiveOverlay::QuickFix(QuickFixModalState::new(plan)));
            Task::none()
        }
        Message::QuickFixToggleRawCmd => {
            if let Some(ActiveOverlay::QuickFix(ref mut q)) = state.overlay {
                q.show_raw_command = !q.show_raw_command;
            }
            Task::none()
        }
        Message::ConfirmExecuteQuickFix => {
            let plan_opt = match state.overlay {
                Some(ActiveOverlay::QuickFix(ref mut q)) if !q.running => {
                    q.running = true;
                    Some(q.plan.clone())
                }
                _ => None,
            };
            if let (Some(plan), Some(ref tx)) = (plan_opt, &state.cmd_tx) {
                let _ = tx.send(BackendCommand::ExecuteQuickFix(plan));
            }
            Task::none()
        }
        Message::OpenHelpModal {
            alias,
            focus_container,
            extra_log,
        } => {
            state.overlay = Some(ActiveOverlay::Help(HelpModalState::new(
                alias,
                focus_container,
                extra_log,
            )));
            Task::none()
        }
        Message::HelpNoteChanged(v) => {
            if let Some(ActiveOverlay::Help(ref mut h)) = state.overlay {
                h.user_note = v;
            }
            Task::none()
        }
        Message::SubmitHelpRequest => {
            let req_opt = match state.overlay {
                Some(ActiveOverlay::Help(ref mut h)) if !h.sending => {
                    h.sending = true;
                    Some(HelpRequestInput {
                        alias: h.alias.clone(),
                        user_note: h.user_note.clone(),
                        focus_container: h.focus_container.clone(),
                        extra_log_excerpt: h.extra_log_excerpt.clone(),
                    })
                }
                _ => None,
            };
            if let (Some(req), Some(ref tx)) = (req_opt, &state.cmd_tx) {
                let _ = tx.send(BackendCommand::SendHelpRequest(req));
            }
            Task::none()
        }
        Message::OpHelpWeComChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_help_wecom = v;
            }
            Task::none()
        }
        Message::OpHelpDingTalkUrlChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_help_dingtalk_url = v;
            }
            Task::none()
        }
        Message::OpHelpDingTalkSecretChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_help_dingtalk_secret = v;
            }
            Task::none()
        }
        Message::OpHelpFeishuUrlChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_help_feishu_url = v;
            }
            Task::none()
        }
        Message::OpHelpFeishuSecretChanged(v) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.op_help_feishu_secret = v;
            }
            Task::none()
        }
        Message::ToggleHeaderMoreMenu => {
            state.header_more_open = !state.header_more_open;
            Task::none()
        }
        Message::ToggleOfflineRawError => {
            state.offline_show_raw_error = !state.offline_show_raw_error;
            Task::none()
        }
        Message::RePairServer(alias) => {
            state.header_more_open = false;
            release_agent_dialog(state, "添加弹窗被重新配对替换");
            let mut form = AddServerModalState::default();
            form.re_pair_mode = true;
            form.alias = alias.clone();
            form.alias_manually_edited = true;
            if let Some(node) = state.nodes.get(&alias) {
                form.hostname = node.config.hostname.clone();
                form.port = node.config.port.to_string();
                form.user = node.config.user.clone();
                form.comment_note = node.config.comment_note.clone().unwrap_or_default();
            }
            state.overlay = Some(ActiveOverlay::AddServer(form));
            Task::none()
        }
        Message::AddFormAuthTabChanged(tab) => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if !f.is_submitting {
                    f.auth_tab = tab;
                    f.error_text = None;
                }
            }
            Task::none()
        }
        Message::AddFormPemPathChanged(v) => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if !f.is_submitting {
                    f.pem_key_path = v;
                    f.error_text = None;
                }
            }
            Task::none()
        }
        Message::AddFormPemPassphraseChanged(v) => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                if !f.is_submitting {
                    f.pem_passphrase = v;
                    f.error_text = None;
                }
            }
            Task::none()
        }
        Message::AddFormToggleGuide => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                f.show_guide = !f.show_guide;
            }
            Task::none()
        }
        Message::AddFormGuideTabChanged(tab) => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                f.guide_tab = tab;
                f.show_guide = true;
            }
            Task::none()
        }
        Message::AddFormToggleRawError => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                f.show_raw_error = !f.show_raw_error;
            }
            Task::none()
        }
        Message::DeleteToggleRemoteKey => {
            if let Some(ActiveOverlay::ConfirmDelete {
                ref mut remove_remote_key,
                is_deleting: false,
                ..
            }) = state.overlay
            {
                *remove_remote_key = !*remove_remote_key;
            }
            Task::none()
        }
        Message::UndoDeleteServer(trash_dir) => {
            state.toast = None;
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::UndoDeleteServer { trash_dir });
            }
            Task::none()
        }
    }
}

fn sync_native_tray(state: &MonitorApp) {
    let total = state.server_order.len();
    let online = state
        .nodes
        .values()
        .filter(|n| n.connection.is_online())
        .count();
    let mut worst = HealthLevel::Healthy;
    let mut abnormal = 0usize;
    let mut lines: Vec<String> = Vec::new();
    for alias in &state.server_order {
        if let Some(n) = state.nodes.get(alias) {
            if n.health.level > worst {
                worst = n.health.level;
            }
            if n.health.level != HealthLevel::Healthy {
                abnormal += 1;
                lines.push(format!("{} {}: {}", n.health.level.emoji(), alias, n.health.headline));
            }
        }
    }
    state
        .native_tray
        .update_health_summary(online, total, worst, abnormal, &lines);
}

fn send_agent(state: &MonitorApp, cmd: AgentCommand) {
    if let Some(ref tx) = state.cmd_tx {
        let _ = tx.send(BackendCommand::Agent(cmd));
    }
}

/// If the current overlay is an agent-opened add-server dialog, report back to the agent
/// (last failure if any, otherwise `reason`) and detach it, before the overlay is replaced.
fn release_agent_dialog(state: &mut MonitorApp, reason: &str) {
    let report = match state.overlay {
        Some(ActiveOverlay::AddServer(ref mut f)) => f
            .agent_request_id
            .take()
            .map(|rid| (rid, f.last_error.clone().unwrap_or_else(|| reason.to_string()))),
        _ => None,
    };
    if let Some((request_id, msg)) = report {
        send_agent(
            state,
            AgentCommand::AddServerResult {
                request_id,
                result: Err(msg),
            },
        );
    }
}

fn derive_default_alias(hostname: &str) -> String {
    let trimmed = hostname.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
        format!("server-{}", parts[3])
    } else {
        parts
            .first()
            .unwrap_or(&trimmed)
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect()
    }
}

fn handle_backend_event(state: &mut MonitorApp, ev: BackendEvent) -> Task<Message> {
    match ev {
        BackendEvent::Ready(tx) => {
            state.cmd_tx = Some(tx);
            Task::none()
        }
        BackendEvent::ServersDiscovered(servers) => {
            state.server_order = servers.iter().map(|s| s.alias.clone()).collect();
            let mut new_map = HashMap::new();
            for s in servers {
                let alias = s.alias.clone();
                let entry = match state.nodes.remove(&alias) {
                    Some(mut prev) => {
                        prev.config = s;
                        prev
                    }
                    None => NodeViewState::new(s),
                };
                new_map.insert(alias, entry);
            }
            state.nodes = new_map;
            if state
                .selected_alias
                .as_ref()
                .map(|a| !state.nodes.contains_key(a))
                .unwrap_or(true)
            {
                state.selected_alias = state
                    .server_order
                    .iter()
                    .find(|a| {
                        state
                            .nodes
                            .get(*a)
                            .map(|n| n.connection.is_online())
                            .unwrap_or(false)
                    })
                    .cloned()
                    .or_else(|| state.server_order.first().cloned());
                if let Some(ref tx) = state.cmd_tx {
                    let _ = tx.send(BackendCommand::SetActiveNode {
                        alias: state.selected_alias.clone(),
                    });
                }
            }
            Task::none()
        }
        BackendEvent::NodeConnectionChanged { alias, state: conn } => {
            let became_online = conn.is_online();
            if let Some(node) = state.nodes.get_mut(&alias) {
                node.connection = conn;
            }
            if became_online {
                let cur_online = state
                    .selected_alias
                    .as_ref()
                    .and_then(|a| state.nodes.get(a))
                    .map(|n| n.connection.is_online())
                    .unwrap_or(false);
                if !cur_online {
                    state.selected_alias = Some(alias.clone());
                    if let Some(ref tx) = state.cmd_tx {
                        let _ = tx.send(BackendCommand::SetActiveNode {
                            alias: Some(alias),
                        });
                    }
                }
            }
            sync_native_tray(state);
            Task::none()
        }
        BackendEvent::NodeHostUpdated {
            alias,
            sys_info,
            metrics,
            raw_sockets,
        } => {
            if let Some(node) = state.nodes.get_mut(&alias) {
                node.sys_info = sys_info;
                node.push_live_sample(metrics);
                node.raw_sockets = raw_sockets;
                node.recompute_topology();
            }
            Task::none()
        }
        BackendEvent::NodeDockerUpdated { alias, docker } => {
            if let Some(node) = state.nodes.get_mut(&alias) {
                node.docker = docker;
                node.recompute_topology();
            }
            Task::none()
        }
        BackendEvent::NodeHealthUpdated { alias, health } => {
            if let Some(node) = state.nodes.get_mut(&alias) {
                node.health = health;
            }
            sync_native_tray(state);
            Task::none()
        }
        BackendEvent::NodeHistoryLoaded {
            alias,
            range,
            samples,
        } => {
            if let Some(node) = state.nodes.get_mut(&alias) {
                match range {
                    HistoryRange::Min5 | HistoryRange::Min30 => {
                        if node.live_samples.is_empty() && !samples.is_empty() {
                            for s in samples {
                                node.push_live_sample(s);
                            }
                        }
                    }
                    HistoryRange::Hours24 | HistoryRange::Days7 => {
                        node.range_loaded = range;
                        node.range_samples = samples;
                    }
                }
            }
            Task::none()
        }
        BackendEvent::TimelineEventsUpdated(events) => {
            state.timeline_events = events;
            Task::none()
        }
        BackendEvent::AlertSettingsLoaded(cfg) => {
            state.alert_settings = cfg;
            Task::none()
        }
        BackendEvent::AlertTestResult {
            channel,
            ok,
            message,
        } => {
            let text = format!("{}: {}", channel, message);
            if let Some(ActiveOverlay::AlertSettings(ref mut f)) = state.overlay {
                f.test_feedback = Some((ok, text.clone()));
            } else {
                state.toast = Some(ToastBanner {
                    is_error: !ok,
                    message: text,
                    undo_trash_dir: None,
                });
            }
            Task::none()
        }
        BackendEvent::VendorStateUpdated(vs) => {
            let mode_changed = state.vendor.mode != vs.mode;
            state.vendor = vs;
            if mode_changed && state.view_mode_override.is_none() {
                state.view_mode = match state.vendor.mode {
                    AppMode::Customer => ViewMode::Simple,
                    AppMode::Operator => ViewMode::Pro,
                };
            }
            Task::none()
        }
        BackendEvent::NodePollingModeChanged { alias, mode } => {
            if let Some(node) = state.nodes.get_mut(&alias) {
                node.polling_mode = mode;
            }
            Task::none()
        }
        BackendEvent::RemoteAssistStatusUpdated { alias, status } => {
            if let Some(node) = state.nodes.get_mut(&alias) {
                node.assist_status = status.clone();
                node.assist_busy = false;
            }
            if let Some(ActiveOverlay::RemoteAssistAudit {
                alias: ref open_alias,
                view: Some(ref mut v),
            }) = state.overlay
            {
                if open_alias == &alias {
                    v.status = status;
                }
            }
            Task::none()
        }
        BackendEvent::RemoteAssistActionFinished { alias, ok, message } => {
            if let Some(node) = state.nodes.get_mut(&alias) {
                node.assist_busy = false;
            }
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.feedback = Some((ok, message.clone()));
            }
            state.toast = Some(ToastBanner {
                is_error: !ok,
                message,
                undo_trash_dir: None,
            });
            Task::none()
        }
        BackendEvent::RemoteAssistAuditLoaded(view) => {
            if let Some(ActiveOverlay::RemoteAssistAudit {
                alias: ref open_alias,
                view: ref mut slot,
            }) = state.overlay
            {
                if open_alias == &view.alias {
                    *slot = Some(view);
                }
            }
            Task::none()
        }
        BackendEvent::RelayTunnelStatusChanged(st) => {
            state.relay_status = st;
            Task::none()
        }
        BackendEvent::OnlineRelayCustomersLoaded(res) => {
            if let Some(ActiveOverlay::VendorCenter(ref mut f)) = state.overlay {
                f.relay_loading = false;
                f.online_relay_customers = Some(res);
            }
            Task::none()
        }
        BackendEvent::QuickFixFinished(res) => {
            if let Some(ActiveOverlay::QuickFix(ref mut q)) = state.overlay {
                q.running = false;
                q.result = Some(res.clone());
            } else {
                state.toast = Some(ToastBanner {
                    is_error: !res.ok,
                    message: res.verified_summary,
                    undo_trash_dir: None,
                });
            }
            Task::none()
        }
        BackendEvent::HelpRequestFinished(res) => {
            if let Some(ActiveOverlay::Help(ref mut h)) = state.overlay {
                h.sending = false;
                h.result = Some(res.clone());
            } else {
                let msg = if !res.sent_channels.is_empty() {
                    format!(
                        "服务器 `{}` 求助已推送至：{}",
                        res.alias,
                        res.sent_channels.join("、")
                    )
                } else {
                    format!("已生成服务器 `{}` 的脱敏求助诊断包", res.alias)
                };
                state.toast = Some(ToastBanner::info(msg));
            }
            Task::none()
        }
        BackendEvent::ContainerLogBatch {
            alias,
            container_id,
            lines,
        } => {
            if let Some(ref mut drawer) = state.log_drawer {
                if drawer.alias == alias && drawer.container_id == container_id && !drawer.paused {
                    for line in lines {
                        if drawer.lines.len() >= MAX_LOG_LINES {
                            drawer.lines.pop_front();
                        }
                        drawer.lines.push_back(line);
                    }
                }
            }
            Task::none()
        }
        BackendEvent::ContainerLogError {
            alias,
            container_id,
            error,
        } => {
            if let Some(ref mut drawer) = state.log_drawer {
                if drawer.alias == alias && drawer.container_id == container_id {
                    drawer.status_error = Some(error);
                }
            }
            Task::none()
        }
        BackendEvent::ProvisionProgress { step, detail } => {
            if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                f.step = step;
                f.progress_text = detail;
            }
            Task::none()
        }
        BackendEvent::ProvisionFinished { result } => match result {
            Ok(new_alias) => {
                if let Some(ActiveOverlay::AddServer(AddServerModalState {
                    agent_request_id: Some(rid),
                    ..
                })) = state.overlay
                {
                    send_agent(
                        state,
                        AgentCommand::AddServerResult {
                            request_id: rid,
                            result: Ok(new_alias.clone()),
                        },
                    );
                }
                state.overlay = None;
                state.selected_alias = Some(new_alias.clone());
                state.toast = Some(ToastBanner::info(format!(
                    "配对成功：已自动生成专属 Ed25519 密钥并将 `{}` 接入免密实时监控",
                    new_alias
                )));
                Task::none()
            }
            Err(err) => {
                if let Some(ActiveOverlay::AddServer(ref mut f)) = state.overlay {
                    f.is_submitting = false;
                    // Preserve password & .pem inputs on failure so users can fix one field and retry.
                    f.last_error = Some(err.clone());
                    f.error_text = Some(err);
                }
                Task::none()
            }
        },
        BackendEvent::ServerDeleted { alias, result } => {
            if matches!(state.overlay, Some(ActiveOverlay::AddServer(_))) {
                release_agent_dialog(state, "添加弹窗被关闭，本次未添加");
            }
            state.overlay = None;
            match result {
                Ok(outcome) => {
                    if state.selected_alias.as_deref() == Some(alias.as_str()) {
                        state.selected_alias = None;
                    }
                    state.toast = Some(ToastBanner {
                        is_error: false,
                        message: outcome.message,
                        undo_trash_dir: Some(outcome.trash_dir),
                    });
                }
                Err(err) => {
                    state.toast = Some(ToastBanner::error(format!(
                        "删除节点 `{}` 失败: {}",
                        alias, err
                    )));
                }
            }
            Task::none()
        }
        BackendEvent::ServerRestored { result } => {
            match result {
                Ok(restored_alias) => {
                    state.selected_alias = Some(restored_alias.clone());
                    state.toast = Some(ToastBanner::info(format!(
                        "已撤销移除并恢复服务器 `{}`（正在重新连接）",
                        restored_alias
                    )));
                }
                Err(err) => {
                    state.toast = Some(ToastBanner::error(format!("撤销恢复失败: {}", err)));
                }
            }
            Task::none()
        }
        BackendEvent::Agent(AgentEvent::OpenAddServer {
            request_id,
            host,
            port,
            user,
            alias,
            note,
        }) => {
            if matches!(state.overlay, Some(ActiveOverlay::AddServer(ref f)) if f.is_submitting) {
                send_agent(
                    state,
                    AgentCommand::AddServerResult {
                        request_id,
                        result: Err("另一个添加流程正在进行中".to_string()),
                    },
                );
                return Task::none();
            }
            let alias_manually_edited = alias.is_some();
            release_agent_dialog(state, "添加弹窗被新的添加请求替换");
            state.overlay = Some(ActiveOverlay::AddServer(AddServerModalState {
                alias: alias.unwrap_or_else(|| derive_default_alias(&host)),
                alias_manually_edited,
                hostname: host,
                port: port.to_string(),
                user,
                comment_note: note.unwrap_or_default(),
                agent_request_id: Some(request_id),
                ..AddServerModalState::default()
            }));
            Task::none()
        }
        BackendEvent::Agent(ev) => {
            if matches!(ev, AgentEvent::Busy(false)) {
                // The turn is over (finished or stopped): an agent dialog has nobody to report to.
                let close = match state.overlay {
                    Some(ActiveOverlay::AddServer(ref mut f)) if f.agent_request_id.is_some() => {
                        f.agent_request_id = None;
                        !f.is_submitting
                    }
                    _ => false,
                };
                if close {
                    state.overlay = None;
                }
            }
            state.agent.apply(ev);
            Task::none()
        }
        BackendEvent::TrayShowWindow => {
            if let Some(id) = state.main_window {
                window::gain_focus(id)
            } else {
                let (id, open_task) = window::open(build_transparent_window_settings());
                state.main_window = Some(id);
                open_task.map(Message::WindowOpened)
            }
        }
        BackendEvent::TrayToggleWindow => {
            if let Some(id) = state.main_window.take() {
                if let Some(ref tx) = state.cmd_tx {
                    let _ = tx.send(BackendCommand::SetWindowVisible(false));
                }
                window::close(id)
            } else {
                let (id, open_task) = window::open(build_transparent_window_settings());
                state.main_window = Some(id);
                if let Some(ref tx) = state.cmd_tx {
                    let _ = tx.send(BackendCommand::SetWindowVisible(true));
                }
                open_task.map(Message::WindowOpened)
            }
        }
        BackendEvent::TrayExitRequested => {
            if let Some(ref tx) = state.cmd_tx {
                let _ = tx.send(BackendCommand::Shutdown);
            }
            crate::ssh_worker::cleanup_runtime_sock_dir();
            iced::exit()
        }
    }
}

pub fn view(state: &MonitorApp, _window: window::Id) -> Element<'_, Message> {
    let pal = GlassPalette::resolve(&state.prefs);
    let layout = LayoutMetrics::compute(state.window_size.width, state.agent.open);

    // Z0: Liquid Glass ambient backdrop + GPUI Kit architectural micro-grid
    let backdrop = canvas(LiquidGlassBackdrop { palette: pal })
        .width(Length::Fill)
        .height(Length::Fill);

    // Z1: Inset floating island desktop workspace (12px outer margin)
    let sidebar = view_sidebar_island(state, layout, pal);
    let workspace = view_main_workspace(state, layout, pal);

    let mut island_row = row![sidebar, workspace]
        .spacing(12)
        .width(Length::Fill)
        .height(Length::Fill);
    if state.agent.open {
        island_row = island_row.push(view_agent_panel(&state.agent, layout.agent_w, pal));
    }
    // Drag window from any non-interactive blank area across the entire window.
    // Child controls (buttons, inputs, sliders, scrollbars, inner titlebars) capture
    // left-press first so they remain completely unaffected.
    let main_islands = mouse_area(
        container(island_row)
            .padding(12)
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true),
    )
    .on_press(Message::StartWindowDrag);

    // Z2: Frameless 8-direction invisible perimeter resize handles
    // (On Windows, native Win32 WM_NCHITTEST subclassing handles all 8 edges & corners at the
    //  OS level and automatically suppresses resize cursors while the window is maximized.)
    let use_widget_resize_frame = !cfg!(target_os = "windows");

    // Z3: Conditional frosted modal / popover overlay
    match (&state.overlay, use_widget_resize_frame) {
        (Some(overlay), true) => {
            let resize_frame = view_frameless_resize_borders();
            let modal_layer = view_overlay_layer(state, overlay, pal);
            stack![backdrop, main_islands, resize_frame, modal_layer]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        }
        (Some(overlay), false) => {
            let modal_layer = view_overlay_layer(state, overlay, pal);
            stack![backdrop, main_islands, modal_layer]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        }
        (None, true) => {
            let resize_frame = view_frameless_resize_borders();
            stack![backdrop, main_islands, resize_frame]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        }
        (None, false) => stack![backdrop, main_islands]
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
    }
}

fn view_sidebar_island(
    state: &MonitorApp,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'_, Message> {
    let online_count = state
        .nodes
        .values()
        .filter(|n| n.connection.is_online())
        .count();
    let total_count = state.server_order.len();
    let narrow_sidebar = layout.sidebar_w < 240.0;

    let traffic_lights = row![
        traffic_dot_button(
            Color::from_rgb8(255, 95, 86),
            "×",
            Message::TrafficCloseClicked
        ),
        traffic_dot_button(
            Color::from_rgb8(255, 189, 46),
            "−",
            Message::TrafficMinimizeClicked
        ),
        traffic_dot_button(
            Color::from_rgb8(40, 200, 64),
            "+",
            Message::TrafficMaximizeClicked
        ),
    ]
    .spacing(if narrow_sidebar { 5 } else { 7 })
    .align_y(Alignment::Center);

    let eyebrow = row![
        traffic_lights,
        space::horizontal().width(Length::Fixed(if narrow_sidebar { 2.0 } else { 6.0 })),
        text("PrismDock")
            .size(if narrow_sidebar { 12.0 } else { 13.5 })
            .color(pal.fg)
            .font(MONO_FONT)
            .wrapping(text::Wrapping::None),
        space::horizontal(),
        tinted_pill(
            format!("{}/{} 在线", online_count, total_count),
            if online_count > 0 {
                pal.success
            } else {
                pal.warning
            },
            pal
        ),
    ]
    .spacing(4)
    .align_y(Alignment::Center);

    let cta_row = row![
        primary_filled_button(
            if narrow_sidebar { "+ 新建服务器" } else { "+ 新建配对服务器" },
            Message::OpenAddServerModal,
            pal,
            true
        ),
        ghost_border_button("⟳", Message::ReloadConfigClicked, pal.fg_secondary, pal),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let crit_count = state
        .nodes
        .values()
        .filter(|n| n.health.level == HealthLevel::Critical)
        .count();
    let warn_count = state
        .nodes
        .values()
        .filter(|n| n.health.level == HealthLevel::Warning)
        .count();
    let healthy_count = state
        .nodes
        .values()
        .filter(|n| n.health.level == HealthLevel::Healthy && n.connection.is_online())
        .count();

    let fleet_summary = row![
        tinted_pill(
            state.vendor.mode.label_cn(),
            if state.vendor.mode == AppMode::Operator {
                pal.primary
            } else {
                pal.data_1
            },
            pal,
        ),
        space::horizontal(),
        row![
            text("●").size(10).color(pal.destructive),
            text(crit_count.to_string())
                .size(11)
                .color(pal.fg_secondary)
                .font(MONO_FONT),
            text("●").size(10).color(pal.warning),
            text(warn_count.to_string())
                .size(11)
                .color(pal.fg_secondary)
                .font(MONO_FONT),
            text("●").size(10).color(pal.success),
            text(healthy_count.to_string())
                .size(11)
                .color(pal.fg_secondary)
                .font(MONO_FONT),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let mut header_col = column![eyebrow, fleet_summary, cta_row]
        .spacing(8)
        .padding(Padding::from(if narrow_sidebar { [12, 10] } else { [14, 14] }));

    if state.vendor.mode == AppMode::Operator || state.server_order.len() > 4 {
        header_col = header_col.push(styled_text_input(
            "搜索客户 / 服务器名 / IP...",
            &state.sidebar_search,
            Message::SidebarSearchChanged,
            false,
            pal,
        ));
    }

    let header = mouse_area(header_col)
        .on_press(Message::StartWindowDrag)
        .on_double_click(Message::TrafficMaximizeClicked);

    let mut list_col = Column::new().spacing(7).padding(Padding::from([4, 10]));

    if state.server_order.is_empty() {
        list_col = list_col.push(
            container(
                column![
                    text("暂无已配对的 SSH 服务器")
                        .size(12.5)
                        .color(pal.fg_secondary),
                    text("点击上方「+ 新建配对服务器」一键生成公私钥并免密接入")
                        .size(11)
                        .color(pal.fg_muted),
                ]
                .spacing(4),
            )
            .padding(14),
        );
    }

    let sq = state.sidebar_search.trim().to_ascii_lowercase();
    let node_matches_sidebar = |alias: &str, cust_name: Option<&str>| -> bool {
        if sq.is_empty() {
            return true;
        }
        if alias.to_ascii_lowercase().contains(&sq) {
            return true;
        }
        if let Some(cn) = cust_name {
            if cn.to_ascii_lowercase().contains(&sq) {
                return true;
            }
        }
        if let Some(n) = state.nodes.get(alias) {
            if n.config.hostname.to_ascii_lowercase().contains(&sq)
                || n.config
                    .comment_note
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .contains(&sq)
            {
                return true;
            }
        }
        false
    };

    if state.vendor.mode == AppMode::Operator && !state.vendor.customers.customers.is_empty() {
        let mut shown: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for cust in &state.vendor.customers.customers {
            let group_aliases: Vec<&String> = state
                .server_order
                .iter()
                .filter(|a| cust.server_aliases.iter().any(|ca| ca == *a))
                .filter(|a| node_matches_sidebar(a, Some(&cust.name)))
                .collect();
            if group_aliases.is_empty() {
                continue;
            }
            list_col = list_col.push(
                row![
                    text(&cust.name).size(11.5).color(pal.primary),
                    tinted_pill(cust.access_mode.label_cn(), pal.fg_secondary, pal),
                    space::horizontal(),
                    text(format!("{} 台", group_aliases.len()))
                        .size(10.5)
                        .color(pal.fg_muted),
                ]
                .spacing(5)
                .align_y(Alignment::Center)
                .padding(Padding::from([4, 2])),
            );
            for alias in group_aliases {
                shown.insert(alias.as_str());
                if let Some(node) = state.nodes.get(alias) {
                    let is_selected = state.selected_alias.as_deref() == Some(alias.as_str());
                    list_col = list_col.push(view_sidebar_node_card(node, is_selected, pal));
                }
            }
        }
        let ungrouped: Vec<&String> = state
            .server_order
            .iter()
            .filter(|a| !shown.contains(a.as_str()))
            .filter(|a| node_matches_sidebar(a, None))
            .collect();
        if !ungrouped.is_empty() {
            list_col = list_col.push(
                text(format!("未分组 / 自有服务器 ({})", ungrouped.len()))
                    .size(11)
                    .color(pal.fg_muted),
            );
            for alias in ungrouped {
                if let Some(node) = state.nodes.get(alias) {
                    let is_selected = state.selected_alias.as_deref() == Some(alias.as_str());
                    list_col = list_col.push(view_sidebar_node_card(node, is_selected, pal));
                }
            }
        }
    } else {
        for alias in &state.server_order {
            if !node_matches_sidebar(alias, None) {
                continue;
            }
            let Some(node) = state.nodes.get(alias) else {
                continue;
            };
            let is_selected = state.selected_alias.as_deref() == Some(alias.as_str());
            list_col = list_col.push(view_sidebar_node_card(node, is_selected, pal));
        }
    }

    let alpha_pct = (state.prefs.glass_alpha * 100.0).round();
    let glass_slider = column![
        row![
            text("液态玻璃透光度").size(11).color(pal.fg_muted),
            space::horizontal(),
            text(format!("{:.0}%", alpha_pct))
                .size(11)
                .color(pal.fg_secondary)
                .font(MONO_FONT),
        ],
        slider(42.0..=98.0, alpha_pct, Message::GlassAlphaSliderChanged).height(14.0),
    ]
    .spacing(3);

    let footer = container(
        column![
            glass_slider,
            row![
                text("关闭窗口退驻托盘").size(11).color(pal.fg_muted),
                space::horizontal(),
                ghost_border_button("彻底退出", Message::QuitAppClicked, pal.destructive, pal),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(8),
    )
    .padding(Padding::from([10, 14]));

    container(
        column![
            header,
            glass_divider(pal),
            scrollable(list_col).height(Length::Fill),
            glass_divider(pal),
            footer,
        ]
        .width(Length::Fixed(layout.sidebar_w))
        .height(Length::Fill),
    )
    .clip(true)
    .style(move |_t| container::Style {
        background: Some(Background::Color(pal.sidebar_bg)),
        border: Border {
            color: pal.border,
            width: 1.0,
            radius: 16.0.into(),
        },
        shadow: pal.card_shadow(),
        ..Default::default()
    })
    .into()
}

fn view_sidebar_node_card<'a>(
    node: &'a NodeViewState,
    selected: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let is_online = node.connection.is_online();
    let is_connecting = matches!(node.connection, ConnectionState::Connecting);

    let (dot_color, status_text) = match &node.connection {
        ConnectionState::Online { rtt_ms, .. } => (
            health_color(node.health.level, pal),
            format!("{}ms", rtt_ms),
        ),
        ConnectionState::Connecting => (pal.warning, "连接中".to_string()),
        ConnectionState::MissingKey { .. } => (pal.destructive, "缺密钥".to_string()),
        ConnectionState::HostKeyChanged { .. } => (pal.destructive, "指纹变更".to_string()),
        ConnectionState::AuthFailed { .. } => (pal.destructive, "认证失败".to_string()),
        ConnectionState::Timeout { .. } => (pal.destructive, "超时".to_string()),
        ConnectionState::Offline { .. } => (pal.destructive, "离线".to_string()),
    };

    let mut top_row = row![
        text("●").size(11).color(dot_color),
        text(&node.config.alias)
            .size(13.5)
            .color(pal.fg)
            .width(Length::Fill)
            .wrapping(text::Wrapping::WordOrGlyph),
        text(status_text)
            .size(11)
            .color(dot_color)
            .font(MONO_FONT)
            .wrapping(text::Wrapping::None),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    // Quick inline delete pill directly on unreachable server cards
    if !is_online && !is_connecting {
        let del_alias = node.config.alias.clone();
        top_row = top_row.push(
            button(
                text("删除")
                    .size(10.5)
                    .color(pal.destructive)
                    .wrapping(text::Wrapping::None),
            )
                .padding([2, 7])
                .on_press(Message::RequestDeleteServer(del_alias))
                .style(move |_t, st| {
                    let bg_a = if matches!(st, button::Status::Hovered) {
                        0.24
                    } else {
                        0.12
                    };
                    button::Style {
                        background: Some(Background::Color(with_alpha(pal.destructive, bg_a))),
                        text_color: pal.destructive,
                        border: Border {
                            color: with_alpha(pal.destructive, 0.45),
                            width: 1.0,
                            radius: 6.0.into(),
                        },
                        ..Default::default()
                    }
                }),
        );
    }

    let addr_line = text(format!(
        "{}@{}:{}",
        node.config.user, node.config.hostname, node.config.port
    ))
    .size(11)
    .color(pal.fg_secondary)
    .font(MONO_FONT)
    .wrapping(text::Wrapping::WordOrGlyph);

    let mut card_col = column![top_row, addr_line].spacing(4);

    if let Some(hint) = route_hint(node) {
        card_col = card_col.push(
            text(hint)
                .size(10.5)
                .color(pal.primary)
                .wrapping(text::Wrapping::WordOrGlyph),
        );
    }

    if let Some(ref note) = node.config.comment_note {
        let short_note: String = note.chars().take(28).collect();
        card_col = card_col.push(text(short_note).size(10.5).color(pal.fg_muted));
    }

    if is_online && node.health.level != HealthLevel::Healthy {
        let hc = health_color(node.health.level, pal);
        let short_h: String = node.health.headline.chars().take(28).collect();
        card_col = card_col.push(
            row![
                text("●").size(9.5).color(hc),
                text(short_h)
                    .size(10.5)
                    .color(hc)
                    .wrapping(text::Wrapping::WordOrGlyph),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        );
    }

    if is_online {
        if let Some(latest) = node.history.latest() {
            let cpu = latest.cpu_total_pct;
            let mem = latest.mem_pct();
            let running_c = node
                .topology
                .containers
                .iter()
                .filter(|c| c.is_running())
                .count();
            let port_c = node.topology.host_ports.len();

            card_col = card_col.push(
                column![
                    row![
                        text(format!("CPU {:>4.1}%", cpu))
                            .size(10.5)
                            .color(pal.data_1)
                            .font(MONO_FONT),
                        space::horizontal(),
                        text(format!("RAM {:>4.1}%", mem))
                            .size(10.5)
                            .color(pal.data_5)
                            .font(MONO_FONT),
                    ],
                    mini_bar(cpu, pal.data_1, pal),
                    mini_bar(mem, pal.data_5, pal),
                ]
                .spacing(3),
            );

            if let Some(gpu) = latest.gpu_avg_util_pct() {
                let vram = latest.gpu_mem_pct().unwrap_or(0.0);
                card_col = card_col.push(
                    column![
                        row![
                            text(format!("GPU {:>4.1}%", gpu))
                                .size(10.5)
                                .color(pal.data_2)
                                .font(MONO_FONT),
                            space::horizontal(),
                            text(format!("显存 {:>4.1}%", vram))
                                .size(10.5)
                                .color(pal.data_5)
                                .font(MONO_FONT),
                        ],
                        mini_bar(gpu, pal.data_2, pal),
                    ]
                    .spacing(3),
                );
            }

            card_col = card_col.push(
                column![
                    row![
                        text(format!("容器 {} 运行", running_c))
                            .size(10.5)
                            .color(pal.fg_secondary),
                        space::horizontal(),
                        text(if node.polling_mode == NodePollingMode::LowFreq {
                            "60s 巡检".to_string()
                        } else {
                            format!("{} 端口", port_c)
                        })
                        .size(10.5)
                        .color(pal.fg_secondary),
                    ],
                ]
                .spacing(3),
            );
        }
    } else if let Some(err) = node.connection.detail_message() {
        let short_err: String = err.chars().take(32).collect();
        card_col = card_col.push(text(short_err).size(10.5).color(pal.destructive));
    }

    let alias_clone = node.config.alias.clone();
    button(card_col.padding(4))
        .width(Length::Fill)
        .on_press(Message::SelectServer(alias_clone))
        .style(move |_theme, status| {
            let bg = if selected {
                pal.card_active_bg
            } else if matches!(status, button::Status::Hovered) {
                pal.card_hover_bg
            } else {
                pal.subtle_row_bg
            };
            let border_color = if selected {
                pal.primary
            } else if matches!(status, button::Status::Hovered) {
                pal.border_specular
            } else {
                pal.border
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: pal.fg,
                border: Border {
                    color: border_color,
                    width: if selected { 1.5 } else { 1.0 },
                    radius: 11.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

fn view_main_workspace(
    state: &MonitorApp,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'_, Message> {
    let mut col = Column::new()
        .spacing(10)
        .width(Length::Fill)
        .height(Length::Fill);

    if let Some(ref toast) = state.toast {
        let accent = if toast.is_error {
            pal.destructive
        } else {
            pal.success
        };
        let mut toast_row = row![
            text(if toast.is_error { "⚠" } else { "✓" })
                .size(13)
                .color(accent),
            text(&toast.message)
                .size(12.5)
                .color(pal.fg)
                .width(Length::Fill)
                .wrapping(text::Wrapping::WordOrGlyph),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if let Some(ref trash_dir) = toast.undo_trash_dir {
            toast_row = toast_row.push(primary_filled_button(
                "撤销移除",
                Message::UndoDeleteServer(trash_dir.clone()),
                pal,
                false,
            ));
        }
        toast_row = toast_row.push(ghost_border_button(
            "关闭",
            Message::DismissToast,
            pal.fg_secondary,
            pal,
        ));
        col = col.push(
            container(toast_row)
                .padding([8, 14])
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(pal.popover_bg)),
                    border: Border {
                        color: with_alpha(accent, 0.55),
                        width: 1.0,
                        radius: 11.0.into(),
                    },
                    shadow: pal.card_shadow(),
                    ..Default::default()
                }),
        );
    }

    let top_header = view_floating_header_bar(state, layout, pal);
    col = col.push(top_header);

    let Some(ref sel_alias) = state.selected_alias else {
        col = col.push(
            container(
                column![
                    text("欢迎使用 PrismDock 棱镜监控")
                        .size(18)
                        .color(pal.fg),
                    text("请从左侧选择一台服务器，或点击「+ 新建配对服务器」自动生成密钥接入")
                        .size(13)
                        .color(pal.fg_secondary),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
            )
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(move |_t| glass_card_style(pal)),
        );
        return col.into();
    };

    let Some(node) = state.nodes.get(sel_alias) else {
        return col.into();
    };

    let show_pro_toolbar =
        state.view_mode == ViewMode::Pro || !node.connection.is_online();
    if show_pro_toolbar && node.connection.is_online() {
        let sub_bar =
            view_segmented_toolbar(node, state.active_tab, &state.search_query, layout, pal);
        col = col.push(sub_bar);
    }

    let show_agent_action = state.vendor.mode == AppMode::Operator
        || state.prefs.show_agent_in_customer_mode
        || state.agent.key_configured
        || !state.agent.key_draft.trim().is_empty()
        || state.agent.open;

    let main_body: Element<'_, Message> = if matches!(node.connection, ConnectionState::Connecting)
    {
        view_connecting_card(node, pal)
    } else if !node.connection.is_online() {
        view_offline_diagnostic(node, state.offline_show_raw_error, pal)
    } else if state.view_mode == ViewMode::Simple {
        view_simple_workspace(
            node,
            &state.timeline_events,
            state.vendor.active_vendor_profile(),
            &state.relay_status,
            layout.main_w < 740.0,
            show_agent_action,
            pal,
        )
    } else {
        match state.active_tab {
            WorkspaceTab::Overview => view_overview_tab(
                node,
                state.history_range,
                &state.timeline_events,
                state.vendor.active_vendor_profile(),
                &state.relay_status,
                &state.search_query,
                show_agent_action,
                layout,
                pal,
            ),
            WorkspaceTab::Containers => {
                view_containers_only_tab(node, &state.search_query, layout, pal)
            }
            WorkspaceTab::Ports => view_ports_only_tab(node, &state.search_query, layout, pal),
        }
    };
    col = col.push(main_body);

    if let Some(ref drawer) = state.log_drawer {
        col = col.push(view_log_drawer(drawer, layout, pal));
    }

    container(col)
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .into()
}

fn view_floating_header_bar(
    state: &MonitorApp,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'_, Message> {
    let selected_node = state
        .selected_alias
        .as_ref()
        .and_then(|a| state.nodes.get(a));

    let mode_toggle_label = if layout.compact_header {
        if pal.is_light { "☀ 亮色" } else { "🌙 暗色" }
    } else if pal.is_light {
        "☀ 亮色模式"
    } else {
        "🌙 暗色模式"
    };

    let abnormal_count = state
        .nodes
        .values()
        .filter(|n| n.health.level != HealthLevel::Healthy)
        .count();
    let has_critical = state
        .nodes
        .values()
        .any(|n| n.health.level == HealthLevel::Critical);
    let alert_btn_label = if abnormal_count > 0 {
        format!("🔔 告警 ({})", abnormal_count)
    } else {
        "🔔 告警".to_string()
    };
    let alert_btn_color = if has_critical {
        pal.destructive
    } else if abnormal_count > 0 {
        pal.warning
    } else {
        pal.fg_secondary
    };

    let vendor_btn_label = if state.vendor.mode == AppMode::Operator {
        "🏢 运维/客户"
    } else if state.vendor.customer_binding.is_some() {
        "🛡 服务商"
    } else {
        "🔗 绑定服务商"
    };

    let view_mode_toggle = container(
        row![
            segmented_pill_item(
                ViewMode::Simple.label_cn(),
                state.view_mode == ViewMode::Simple,
                Message::SetViewMode(ViewMode::Simple),
                pal,
            ),
            segmented_pill_item(
                ViewMode::Pro.label_cn(),
                state.view_mode == ViewMode::Pro,
                Message::SetViewMode(ViewMode::Pro),
                pal,
            ),
        ]
        .spacing(2),
    )
    .padding(2)
    .style(move |_t| container::Style {
        background: Some(Background::Color(pal.subtle_row_bg)),
        border: Border {
            color: pal.border,
            width: 1.0,
            radius: 9.0.into(),
        },
        ..Default::default()
    });

    let show_agent_btn = state.vendor.mode == AppMode::Operator
        || state.prefs.show_agent_in_customer_mode
        || !state.agent.key_draft.trim().is_empty()
        || state.agent.open;

    let mut right_controls = Row::new()
        .spacing(6)
        .align_y(Alignment::Center)
        .push(view_mode_toggle)
        .push(ghost_border_button(
            vendor_btn_label,
            Message::OpenVendorCenterModal,
            if state.vendor.mode == AppMode::Operator {
                pal.primary
            } else {
                pal.fg_secondary
            },
            pal,
        ))
        .push(ghost_border_button(
            alert_btn_label,
            Message::OpenAlertSettingsModal,
            alert_btn_color,
            pal,
        ));

    if show_agent_btn {
        right_controls = right_controls.push(ghost_border_button(
            if state.agent.open { "✦ 收起助手" } else { "✦ 运维助手" },
            Message::ToggleAgentPanel,
            pal.primary,
            pal,
        ));
    }

    right_controls = right_controls.push(ghost_border_button(
        mode_toggle_label,
        Message::ToggleLightDarkClicked,
        pal.fg,
        pal,
    ));

    if let Some(node) = selected_node {
        right_controls = right_controls.push(ghost_border_button(
            "重连",
            Message::ReconnectClicked(node.config.alias.clone()),
            pal.fg_secondary,
            pal,
        ));
        right_controls = right_controls.push(ghost_border_button(
            if state.header_more_open {
                "更多 ▲"
            } else {
                "更多 ▾"
            },
            Message::ToggleHeaderMoreMenu,
            if state.header_more_open {
                pal.primary
            } else {
                pal.fg_secondary
            },
            pal,
        ));
    }

    let header_inner: Element<'_, Message> = if let Some(node) = selected_node {
        let status_col = if node.connection.is_online() {
            pal.success
        } else if matches!(node.connection, ConnectionState::Connecting) {
            pal.warning
        } else {
            pal.destructive
        };
        let customer_prefix = if state.vendor.mode == AppMode::Operator {
            state
                .vendor
                .customers
                .customer_for_alias(&node.config.alias)
                .map(|c| format!("客户: {} ({}) · ", c.name, c.access_mode.label_cn()))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let meta = if node.connection.is_online() && !node.sys_info.os_name.is_empty() {
            let mut m = format!(
                "{}{} · {} ({}) · {} 核 · 运行 {}",
                customer_prefix,
                node.sys_info.hostname,
                node.sys_info.os_name,
                node.sys_info.arch,
                node.sys_info.cpu_cores.max(1),
                format_uptime(node.sys_info.uptime_secs)
            );
            if let Some(hint) = route_hint(node) {
                m.push_str(" · ");
                m.push_str(&hint);
            }
            m
        } else {
            let mut m = format!(
                "{}@{}:{} {}",
                node.config.user,
                node.config.hostname,
                node.config.port,
                node.config.comment_note.as_deref().unwrap_or("")
            );
            if let Some(hint) = route_hint(node) {
                m.push_str(" · ");
                m.push_str(&hint);
            }
            m
        };
        let title_row = row![
            text(&node.config.alias)
                .size(if layout.compact_header { 16.0 } else { 18.0 })
                .color(pal.fg)
                .wrapping(text::Wrapping::WordOrGlyph),
            tinted_pill(node.connection.short_label(), status_col, pal),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let meta_line = text(meta)
            .size(11.5)
            .color(pal.fg_secondary)
            .width(Length::Fill)
            .wrapping(text::Wrapping::WordOrGlyph);

        if layout.compact_header {
            // Stack meta underneath so long OS names never squeeze or clip action buttons.
            let top_bar: Element<'_, Message> = if layout.main_w < 540.0 {
                column![title_row, right_controls.wrap().vertical_spacing(6)]
                    .spacing(6)
                    .width(Length::Fill)
                    .into()
            } else {
                row![title_row, space::horizontal(), right_controls]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .width(Length::Fill)
                    .into()
            };
            column![top_bar, meta_line]
                .spacing(5)
                .width(Length::Fill)
                .into()
        } else {
            let left_info = column![title_row, meta_line]
                .spacing(3)
                .width(Length::Fill);
            row![left_info, right_controls]
                .spacing(12)
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .into()
        }
    } else {
        let title = text("多服务器实时监控中心")
            .size(16)
            .color(pal.fg)
            .width(Length::Fill)
            .wrapping(text::Wrapping::WordOrGlyph);
        if layout.main_w < 520.0 {
            column![title, right_controls.wrap().vertical_spacing(6)]
                .spacing(6)
                .width(Length::Fill)
                .into()
        } else {
            row![title, right_controls]
                .spacing(12)
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .into()
        }
    };

    let mut header_body = Column::new().spacing(8).width(Length::Fill).push(header_inner);
    if state.header_more_open {
        if let Some(node) = selected_node {
            header_body = header_body.push(
                container(
                    row![
                        text(format!("节点 `{}` 管理操作：", node.config.alias))
                            .size(11.5)
                            .color(pal.fg_secondary),
                        space::horizontal(),
                        ghost_border_button(
                            "重新配对密钥",
                            Message::RePairServer(node.config.alias.clone()),
                            pal.primary,
                            pal,
                        ),
                        ghost_border_button(
                            "移除此服务器",
                            Message::RequestDeleteServer(node.config.alias.clone()),
                            pal.destructive,
                            pal,
                        ),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding([6, 10])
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

    let header_card = container(header_body)
        .padding(Padding::from([10, 14]))
        .width(Length::Fill)
        .clip(true)
        .style(move |_t| container::Style {
            background: Some(Background::Color(pal.titlebar_bg)),
            border: Border {
                color: pal.border,
                width: 1.0,
                radius: 14.0.into(),
            },
            shadow: pal.card_shadow(),
            ..Default::default()
        });

    mouse_area(header_card)
        .on_press(Message::StartWindowDrag)
        .on_double_click(Message::TrafficMaximizeClicked)
        .into()
}

fn view_segmented_toolbar<'a>(
    node: &'a NodeViewState,
    active_tab: WorkspaceTab,
    search_query: &'a str,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let running_cnt = node
        .topology
        .containers
        .iter()
        .filter(|c| c.is_running())
        .count();
    let total_cnt = node.topology.containers.len();
    let port_cnt = node.topology.host_ports.len();

    let (tab_overview, tab_containers, tab_ports) = if layout.short_tabs {
        (
            "全景".to_string(),
            format!("容器 ({}/{})", running_cnt, total_cnt),
            format!("端口 ({})", port_cnt),
        )
    } else {
        (
            "全景监控大盘".to_string(),
            format!("容器与运行服务 ({}/{})", running_cnt, total_cnt),
            format!("宿主机端口全景 ({})", port_cnt),
        )
    };

    // Apple / GPUI Kit inset segmented pill track (wraps cleanly if the window is very narrow)
    let seg_track = container(
        row![
            segmented_pill_item(
                tab_overview,
                active_tab == WorkspaceTab::Overview,
                Message::SwitchTab(WorkspaceTab::Overview),
                pal
            ),
            segmented_pill_item(
                tab_containers,
                active_tab == WorkspaceTab::Containers,
                Message::SwitchTab(WorkspaceTab::Containers),
                pal
            ),
            segmented_pill_item(
                tab_ports,
                active_tab == WorkspaceTab::Ports,
                Message::SwitchTab(WorkspaceTab::Ports),
                pal
            ),
        ]
        .spacing(4)
        .wrap()
        .vertical_spacing(4),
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

    let search_input = styled_text_input(
        "筛选容器 / 服务类型 / 端口 / 进程...",
        search_query,
        Message::SearchFilterChanged,
        false,
        pal,
    );

    if layout.stack_toolbar {
        column![seg_track, search_input.width(Length::Fill)]
            .spacing(8)
            .width(Length::Fill)
            .into()
    } else {
        let search_w = (layout.main_w - 490.0).clamp(180.0, 280.0);
        row![seg_track, space::horizontal(), search_input.width(Length::Fixed(search_w))]
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
    }
}

fn view_connecting_card(node: &NodeViewState, pal: GlassPalette) -> Element<'_, Message> {
    let route_suffix = if node.config.shows_route() {
        format!("\n尝试线路 (按优先级): {}", node.config.routes_summary())
    } else {
        String::new()
    };

    let card = container(
        column![
            row![
                text("●").size(16).color(pal.warning),
                text(format!("正在连接 `{}` ...", node.config.alias))
                    .size(16.5)
                    .color(pal.fg),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(format!(
                "连接地址: {}@{}:{}{}",
                node.config.user, node.config.hostname, node.config.port, route_suffix
            ))
            .size(12.5)
            .color(pal.fg_secondary)
            .font(MONO_FONT),
            text("正在建立加密 SSH 连接并获取服务器状态，通常需要几秒钟。")
                .size(12.5)
                .color(pal.fg_muted),
        ]
        .spacing(12)
        .max_width(560.0),
    )
    .padding(24)
    .style(move |_t| glass_card_style(pal));

    container(card)
        .padding(28)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .into()
}

fn view_offline_diagnostic(
    node: &NodeViewState,
    show_raw: bool,
    pal: GlassPalette,
) -> Element<'_, Message> {
    let accent = pal.destructive;
    let friendly = translate_connection_error(&node.connection);

    let route_suffix = if node.config.shows_route() {
        format!(" · 线路: {}", node.config.routes_summary())
    } else {
        String::new()
    };

    let mut steps_col = Column::new().spacing(4);
    for (idx, step) in friendly.next_steps.iter().enumerate() {
        steps_col = steps_col.push(
            text(format!("{}. {}", idx + 1, step))
                .size(12.5)
                .color(pal.fg)
                .wrapping(text::Wrapping::WordOrGlyph),
        );
    }

    let mut actions = Row::new()
        .spacing(8)
        .align_y(Alignment::Center);

    match friendly.action {
        FriendlyErrorAction::RePairServer => {
            actions = actions.push(primary_filled_button(
                "一键重新配对",
                Message::RePairServer(node.config.alias.clone()),
                pal,
                false,
            ));
            actions = actions.push(ghost_border_button(
                "重试连接",
                Message::ReconnectClicked(node.config.alias.clone()),
                pal.fg_secondary,
                pal,
            ));
        }
        FriendlyErrorAction::TrustNewHostKey => {
            if let ConnectionState::HostKeyChanged { host, port, .. } = &node.connection {
                actions = actions.push(primary_filled_button(
                    "确认已重装，信任新指纹并重连",
                    Message::TrustNewHostKey {
                        alias: node.config.alias.clone(),
                        host: host.clone(),
                        port: *port,
                    },
                    pal,
                    false,
                ));
            }
            actions = actions.push(ghost_border_button(
                "重新配对",
                Message::RePairServer(node.config.alias.clone()),
                pal.fg_secondary,
                pal,
            ));
        }
        _ => {
            actions = actions.push(primary_filled_button(
                "立即重试连接",
                Message::ReconnectClicked(node.config.alias.clone()),
                pal,
                false,
            ));
            actions = actions.push(ghost_border_button(
                "重新配对密钥",
                Message::RePairServer(node.config.alias.clone()),
                pal.fg_secondary,
                pal,
            ));
        }
    }

    actions = actions
        .push(ghost_border_button(
            "向服务商一键求助",
            Message::OpenHelpModal {
                alias: node.config.alias.clone(),
                focus_container: None,
                extra_log: Some(friendly.raw_detail.clone()),
            },
            pal.primary,
            pal,
        ))
        .push(ghost_border_button(
            "移除此服务器",
            Message::RequestDeleteServer(node.config.alias.clone()),
            pal.destructive,
            pal,
        ));

    let mut card_col = column![
        row![
            text("●").size(16).color(accent),
            text(format!("{} — {}", node.config.alias, friendly.title))
                .size(16)
                .color(pal.fg)
                .wrapping(text::Wrapping::WordOrGlyph),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        text(format!(
            "连接目标: {}@{}:{}{}",
            node.config.user, node.config.hostname, node.config.port, route_suffix
        ))
        .size(12)
        .color(pal.fg_secondary)
        .font(MONO_FONT),
        container(
            column![
                text("可能原因").size(12).color(accent),
                text(friendly.cause)
                    .size(12.5)
                    .color(pal.fg)
                    .wrapping(text::Wrapping::WordOrGlyph),
                glass_divider(pal),
                text("建议排查步骤").size(12).color(pal.primary),
                steps_col,
            ]
            .spacing(6),
        )
        .padding(14)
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
        actions.wrap().vertical_spacing(6),
        row![
            ghost_border_button(
                if show_raw {
                    "收起原始技术报错 ▲"
                } else {
                    "查看原始技术报错（供运维排查）▼"
                },
                Message::ToggleOfflineRawError,
                pal.fg_muted,
                pal,
            ),
            space::horizontal(),
        ],
    ]
    .spacing(12)
    .max_width(680.0);

    if show_raw {
        card_col = card_col.push(
            container(
                text(friendly.raw_detail)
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

    let card = container(card_col)
        .padding(24)
        .style(move |_t| glass_card_style(pal));

    container(card)
        .padding(28)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .into()
}

fn view_overview_tab<'a>(
    node: &'a NodeViewState,
    range: HistoryRange,
    timeline_events: &'a [TimelineEvent],
    vendor_profile: Option<&'a crate::vendor::VendorProfile>,
    relay_status: &'a RelayTunnelStatus,
    query: &'a str,
    show_agent_action: bool,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let health_banner = view_health_banner(
        &node.config.alias,
        &node.health,
        node.docker.available.then_some(&node.docker),
        show_agent_action,
        pal,
    );
    let range_bar = view_history_range_bar(range, node.chart_samples_for(range).len(), pal);
    let hw_grid = view_hardware_four_grid(node, range, layout, pal);
    let disks_bar = view_disks_strip(node, layout, pal);
    let gpu_sec = view_gpu_section(node, range, layout, pal);
    let services_sec = view_containers_section(node, query, layout, pal);
    let timeline_sec = view_timeline_section(&node.config.alias, timeline_events, pal);
    let ports_sec = view_ports_section(node, query, Some(18), layout, pal);

    let mut content = column![health_banner]
        .spacing(12)
        .padding(Padding::from([2, 4]))
        .width(Length::Fill);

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

    content = content
        .push(range_bar)
        .push(hw_grid)
        .push(disks_bar)
        .push(gpu_sec)
        .push(services_sec)
        .push(timeline_sec)
        .push(ports_sec);

    scrollable(content).height(Length::Fill).into()
}

fn view_history_range_bar<'a>(
    active: HistoryRange,
    point_count: usize,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let pill = |r: HistoryRange| {
        segmented_pill_item(
            r.label(),
            active == r,
            Message::SelectHistoryRange(r),
            pal,
        )
    };
    let track = container(
        row![
            pill(HistoryRange::Min5),
            pill(HistoryRange::Min30),
            pill(HistoryRange::Hours24),
            pill(HistoryRange::Days7),
        ]
        .spacing(3),
    )
    .padding(2)
    .style(move |_t| container::Style {
        background: Some(Background::Color(pal.subtle_row_bg)),
        border: Border {
            color: pal.border,
            width: 1.0,
            radius: 9.0.into(),
        },
        ..Default::default()
    });

    row![
        text("曲线范围").size(12).color(pal.fg_secondary),
        track,
        space::horizontal(),
        text(format!("{} 个数据点", point_count))
            .size(11)
            .color(pal.fg_muted),
    ]
    .spacing(8)
    .padding(Padding::from([0, 6]))
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .into()
}

fn view_containers_only_tab<'a>(
    node: &'a NodeViewState,
    query: &'a str,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'a, Message> {
    scrollable(
        column![view_containers_section(node, query, layout, pal)]
            .spacing(12)
            .padding(Padding::from([2, 4]))
            .width(Length::Fill),
    )
    .height(Length::Fill)
    .into()
}

fn view_ports_only_tab<'a>(
    node: &'a NodeViewState,
    query: &'a str,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'a, Message> {
    scrollable(
        column![view_ports_section(node, query, None, layout, pal)]
            .spacing(12)
            .padding(Padding::from([2, 4]))
            .width(Length::Fill),
    )
    .height(Length::Fill)
    .into()
}

fn view_hardware_four_grid(
    node: &NodeViewState,
    range: HistoryRange,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'_, Message> {
    let latest = node.history.latest();
    let samples = node.chart_samples_for(range);
    let gap_secs = range.gap_threshold_secs();

    let (cpu_val, cpu_sub) = if let Some(s) = latest {
        let cores_preview = if s.cpu_per_core_pct.is_empty() {
            String::new()
        } else {
            let parts: Vec<String> = s
                .cpu_per_core_pct
                .iter()
                .take(8)
                .enumerate()
                .map(|(i, v)| format!("C{}:{:.0}%", i, v))
                .collect();
            format!(" · {}", parts.join(" "))
        };
        (
            format!("{:.1}%", s.cpu_total_pct),
            format!(
                "Load {:.2} / {:.2} / {:.2}{}",
                s.load_1, s.load_5, s.load_15, cores_preview
            ),
        )
    } else {
        ("--%".to_string(), "计算采样差值...".to_string())
    };

    let (mem_val, mem_sub) = if let Some(s) = latest {
        (
            format!(
                "{} / {} ({:.1}%)",
                format_bytes(s.mem_used_bytes),
                format_bytes(s.mem_total_bytes),
                s.mem_pct()
            ),
            format!(
                "可用 {} · 缓存 {} · Swap {}/{} ({:.0}%)",
                format_bytes(s.mem_available_bytes),
                format_bytes(s.mem_cached_bytes),
                format_bytes(s.swap_used_bytes),
                format_bytes(s.swap_total_bytes),
                s.swap_pct()
            ),
        )
    } else {
        ("--".to_string(), "等待采样...".to_string())
    };

    let (net_val, net_sub) = if let Some(s) = latest {
        let if_summary = s
            .net_interfaces
            .iter()
            .take(2)
            .map(|ni| {
                format!(
                    "{} ↓{} ↑{} (总 ↓{} ↑{})",
                    ni.name,
                    format_rate_bps(ni.rx_bps),
                    format_rate_bps(ni.tx_bps),
                    format_bytes(ni.total_rx_bytes),
                    format_bytes(ni.total_tx_bytes)
                )
            })
            .collect::<Vec<_>>()
            .join(" · ");
        (
            format!(
                "↓ {}   ↑ {}",
                format_rate_bps(s.net_rx_bps),
                format_rate_bps(s.net_tx_bps)
            ),
            if if_summary.is_empty() {
                "物理网卡实时上下行速率".to_string()
            } else {
                if_summary
            },
        )
    } else {
        ("↓ 0 B/s  ↑ 0 B/s".to_string(), "等待采样...".to_string())
    };

    let (disk_val, disk_sub) = if let Some(s) = latest {
        (
            format!(
                "读 {}   写 {}",
                format_rate_bps(s.disk_read_bps),
                format_rate_bps(s.disk_write_bps)
            ),
            format!(
                "时间窗口：{} · 共 {} 个数据点",
                range.label(),
                samples.len()
            ),
        )
    } else {
        ("读 0 B/s  写 0 B/s".to_string(), "等待采样...".to_string())
    };

    let c_cpu = chart_card(
        "CPU 处理器占用",
        cpu_val,
        cpu_sub,
        pal.data_1,
        samples,
        ChartKind::Cpu,
        gap_secs,
        layout.stack_card_header,
        pal,
    );
    let c_mem = chart_card(
        "内存与交换区 (RAM)",
        mem_val,
        mem_sub,
        pal.data_5,
        samples,
        ChartKind::Memory,
        gap_secs,
        layout.stack_card_header,
        pal,
    );
    let c_net = chart_card(
        "网络实时带宽 (下行 / 上行)",
        net_val,
        net_sub,
        pal.data_3,
        samples,
        ChartKind::Network,
        gap_secs,
        layout.stack_card_header,
        pal,
    );
    let c_disk = chart_card(
        "磁盘块设备 IO 吞吐 (读 / 写)",
        disk_val,
        disk_sub,
        pal.data_4,
        samples,
        ChartKind::DiskIo,
        gap_secs,
        layout.stack_card_header,
        pal,
    );

    if layout.hw_cols == 1 {
        column![c_cpu, c_mem, c_net, c_disk]
            .spacing(12)
            .width(Length::Fill)
            .into()
    } else {
        column![
            row![c_cpu, c_mem].spacing(12).width(Length::Fill),
            row![c_net, c_disk].spacing(12).width(Length::Fill),
        ]
        .spacing(12)
        .width(Length::Fill)
        .into()
    }
}

fn chart_card<'a>(
    label: impl Into<String>,
    big_value: String,
    subtitle: String,
    accent: Color,
    samples: &'a [HostMetricsSample],
    kind: ChartKind,
    gap_threshold_secs: i64,
    stack_header: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let chart = canvas(MetricAreaChart {
        samples,
        kind,
        gap_threshold_secs,
        ui_font: UI_FONT,
        palette: pal,
    })
    .width(Length::Fill)
    .height(Length::Fixed(106.0));

    let label_el = text(label.into())
        .size(12.5)
        .color(pal.fg_secondary)
        .wrapping(text::Wrapping::WordOrGlyph);
    let val_el = text(big_value)
        .size(if stack_header { 13.0 } else { 14.0 })
        .color(accent)
        .font(MONO_FONT)
        .wrapping(text::Wrapping::WordOrGlyph);

    let header: Element<'a, Message> = if stack_header {
        column![label_el, val_el].spacing(2).width(Length::Fill).into()
    } else {
        row![label_el, space::horizontal(), val_el]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
    };

    container(
        column![
            header,
            text(subtitle)
                .size(10.5)
                .color(pal.fg_muted)
                .wrapping(text::Wrapping::WordOrGlyph),
            chart,
        ]
        .spacing(5),
    )
    .padding(13)
    .width(Length::FillPortion(1))
    .clip(true)
    .style(move |_t| glass_card_style(pal))
    .into()
}

fn view_disks_strip(
    node: &NodeViewState,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'_, Message> {
    let Some(latest) = node.history.latest() else {
        return space::horizontal().into();
    };
    if latest.disks.is_empty() {
        return space::horizontal().into();
    }

    let mut cards: Vec<Element<'_, Message>> = Vec::new();
    let cols = if latest.disks.len() == 1 || layout.hw_cols == 1 {
        1
    } else {
        2
    };
    let card_w = if cols == 2 {
        (layout.main_w - 12.0) * 0.5
    } else {
        layout.main_w
    };
    let stack_disk_head = card_w < 460.0;

    for d in &latest.disks {
        let pct = d.used_pct();
        let bar_color = if pct >= 88.0 {
            pal.destructive
        } else if pct >= 75.0 {
            pal.warning
        } else {
            pal.success
        };
        let left = row![
            text(format!("分区 {}", d.mount_point))
                .size(12)
                .color(pal.fg)
                .font(MONO_FONT)
                .wrapping(text::Wrapping::WordOrGlyph),
            text(format!("({})", d.device))
                .size(11)
                .color(pal.fg_muted)
                .wrapping(text::Wrapping::WordOrGlyph),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let right = text(format!(
            "{} / {} ({:.1}% · 可用 {})",
            format_bytes(d.used_bytes),
            format_bytes(d.total_bytes),
            pct,
            format_bytes(d.avail_bytes)
        ))
        .size(11.5)
        .color(bar_color)
        .font(MONO_FONT)
        .wrapping(text::Wrapping::WordOrGlyph);
        let head: Element<'_, Message> = if stack_disk_head {
            column![left, right].spacing(3).into()
        } else {
            row![left, space::horizontal(), right]
                .spacing(6)
                .align_y(Alignment::Center)
                .into()
        };
        cards.push(
            container(column![head, mini_bar(pct, bar_color, pal)].spacing(5))
                .padding([9, 13])
                .width(Length::FillPortion(1))
                .clip(true)
                .style(move |_t| glass_card_style(pal))
                .into(),
        );
    }

    if cols == 1 {
        Column::with_children(cards)
            .spacing(10)
            .width(Length::Fill)
            .into()
    } else {
        let mut grid = Column::new().spacing(10).width(Length::Fill);
        let mut iter = cards.into_iter();
        while let Some(first) = iter.next() {
            let mut r = Row::new().spacing(12).width(Length::Fill).push(first);
            if let Some(second) = iter.next() {
                r = r.push(second);
            } else {
                r = r.push(space::horizontal().width(Length::FillPortion(1)));
            }
            grid = grid.push(r);
        }
        grid.into()
    }
}

fn view_gpu_section(
    node: &NodeViewState,
    range: HistoryRange,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'_, Message> {
    let Some(latest) = node.history.latest() else {
        return space::horizontal().into();
    };
    if latest.gpus.is_empty() {
        return space::horizontal().into();
    }

    let vendor = latest.gpus[0].vendor;
    let subtitle = if vendor == "NVIDIA" {
        "nvidia-smi 无侵入采样 · 进程自动关联容器"
    } else {
        "amdgpu sysfs 无侵入采样"
    };
    let head = column![
        row![
            text("GPU 加速卡").size(15).color(pal.fg),
            tinted_pill(
                format!("{} × {}", vendor, latest.gpus.len()),
                pal.data_2,
                pal
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .wrap()
        .vertical_spacing(4),
        text(subtitle)
            .size(11)
            .color(pal.fg_muted)
            .wrapping(text::Wrapping::WordOrGlyph),
    ]
    .spacing(3);
    let mut sec_col = column![head].spacing(10);

    let opt_fmt = |v: Option<f32>, unit: &str| -> Option<String> {
        v.map(|x| format!("{:.0}{}", x, unit))
    };

    let mut cards: Vec<Element<'_, Message>> = Vec::new();
    for (pos, g) in latest.gpus.iter().enumerate() {
        let big = g
            .util_pct
            .map(|v| format!("{:.0}%", v))
            .unwrap_or_else(|| "N/A".to_string());
        let mut parts = vec![format!(
            "显存 {} / {} ({:.1}%)",
            format_bytes(g.mem_used_bytes),
            format_bytes(g.mem_total_bytes),
            g.mem_pct()
        )];
        if let Some(t) = opt_fmt(g.temp_c, "°C") {
            parts.push(t);
        }
        if let Some(mu) = opt_fmt(g.mem_util_pct, "%") {
            parts.push(format!("显存带宽 {}", mu));
        }
        match (g.power_w, g.power_limit_w) {
            (Some(p), Some(l)) => parts.push(format!("{:.0} / {:.0} W", p, l)),
            (Some(p), None) => parts.push(format!("{:.0} W", p)),
            _ => {}
        }
        if let Some(f) = opt_fmt(g.fan_pct, "%") {
            parts.push(format!("风扇 {}", f));
        }
        cards.push(chart_card(
            format!("GPU{} · {}", g.index, g.name),
            big,
            parts.join(" · "),
            pal.data_2,
            &node.live_samples,
            ChartKind::Gpu(pos),
            range.gap_threshold_secs(),
            layout.stack_card_header,
            pal,
        ));
    }

    let mut grid = column![].spacing(12);
    if layout.hw_cols == 1 {
        for card in cards {
            grid = grid.push(card);
        }
    } else {
        let mut iter = cards.into_iter();
        while let Some(first) = iter.next() {
            let second: Element<'_, Message> = iter
                .next()
                .unwrap_or_else(|| space::horizontal().width(Length::FillPortion(1)).into());
            grid = grid.push(row![first, second].spacing(12).width(Length::Fill));
        }
    }
    sec_col = sec_col.push(grid);

    if !latest.gpu_processes.is_empty() {
        let container_name = |cid: &str| -> Option<&str> {
            node.docker
                .containers
                .iter()
                .find(|c| c.id == cid)
                .map(|c| c.name.as_str())
        };
        let header = row![
            text("GPU").size(11).color(pal.fg_muted).width(Length::Fixed(52.0)),
            text("PID").size(11).color(pal.fg_muted).width(Length::Fixed(72.0)),
            text("进程").size(11).color(pal.fg_muted).width(Length::FillPortion(3)),
            text("所属容器").size(11).color(pal.fg_muted).width(Length::FillPortion(2)),
            text("显存").size(11).color(pal.fg_muted).width(Length::Fixed(90.0)),
        ]
        .spacing(8);
        let mut table = column![
            row![
                text("GPU 计算进程").size(13).color(pal.data_2),
                tinted_pill(
                    format!("{} 个进程", latest.gpu_processes.len()),
                    pal.data_2,
                    pal
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            header,
        ]
        .spacing(6);
        for p in latest.gpu_processes.iter().take(16) {
            let owner = match p.container_id.as_deref() {
                Some(cid) => container_name(cid)
                    .map(|n| n.trim_start_matches('/').to_string())
                    .unwrap_or_else(|| format!("容器 {}", &cid[..12.min(cid.len())])),
                None => "宿主机".to_string(),
            };
            let owner_color = if p.container_id.is_some() {
                pal.primary
            } else {
                pal.fg_secondary
            };
            table = table.push(
                row![
                    text(
                        p.gpu_index
                            .map(|i| format!("GPU{}", i))
                            .unwrap_or_else(|| "-".to_string())
                    )
                    .size(11.5)
                    .color(pal.data_2)
                    .font(MONO_FONT)
                    .width(Length::Fixed(52.0)),
                    text(p.pid.to_string())
                        .size(11.5)
                        .color(pal.fg_secondary)
                        .font(MONO_FONT)
                        .width(Length::Fixed(72.0)),
                    text(p.process_name.clone())
                        .size(11.5)
                        .color(pal.fg)
                        .font(MONO_FONT)
                        .width(Length::FillPortion(3)),
                    text(owner)
                        .size(11.5)
                        .color(owner_color)
                        .width(Length::FillPortion(2)),
                    text(
                        p.used_mem_bytes
                            .map(format_bytes)
                            .unwrap_or_else(|| "N/A".to_string())
                    )
                    .size(11.5)
                    .color(pal.data_5)
                    .font(MONO_FONT)
                    .width(Length::Fixed(90.0)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        sec_col = sec_col.push(
            container(table)
                .padding(13)
                .width(Length::Fill)
                .style(move |_t| glass_card_style(pal)),
        );
    }

    sec_col.into()
}

fn view_containers_section<'a>(
    node: &'a NodeViewState,
    query: &'a str,
    _layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let q = query.trim().to_ascii_lowercase();
    let docker_ver = node
        .docker
        .version
        .as_deref()
        .map(|v| format!("Docker v{}", v))
        .unwrap_or_else(|| "Docker Engine".to_string());

    let head = column![
        row![
            text("容器编排与实时运行服务").size(15).color(pal.fg),
            tinted_pill(docker_ver, pal.primary, pal),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .wrap()
        .vertical_spacing(4),
        text("自动融合 Compose 编排、容器主进程与 Host/映射/内网端口")
            .size(11)
            .color(pal.fg_muted)
            .wrapping(text::Wrapping::WordOrGlyph),
    ]
    .spacing(3);
    let mut sec_col = column![head].spacing(10);

    if !node.docker.available {
        let msg = node
            .docker
            .error
            .as_deref()
            .unwrap_or("正在通过 SSH direct-streamlocal 隧道接入远端 /var/run/docker.sock ...");
        sec_col = sec_col.push(
            container(text(msg).size(12.5).color(pal.warning))
                .padding(14)
                .width(Length::Fill)
                .style(move |_t| glass_card_style(pal)),
        );
        return sec_col.into();
    }

    let mut compose_groups: BTreeMap<String, Vec<&ContainerServiceInfo>> = BTreeMap::new();
    let mut standalone: Vec<&ContainerServiceInfo> = Vec::new();

    for c in &node.topology.containers {
        if !q.is_empty() && !matches_container_query(c, &q) {
            continue;
        }
        if let Some(ref proj) = c.compose_project {
            compose_groups.entry(proj.clone()).or_default().push(c);
        } else {
            standalone.push(c);
        }
    }

    if compose_groups.is_empty() && standalone.is_empty() {
        sec_col = sec_col.push(
            container(
                text("没有匹配当前筛选关键字的容器或服务")
                    .size(12.5)
                    .color(pal.fg_secondary),
            )
            .padding(14)
            .width(Length::Fill)
            .style(move |_t| glass_card_style(pal)),
        );
        return sec_col.into();
    }

    for (project, group_items) in compose_groups {
        let running_in_group = group_items.iter().filter(|c| c.is_running()).count();
        let group_color = if running_in_group == group_items.len() {
            pal.success
        } else if running_in_group == 0 {
            pal.destructive
        } else {
            pal.warning
        };
        let mut group_col = column![row![
            text(format!("Compose 项目组: {}", project))
                .size(13)
                .color(pal.primary),
            tinted_pill(
                format!("{} / {} 运行中", running_in_group, group_items.len()),
                group_color,
                pal
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)]
        .spacing(7);

        for c in group_items {
            group_col = group_col.push(view_single_container_row(&node.config.alias, c, pal));
        }

        sec_col = sec_col.push(
            container(group_col)
                .padding(13)
                .width(Length::Fill)
                .style(move |_t| glass_card_style(pal)),
        );
    }

    if !standalone.is_empty() {
        let mut stand_col = column![row![
            text("独立容器服务 (Standalone)")
                .size(13)
                .color(pal.data_5),
            tinted_pill(format!("{} 个容器", standalone.len()), pal.data_5, pal),
        ]
        .spacing(8)
        .align_y(Alignment::Center)]
        .spacing(7);

        for c in standalone {
            stand_col = stand_col.push(view_single_container_row(&node.config.alias, c, pal));
        }

        sec_col = sec_col.push(
            container(stand_col)
                .padding(13)
                .width(Length::Fill)
                .style(move |_t| glass_card_style(pal)),
        );
    }

    sec_col.into()
}

fn view_single_container_row<'a>(
    alias: &'a str,
    c: &'a ContainerServiceInfo,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let state_color = if c.is_running() {
        pal.success
    } else if c.state == "restarting" {
        pal.warning
    } else {
        pal.destructive
    };

    let mut left_badges = Row::new()
        .spacing(6)
        .align_y(Alignment::Center)
        .push(text("●").size(11).color(state_color))
        .push(
            text(&c.name)
                .size(13.5)
                .color(pal.fg)
                .font(MONO_FONT)
                .wrapping(text::Wrapping::WordOrGlyph),
        )
        .push(tinted_pill(&c.service_role, pal.primary, pal));

    if c.network_mode == "host" {
        left_badges = left_badges.push(tinted_pill("Host直通网络", pal.warning, pal));
    }
    if let Some(ref h) = c.health {
        let hc = match h.as_str() {
            "healthy" => pal.success,
            "starting" => pal.warning,
            _ => pal.destructive,
        };
        left_badges = left_badges.push(tinted_pill(format!("健康: {}", h), hc, pal));
    }

    let header_row = row![
        container(left_badges.wrap().vertical_spacing(4)).width(Length::Fill),
        ghost_border_button(
            "实时日志",
            Message::OpenContainerLogs {
                alias: alias.to_string(),
                container_id: c.id.clone(),
                container_name: c.name.clone(),
            },
            pal.primary,
            pal,
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let metrics_line = text(format!(
        "CPU {:>5.1}%  ·  MEM {}/{} ({:.1}%)  ·  NET ↓{} ↑{}  ·  IO 读{} 写{}",
        c.cpu_pct,
        format_bytes(c.mem_usage_bytes),
        format_bytes(c.mem_limit_bytes),
        c.mem_pct,
        format_bytes(c.net_rx_bytes),
        format_bytes(c.net_tx_bytes),
        format_bytes(c.blk_read_bytes),
        format_bytes(c.blk_write_bytes)
    ))
    .size(11)
    .color(pal.fg)
    .font(MONO_FONT)
    .wrapping(text::Wrapping::WordOrGlyph);

    let proc_preview: String = c.main_process.chars().take(68).collect();
    let meta_row = text(format!(
        "ID: {} · 镜像: {} · 主进程: {} · {}",
        c.short_id, c.image, proc_preview, c.status_text
    ))
    .size(11)
    .color(pal.fg_secondary)
    .font(MONO_FONT)
    .wrapping(text::Wrapping::WordOrGlyph);

    let ports_row: Element<'a, Message> = if c.ports.is_empty() {
        text("无监听/暴露端口 (纯内部 Worker 或主动外连进程)")
            .size(10.5)
            .color(pal.fg_muted)
            .wrapping(text::Wrapping::WordOrGlyph)
            .into()
    } else {
        let mut prow = Row::new().spacing(6).align_y(Alignment::Center);
        prow = prow.push(
            text("关联端口:")
                .size(11)
                .color(pal.fg_muted)
                .wrapping(text::Wrapping::None),
        );
        for p in c.ports.iter().take(9) {
            let p_color = exposure_color(p.exposure, pal);
            prow = prow.push(tinted_pill(
                format!("{} {}", p.exposure.badge_text(), p.display_mapping()),
                p_color,
                pal,
            ));
        }
        if c.ports.len() > 9 {
            prow = prow.push(
                text(format!("+{} 个端口", c.ports.len() - 9))
                    .size(10.5)
                    .color(pal.fg_muted),
            );
        }
        prow.wrap().vertical_spacing(4).into()
    };

    container(column![header_row, metrics_line, meta_row, ports_row].spacing(5))
        .padding([9, 12])
        .width(Length::Fill)
        .clip(true)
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

fn view_ports_section<'a>(
    node: &'a NodeViewState,
    query: &'a str,
    limit: Option<usize>,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let q = query.trim().to_ascii_lowercase();
    let filtered: Vec<&PortBindingInfo> = node
        .topology
        .host_ports
        .iter()
        .filter(|p| q.is_empty() || matches_port_query(p, &q))
        .collect();

    let pub_cnt = node
        .topology
        .host_ports
        .iter()
        .filter(|p| {
            matches!(
                p.exposure,
                PortExposureKind::Public | PortExposureKind::HostNetworkPublic
            )
        })
        .count();
    let loop_cnt = node
        .topology
        .host_ports
        .iter()
        .filter(|p| p.exposure == PortExposureKind::Loopback)
        .count();
    let native_cnt = node.topology.native_services.len();

    let header = row![
        text("宿主机监听端口与服务归属全景 (ss + cgroup + Docker 融合)")
            .size(15)
            .color(pal.fg)
            .wrapping(text::Wrapping::WordOrGlyph),
        tinted_pill(
            format!("外部可达 {}", pub_cnt),
            if pub_cnt > 0 { pal.warning } else { pal.fg_secondary },
            pal,
        ),
        tinted_pill(format!("本机回环 {}", loop_cnt), pal.data_1, pal),
        tinted_pill(format!("宿主机原生 {}", native_cnt), pal.data_5, pal),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .wrap()
    .vertical_spacing(6);

    let tbl_header: Element<'a, Message> = if layout.compact_ports {
        space::horizontal().height(Length::Fixed(0.0)).into()
    } else {
        container(
            row![
                text("协议")
                    .size(11)
                    .color(pal.fg_muted)
                    .width(Length::FillPortion(1)),
                text("监听地址:端口")
                    .size(11)
                    .color(pal.fg_muted)
                    .width(Length::FillPortion(3)),
                text("暴露范围")
                    .size(11)
                    .color(pal.fg_muted)
                    .width(Length::FillPortion(2)),
                text("归属载体 (容器 / 宿主机)")
                    .size(11)
                    .color(pal.fg_muted)
                    .width(Length::FillPortion(4)),
                text("监听进程 (PID)")
                    .size(11)
                    .color(pal.fg_muted)
                    .width(Length::FillPortion(3)),
                text("识别运行服务")
                    .size(11)
                    .color(pal.fg_muted)
                    .width(Length::FillPortion(3)),
            ]
            .spacing(8),
        )
        .padding([5, 10])
        .width(Length::Fill)
        .into()
    };

    let mut rows_col = Column::new().spacing(4);
    let max_show = limit.unwrap_or(filtered.len());

    for p in filtered.iter().take(max_show) {
        let exp_col = exposure_color(p.exposure, pal);
        let owner_text = match &p.owner_container_name {
            Some(cname) => format!("容器: {}", cname),
            None => match &p.cgroup_hint {
                Some(unit) => format!("宿主机 ({})", unit),
                None => "宿主机原生进程".to_string(),
            },
        };
        let owner_col = if p.owner_container_name.is_some() {
            pal.primary
        } else {
            pal.data_5
        };
        let proc_str = match p.pid {
            Some(pid) => format!("{} ({})", p.process_name, pid),
            None => p.process_name.clone(),
        };

        let row_body: Element<'a, Message> = if layout.compact_ports {
            column![
                row![
                    text(&p.protocol)
                        .size(11)
                        .color(pal.fg_secondary)
                        .font(MONO_FONT)
                        .wrapping(text::Wrapping::None),
                    text(format!("{}:{}", p.bind_addr, p.host_port.unwrap_or(0)))
                        .size(12)
                        .color(pal.fg)
                        .font(MONO_FONT)
                        .wrapping(text::Wrapping::WordOrGlyph),
                    tinted_pill(p.exposure.badge_text(), exp_col, pal),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .wrap()
                .vertical_spacing(4),
                text(format!("{} · {} · {}", owner_text, proc_str, p.service_hint))
                    .size(11)
                    .color(owner_col)
                    .font(MONO_FONT)
                    .wrapping(text::Wrapping::WordOrGlyph),
            ]
            .spacing(4)
            .width(Length::Fill)
            .into()
        } else {
            row![
                text(&p.protocol)
                    .size(11.5)
                    .color(pal.fg_secondary)
                    .font(MONO_FONT)
                    .width(Length::FillPortion(1))
                    .wrapping(text::Wrapping::WordOrGlyph),
                text(format!("{}:{}", p.bind_addr, p.host_port.unwrap_or(0)))
                    .size(12)
                    .color(pal.fg)
                    .font(MONO_FONT)
                    .width(Length::FillPortion(3))
                    .wrapping(text::Wrapping::WordOrGlyph),
                container(tinted_pill(p.exposure.badge_text(), exp_col, pal))
                    .width(Length::FillPortion(2)),
                text(owner_text)
                    .size(11.5)
                    .color(owner_col)
                    .font(MONO_FONT)
                    .width(Length::FillPortion(4))
                    .wrapping(text::Wrapping::WordOrGlyph),
                text(proc_str)
                    .size(11.5)
                    .color(pal.fg_secondary)
                    .font(MONO_FONT)
                    .width(Length::FillPortion(3))
                    .wrapping(text::Wrapping::WordOrGlyph),
                text(&p.service_hint)
                    .size(11.5)
                    .color(pal.fg)
                    .width(Length::FillPortion(3))
                    .wrapping(text::Wrapping::WordOrGlyph),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
        };

        rows_col = rows_col.push(
            container(row_body)
                .padding([6, 10])
                .width(Length::Fill)
                .clip(true)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(pal.subtle_row_bg)),
                    border: Border {
                        color: pal.border,
                        width: 0.5,
                        radius: 6.0.into(),
                    },
                    ..Default::default()
                }),
        );
    }

    if filtered.len() > max_show {
        rows_col = rows_col.push(
            button(
                text(format!("展开查看全部 {} 条监听端口记录 ->", filtered.len()))
                    .size(11.5)
                    .color(pal.primary),
            )
            .on_press(Message::SwitchTab(WorkspaceTab::Ports))
            .style(move |_t, _s| button::Style {
                background: None,
                text_color: pal.primary,
                ..Default::default()
            }),
        );
    }

    column![
        header,
        container(column![tbl_header, rows_col].spacing(4))
            .padding(10)
            .width(Length::Fill)
            .style(move |_t| glass_card_style(pal))
    ]
    .spacing(10)
    .into()
}

fn view_log_drawer(
    drawer: &ActiveLogDrawer,
    layout: LayoutMetrics,
    pal: GlassPalette,
) -> Element<'_, Message> {
    let fq = drawer.filter_query.trim().to_ascii_lowercase();
    let pause_label = if drawer.paused {
        "已暂停 (点击恢复)"
    } else {
        "暂停滚动"
    };

    let title_part = row![
        text(format!(
            "容器实时日志流 — {} / {}",
            drawer.alias, drawer.container_name
        ))
        .size(13)
        .color(pal.primary)
        .wrapping(text::Wrapping::WordOrGlyph),
        tinted_pill(format!("{} 行", drawer.lines.len()), pal.success, pal),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let filter_input = styled_text_input(
        "过滤日志关键字...",
        &drawer.filter_query,
        Message::LogFilterChanged,
        false,
        pal,
    );
    let action_btns = row![
        ghost_border_button(
            pause_label,
            Message::TogglePauseLogs,
            if drawer.paused {
                pal.warning
            } else {
                pal.primary
            },
            pal
        ),
        ghost_border_button("清空", Message::ClearLogsView, pal.fg_secondary, pal),
        ghost_border_button("关闭日志流", Message::CloseContainerLogs, pal.destructive, pal),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .wrap()
    .vertical_spacing(4);

    let toolbar: Element<'_, Message> = if layout.stack_toolbar {
        column![
            title_part,
            row![filter_input.width(Length::Fill), action_btns]
                .spacing(8)
                .align_y(Alignment::Center),
        ]
        .spacing(6)
        .width(Length::Fill)
        .into()
    } else {
        row![
            container(title_part).width(Length::Fill),
            filter_input.width(Length::Fixed(190.0)),
            action_btns,
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
    };

    let mut log_col = Column::new().spacing(2).padding([6, 10]);
    if let Some(ref err) = drawer.status_error {
        log_col = log_col.push(text(err).size(11.5).color(pal.destructive).font(MONO_FONT));
    }

    let matching: Vec<&LogEntry> = drawer
        .lines
        .iter()
        .filter(|l| fq.is_empty() || l.text.to_ascii_lowercase().contains(&fq))
        .collect();
    let start = matching.len().saturating_sub(300);
    for entry in &matching[start..] {
        let line_color = if entry.is_stderr {
            pal.destructive
        } else {
            pal.fg
        };
        let prefix = if entry.timestamp.is_empty() {
            String::new()
        } else {
            format!("[{}] ", entry.timestamp)
        };
        log_col = log_col.push(
            row![
                text(prefix).size(11).color(pal.fg_muted).font(MONO_FONT),
                text(&entry.text)
                    .size(11)
                    .color(line_color)
                    .font(MONO_FONT),
            ]
            .spacing(2),
        );
    }

    container(
        column![
            toolbar,
            glass_divider(pal),
            scrollable(log_col)
                .height(Length::Fixed(195.0))
                .width(Length::Fill),
        ]
        .spacing(6),
    )
    .padding([10, 14])
    .width(Length::Fill)
    .clip(true)
    .style(move |_t| container::Style {
        background: Some(Background::Color(pal.code_bg)),
        border: Border {
            color: pal.primary,
            width: 1.0,
            radius: 13.0.into(),
        },
        shadow: pal.card_shadow(),
        ..Default::default()
    })
    .into()
}

// ── Modal / Popover Overlays (GPUI Kit Dialogs & Theme Palette) ──

fn view_overlay_layer<'a>(
    state: &'a MonitorApp,
    overlay: &'a ActiveOverlay,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let dialog_card: Element<'a, Message> = match overlay {
        ActiveOverlay::AddServer(form) => view_add_server_dialog(
            form,
            state.vendor.active_vendor_profile(),
            pal,
        ),
        ActiveOverlay::ConfirmDelete {
            alias,
            plan,
            node_is_online,
            remove_remote_key,
            is_deleting,
        } => view_delete_confirm_dialog(
            alias,
            plan,
            *node_is_online,
            *remove_remote_key,
            *is_deleting,
            pal,
        ),
        ActiveOverlay::AlertSettings(form) => view_alert_settings_dialog(form, pal),
        ActiveOverlay::VendorCenter(form) => view_vendor_center_dialog(
            form,
            &state.vendor,
            &state.server_order,
            state.prefs.show_agent_in_customer_mode,
            pal,
        ),
        ActiveOverlay::RemoteAssistAudit { alias, view } => {
            view_assist_audit_dialog(Some(alias.as_str()), view.as_ref(), pal)
        }
        ActiveOverlay::QuickFix(modal) => view_quick_fix_modal(modal, pal),
        ActiveOverlay::Help(modal) => {
            view_help_modal(modal, state.vendor.active_vendor_profile(), pal)
        }
    };

    let trap_clicks = mouse_area(dialog_card).on_press(Message::NoOp);

    let scrim = container(trap_clicks)
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .style(move |_t| container::Style {
            background: Some(Background::Color(pal.modal_scrim)),
            ..Default::default()
        });

    mouse_area(scrim).on_press(Message::CloseOverlay).into()
}

fn view_add_server_dialog<'a>(
    form: &'a AddServerModalState,
    vendor_profile: Option<&'a crate::vendor::VendorProfile>,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let key_preview = preview_generated_key_path(&form.alias);
    let modal_title = if form.re_pair_mode {
        format!("重新配对服务器 `{}` · 更新免密密钥", form.alias)
    } else {
        "添加服务器 · 自动生成免密密钥并接入监控".to_string()
    };

    let mut form_col = Column::new().spacing(10).width(Length::Fill);

    form_col = form_col.push(
        row![
            ghost_border_button(
                if form.show_guide {
                    "收起新手准备清单与云厂商指引 ▲"
                } else {
                    "📖 首次连接？查看准备清单与阿里云/腾讯云/AWS 安全组指引 ▼"
                },
                Message::AddFormToggleGuide,
                pal.primary,
                pal,
            ),
            space::horizontal(),
        ]
        .align_y(Alignment::Center),
    );

    if form.show_guide {
        let guide_tabs = row![
            segmented_pill_item(
                CloudGuideTab::Checklist.label(),
                form.guide_tab == CloudGuideTab::Checklist,
                Message::AddFormGuideTabChanged(CloudGuideTab::Checklist),
                pal,
            ),
            segmented_pill_item(
                CloudGuideTab::Aliyun.label(),
                form.guide_tab == CloudGuideTab::Aliyun,
                Message::AddFormGuideTabChanged(CloudGuideTab::Aliyun),
                pal,
            ),
            segmented_pill_item(
                CloudGuideTab::Tencent.label(),
                form.guide_tab == CloudGuideTab::Tencent,
                Message::AddFormGuideTabChanged(CloudGuideTab::Tencent),
                pal,
            ),
            segmented_pill_item(
                CloudGuideTab::Huawei.label(),
                form.guide_tab == CloudGuideTab::Huawei,
                Message::AddFormGuideTabChanged(CloudGuideTab::Huawei),
                pal,
            ),
            segmented_pill_item(
                CloudGuideTab::Aws.label(),
                form.guide_tab == CloudGuideTab::Aws,
                Message::AddFormGuideTabChanged(CloudGuideTab::Aws),
                pal,
            ),
        ]
        .spacing(4)
        .wrap()
        .vertical_spacing(4);

        let mut lines_col = Column::new().spacing(4);
        for line in form.guide_tab.lines() {
            lines_col = lines_col.push(
                text(*line)
                    .size(11.5)
                    .color(pal.fg)
                    .wrapping(text::Wrapping::WordOrGlyph),
            );
        }
        form_col = form_col.push(
            container(column![guide_tabs, glass_divider(pal), lines_col].spacing(8))
                .padding(11)
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(pal.subtle_row_bg)),
                    border: Border {
                        color: with_alpha(pal.primary, 0.35),
                        width: 1.0,
                        radius: 9.0.into(),
                    },
                    ..Default::default()
                }),
        );
    }

    form_col = form_col.push(labeled_field(
        "服务器 IP 或域名 *（可直接粘贴 root@IP:端口 或 ssh 命令，自动拆分）",
        styled_text_input(
            "例如 47.122.105.145 或 root@203.0.113.88:2222",
            &form.hostname,
            Message::AddFormHostnameChanged,
            false,
            pal,
        ),
        pal,
    ));

    if let Some(ref hint) = form.smart_parse_hint {
        form_col = form_col.push(text(hint).size(11).color(pal.success));
    }

    form_col = form_col.push(
        row![
            labeled_field(
                "SSH 端口",
                styled_text_input("22", &form.port, Message::AddFormPortChanged, false, pal),
                pal,
            )
            .width(Length::FillPortion(1)),
            labeled_field(
                "登录用户名（常见 root / ubuntu / ec2-user）",
                styled_text_input("root", &form.user, Message::AddFormUserChanged, false, pal),
                pal,
            )
            .width(Length::FillPortion(2)),
        ]
        .spacing(12),
    );

    let auth_switch = container(
        row![
            segmented_pill_item(
                "方式一：账号密码配对（推荐）",
                form.auth_tab == AddAuthTab::Password,
                Message::AddFormAuthTabChanged(AddAuthTab::Password),
                pal,
            ),
            segmented_pill_item(
                "方式二：已有密钥文件 (.pem / 私钥)",
                form.auth_tab == AddAuthTab::PrivateKey,
                Message::AddFormAuthTabChanged(AddAuthTab::PrivateKey),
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
            radius: 9.0.into(),
        },
        ..Default::default()
    });
    form_col = form_col.push(auth_switch);

    match form.auth_tab {
        AddAuthTab::Password => {
            form_col = form_col.push(labeled_field(
                "一次性登录密码 *（支持密码与 keyboard-interactive，仅驻留内存用完即焚）",
                styled_text_input(
                    "输入服务器 SSH 登录密码...",
                    &form.password,
                    Message::AddFormPasswordChanged,
                    true,
                    pal,
                ),
                pal,
            ));
        }
        AddAuthTab::PrivateKey => {
            form_col = form_col.push(labeled_field(
                "已有 .pem / OpenSSH 私钥文件路径 *（原文件不会被改动，配对后会生成独立免密密钥）",
                styled_text_input(
                    "例如 ~/Downloads/my-server.pem 或 C:\\Users\\...\\key.pem",
                    &form.pem_key_path,
                    Message::AddFormPemPathChanged,
                    false,
                    pal,
                ),
                pal,
            ));
            form_col = form_col.push(labeled_field(
                "私钥保护口令（如果 .pem 未设置口令，留空即可）",
                styled_text_input(
                    "选填：私钥加密口令...",
                    &form.pem_passphrase,
                    Message::AddFormPemPassphraseChanged,
                    true,
                    pal,
                ),
                pal,
            ));
        }
    }

    form_col = form_col.push(
        row![
            labeled_field(
                if form.re_pair_mode {
                    "节点别名（重新配对原节点）"
                } else {
                    "节点别名 (Host Alias) *"
                },
                styled_text_input(
                    "例如 server-200",
                    &form.alias,
                    Message::AddFormAliasChanged,
                    false,
                    pal,
                ),
                pal,
            )
            .width(Length::FillPortion(1)),
            labeled_field(
                "备注说明 (选填)",
                styled_text_input(
                    "例如 生产业务节点",
                    &form.comment_note,
                    Message::AddFormNoteChanged,
                    false,
                    pal,
                ),
                pal,
            )
            .width(Length::FillPortion(1)),
        ]
        .spacing(12),
    );

    form_col = form_col.push(
        container(
            row![
                text("将自动生成专属免密密钥:").size(11.5).color(pal.fg_muted),
                text(key_preview)
                    .size(11.5)
                    .color(pal.primary)
                    .font(MONO_FONT),
                space::horizontal(),
                tinted_pill("Ed25519 · 0600", pal.success, pal),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([8, 12])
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

    if let Some(vp) = vendor_profile {
        form_col = form_col.push(
            container(
                row![
                    ghost_border_button(
                        if form.install_vendor_assist {
                            format!(
                                "✓ 允许服务商「{}」远程协助（可随时一键关闭）",
                                vp.vendor_name
                            )
                        } else {
                            format!("○ 允许服务商「{}」远程协助（本次不授权）", vp.vendor_name)
                        },
                        Message::AddFormToggleVendorAssist,
                        if form.install_vendor_assist {
                            pal.success
                        } else {
                            pal.fg_secondary
                        },
                        pal,
                    ),
                ]
                .align_y(Alignment::Center),
            )
            .width(Length::Fill),
        );
    }

    if let Some(ref err) = form.error_text {
        let friendly = translate_provision_error(err);
        let mut err_col = column![
            text(format!("⚠ {}", friendly.title))
                .size(13)
                .color(pal.destructive)
                .wrapping(text::Wrapping::WordOrGlyph),
            text(friendly.cause)
                .size(11.5)
                .color(pal.fg)
                .wrapping(text::Wrapping::WordOrGlyph),
        ]
        .spacing(4);

        for (i, step) in friendly.next_steps.iter().enumerate() {
            err_col = err_col.push(
                text(format!("{}. {}", i + 1, step))
                    .size(11.5)
                    .color(pal.fg_secondary)
                    .wrapping(text::Wrapping::WordOrGlyph),
            );
        }

        let mut err_actions = Row::new().spacing(8).align_y(Alignment::Center);
        match friendly.action {
            FriendlyErrorAction::SwitchToPemKey => {
                err_actions = err_actions.push(ghost_border_button(
                    "改用 .pem 密钥文件登录",
                    Message::AddFormAuthTabChanged(AddAuthTab::PrivateKey),
                    pal.primary,
                    pal,
                ));
            }
            FriendlyErrorAction::OpenCloudGuide => {
                err_actions = err_actions.push(ghost_border_button(
                    "查看云厂商安全组设置指引",
                    Message::AddFormGuideTabChanged(CloudGuideTab::Aliyun),
                    pal.primary,
                    pal,
                ));
            }
            _ => {}
        }
        err_actions = err_actions.push(ghost_border_button(
            if form.show_raw_error {
                "收起技术详情 ▲"
            } else {
                "查看原始报错 ▼"
            },
            Message::AddFormToggleRawError,
            pal.fg_muted,
            pal,
        ));
        err_col = err_col.push(err_actions);

        if form.show_raw_error {
            err_col = err_col.push(
                text(friendly.raw_detail)
                    .size(11)
                    .color(pal.fg_muted)
                    .font(MONO_FONT)
                    .wrapping(text::Wrapping::WordOrGlyph),
            );
        }

        form_col = form_col.push(
            container(err_col)
                .padding([10, 12])
                .width(Length::Fill)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(with_alpha(pal.destructive, 0.10))),
                    border: Border {
                        color: with_alpha(pal.destructive, 0.45),
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }),
        );
    }

    let mut outer = column![
        row![
            text(modal_title).size(16).color(pal.fg),
            space::horizontal(),
            if !form.is_submitting {
                ghost_border_button("关闭", Message::CloseOverlay, pal.fg_secondary, pal)
            } else {
                space::horizontal().width(1).into()
            },
        ]
        .align_y(Alignment::Center),
        glass_divider(pal),
        scrollable(
            container(form_col).padding(Padding {
                top: 0.0,
                right: 8.0,
                bottom: 0.0,
                left: 0.0,
            })
        )
        .height(Length::Shrink)
        .width(Length::Fill),
    ]
    .spacing(10)
    .width(Length::Fixed(610.0));

    if form.is_submitting {
        let pct = (form.step as f32 / 4.0 * 100.0).clamp(15.0, 100.0);
        outer = outer.push(
            column![
                text(&form.progress_text).size(12).color(pal.primary),
                mini_bar(pct, pal.primary, pal),
            ]
            .spacing(5),
        );
    } else {
        outer = outer.push(
            row![
                space::horizontal(),
                ghost_border_button("取消", Message::CloseOverlay, pal.fg_secondary, pal),
                primary_filled_button(
                    if form.re_pair_mode {
                        "重新生成密钥并修复连接"
                    } else {
                        "一键生成密钥并配对连接"
                    },
                    Message::SubmitProvisionNewServer,
                    pal,
                    false,
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }

    container(outer)
        .padding(22)
        .max_height(700.0)
        .style(move |_t| modal_dialog_style(pal))
        .into()
}

fn view_delete_confirm_dialog<'a>(
    alias: &'a str,
    plan_res: &'a Result<DeletionPlan, String>,
    node_is_online: bool,
    remove_remote_key: bool,
    is_deleting: bool,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let mut col = column![
        row![
            text(format!("确认移除服务器 `{}`？", alias))
                .size(16.5)
                .color(pal.destructive),
            space::horizontal(),
        ]
        .align_y(Alignment::Center),
        glass_divider(pal),
    ]
    .spacing(11)
    .width(Length::Fixed(560.0));

    match plan_res {
        Ok(plan) => {
            let mut details = column![
                text(format!(
                    "• 将从 ~/.ssh/config 移除 `Host {}` (目标 {}) 配置段及 known_hosts 记录",
                    plan.alias, plan.hostname
                ))
                .size(12)
                .color(pal.fg),
            ]
            .spacing(6);

            let has_exclusive_pub = plan
                .exclusive_keys_to_remove
                .iter()
                .any(|k| k.to_string_lossy().ends_with(".pub"));

            if !plan.exclusive_keys_to_remove.is_empty() {
                details = details.push(
                    text("• 将一并移入回收站的本机专属密钥文件:")
                        .size(12)
                        .color(pal.destructive),
                );
                for kp in &plan.exclusive_keys_to_remove {
                    details = details.push(
                        text(format!("    {}", kp.display()))
                            .size(11.5)
                            .color(pal.fg_secondary)
                            .font(MONO_FONT),
                    );
                }
            }

            if !plan.protected_shared_keys.is_empty() {
                for (kp, reason) in &plan.protected_shared_keys {
                    details = details.push(
                        text(format!(
                            "• 共享密钥保护已触发: 保留 {} ({})",
                            kp.display(),
                            reason
                        ))
                        .size(11.5)
                        .color(pal.success),
                    );
                }
            }

            if !plan.missing_keys.is_empty() {
                for kp in &plan.missing_keys {
                    details = details.push(
                        text(format!(
                            "• 配置引用的缺失密钥 {} 本就不在磁盘，将直接清理残留配置",
                            kp.display()
                        ))
                        .size(11.5)
                        .color(pal.fg_muted),
                    );
                }
            }

            col = col.push(
                container(details)
                    .padding(12)
                    .width(Length::Fill)
                    .style(move |_t| container::Style {
                        background: Some(Background::Color(pal.subtle_row_bg)),
                        border: Border {
                            color: pal.border,
                            width: 1.0,
                            radius: 9.0.into(),
                        },
                        ..Default::default()
                    }),
            );

            if node_is_online && has_exclusive_pub {
                col = col.push(
                    ghost_border_button(
                        if remove_remote_key {
                            "✓ 同时从远端服务器 authorized_keys 撤销本机专属公钥"
                        } else {
                            "○ 仅从本机移除（保留远端服务器上的公钥）"
                        },
                        Message::DeleteToggleRemoteKey,
                        if remove_remote_key {
                            pal.primary
                        } else {
                            pal.fg_secondary
                        },
                        pal,
                    ),
                );
            }

            col = col.push(
                text("防误删保障：移除后配置与本机专属密钥会暂存回收站，移除后可在顶部提示条一键「撤销移除」立即恢复。")
                    .size(11.5)
                    .color(pal.fg_muted),
            );
        }
        Err(err) => {
            col = col.push(text(err).size(12.5).color(pal.destructive));
        }
    }

    if is_deleting {
        col = col.push(text("正在执行安全清理与备份...").size(12).color(pal.warning));
    } else if plan_res.is_ok() {
        col = col.push(
            row![
                space::horizontal(),
                ghost_border_button("取消", Message::CloseOverlay, pal.fg_secondary, pal),
                destructive_filled_button(
                    "确认移除服务器",
                    Message::ConfirmExecuteDeleteServer(alias.to_string()),
                    pal,
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    } else {
        col = col.push(
            row![
                space::horizontal(),
                ghost_border_button("关闭", Message::CloseOverlay, pal.fg_secondary, pal),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }

    container(col)
        .padding(22)
        .style(move |_t| modal_dialog_style(pal))
        .into()
}

// ── Reusable GPUI Kit × Liquid Glass Component Primitives ──

pub(crate) fn labeled_field<'a>(
    label: &'static str,
    input: impl Into<Element<'a, Message>>,
    pal: GlassPalette,
) -> Column<'a, Message> {
    column![text(label).size(11.5).color(pal.fg_secondary), input.into()].spacing(4)
}

pub(crate) fn styled_text_input<'a>(
    placeholder: &'static str,
    value: &'a str,
    on_input: fn(String) -> Message,
    is_secure: bool,
    pal: GlassPalette,
) -> iced::widget::TextInput<'a, Message> {
    text_input(placeholder, value)
        .on_input(on_input)
        .secure(is_secure)
        .padding([7, 11])
        .size(12.5)
        .style(move |_t, status| {
            let border_col = match status {
                text_input::Status::Focused { .. } => pal.primary,
                text_input::Status::Hovered => pal.border_specular,
                _ => pal.border,
            };
            text_input::Style {
                background: Background::Color(pal.input_bg),
                border: Border {
                    color: border_col,
                    width: 1.0,
                    radius: 8.0.into(),
                },
                icon: pal.fg_muted,
                placeholder: pal.fg_muted,
                value: pal.fg,
                selection: with_alpha(pal.primary, 0.30),
            }
        })
}

pub(crate) fn primary_filled_button<'a>(
    label: impl Into<String>,
    msg: Message,
    pal: GlassPalette,
    fill_width: bool,
) -> Element<'a, Message> {
    let mut btn = button(
        container(
            text(label.into())
                .size(12.5)
                .color(pal.primary_fg)
                .wrapping(text::Wrapping::None),
        )
        .center_x(if fill_width {
            Length::Fill
        } else {
            Length::Shrink
        }),
    )
    .padding([7, 14])
    .on_press(msg)
    .style(move |_t, status| {
        let bg = if matches!(status, button::Status::Hovered) {
            with_alpha(pal.primary, 0.88)
        } else {
            pal.primary
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: pal.primary_fg,
            border: Border {
                color: pal.border_specular,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    });
    if fill_width {
        btn = btn.width(Length::Fill);
    }
    btn.into()
}

pub(crate) fn destructive_filled_button<'a>(
    label: impl Into<String>,
    msg: Message,
    pal: GlassPalette,
) -> Element<'a, Message> {
    button(
        text(label.into())
            .size(12.5)
            .color(Color::WHITE)
            .wrapping(text::Wrapping::None),
    )
        .padding([7, 14])
        .on_press(msg)
        .style(move |_t, status| {
            let bg = if matches!(status, button::Status::Hovered) {
                with_alpha(pal.destructive, 0.86)
            } else {
                pal.destructive
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: Color::WHITE,
                border: Border {
                    color: with_alpha(Color::WHITE, 0.25),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

pub(crate) fn ghost_border_button<'a>(
    label: impl Into<String>,
    msg: Message,
    accent: Color,
    pal: GlassPalette,
) -> Element<'a, Message> {
    button(
        text(label.into())
            .size(11.5)
            .color(accent)
            .wrapping(text::Wrapping::None),
    )
        .padding([5, 10])
        .on_press(msg)
        .style(move |_t, status| {
            let bg = if matches!(status, button::Status::Hovered) {
                with_alpha(accent, 0.16)
            } else {
                pal.subtle_row_bg
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: accent,
                border: Border {
                    color: if matches!(status, button::Status::Hovered) {
                        with_alpha(accent, 0.55)
                    } else {
                        pal.border
                    },
                    width: 1.0,
                    radius: 7.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

pub(crate) fn segmented_pill_item<'a>(
    label: impl Into<String>,
    active: bool,
    msg: Message,
    pal: GlassPalette,
) -> Element<'a, Message> {
    button(
        text(label.into())
            .size(12)
            .color(if active { pal.fg } else { pal.fg_secondary })
            .wrapping(text::Wrapping::None),
    )
    .padding([5, 13])
    .on_press(msg)
    .style(move |_t, status| {
        let bg = if active {
            pal.card_bg
        } else if matches!(status, button::Status::Hovered) {
            pal.card_hover_bg
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: if active { pal.fg } else { pal.fg_secondary },
            border: Border {
                color: if active { pal.primary } else { Color::TRANSPARENT },
                width: if active { 1.0 } else { 0.0 },
                radius: 7.5.into(),
            },
            shadow: if active {
                pal.card_shadow()
            } else {
                Shadow::default()
            },
            ..Default::default()
        }
    })
    .into()
}

pub(crate) fn tinted_pill<'a>(
    label: impl Into<String>,
    accent: Color,
    pal: GlassPalette,
) -> Element<'a, Message> {
    let fill_a = if pal.is_light { 0.13 } else { 0.16 };
    container(
        text(label.into())
            .size(10.5)
            .color(accent)
            .wrapping(text::Wrapping::None),
    )
        .padding([2, 8])
        .style(move |_t| container::Style {
            background: Some(Background::Color(with_alpha(accent, fill_a))),
            border: Border {
                color: with_alpha(accent, 0.42),
                width: 1.0,
                radius: 999.0.into(),
            },
            ..Default::default()
        })
        .into()
}

/// Route hint for multi-route / jump-host nodes: the active route when online (marked when it is a
/// fallback), otherwise all candidate routes in priority order.
fn route_hint(node: &NodeViewState) -> Option<String> {
    if !node.config.shows_route() {
        return None;
    }
    match &node.connection {
        ConnectionState::Online { route: Some(r), .. } => {
            let is_fallback = node
                .config
                .routes
                .first()
                .map(|primary| &primary.label() != r)
                .unwrap_or(false);
            Some(if is_fallback {
                format!("线路: {} · 备用", r)
            } else {
                format!("线路: {}", r)
            })
        }
        _ => Some(format!("线路: {}", node.config.routes_summary())),
    }
}

pub(crate) fn mini_bar<'a>(pct: f32, color: Color, pal: GlassPalette) -> Element<'a, Message> {
    progress_bar(0.0..=100.0, pct.clamp(0.0, 100.0))
        .girth(4.5)
        .style(move |_t| progress_bar::Style {
            background: Background::Color(with_alpha(pal.fg_muted, 0.18)),
            bar: Background::Color(color),
            border: Border {
                radius: 3.0.into(),
                ..Default::default()
            },
        })
        .into()
}

pub(crate) fn glass_divider<'a>(pal: GlassPalette) -> Element<'a, Message> {
    rule::horizontal(1)
        .style(move |_t| rule::Style {
            color: pal.border,
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
            snap: true,
        })
        .into()
}

pub(crate) fn glass_card_style(pal: GlassPalette) -> container::Style {
    container::Style {
        background: Some(Background::Color(pal.card_bg)),
        border: Border {
            color: pal.border,
            width: 1.0,
            radius: 14.0.into(),
        },
        shadow: pal.card_shadow(),
        ..Default::default()
    }
}

pub(crate) fn modal_dialog_style(pal: GlassPalette) -> container::Style {
    container::Style {
        background: Some(Background::Color(pal.popover_bg)),
        border: Border {
            color: pal.border_specular,
            width: 1.0,
            radius: 18.0.into(),
        },
        shadow: pal.modal_shadow(),
        ..Default::default()
    }
}

fn exposure_color(exp: PortExposureKind, pal: GlassPalette) -> Color {
    match exp {
        PortExposureKind::Public | PortExposureKind::HostNetworkPublic => pal.warning,
        PortExposureKind::Loopback => pal.data_1,
        PortExposureKind::ContainerInternal => pal.fg_secondary,
    }
}

fn matches_container_query(c: &ContainerServiceInfo, q: &str) -> bool {
    c.name.to_ascii_lowercase().contains(q)
        || c.image.to_ascii_lowercase().contains(q)
        || c.service_role.to_ascii_lowercase().contains(q)
        || c.main_process.to_ascii_lowercase().contains(q)
        || c.compose_project
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains(q)
        || c.ports
            .iter()
            .any(|p| p.display_mapping().to_ascii_lowercase().contains(q))
}

fn matches_port_query(p: &PortBindingInfo, q: &str) -> bool {
    p.display_mapping().to_ascii_lowercase().contains(q)
        || p.process_name.to_ascii_lowercase().contains(q)
        || p.service_hint.to_ascii_lowercase().contains(q)
        || p.owner_container_name
            .as_deref()
            .unwrap_or("宿主机")
            .to_ascii_lowercase()
            .contains(q)
}

fn traffic_dot_button<'a>(
    dot_color: Color,
    glyph: &'static str,
    msg: Message,
) -> Element<'a, Message> {
    button(
        container(text(glyph).size(10).line_height(1.0))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .padding(0)
    .width(Length::Fixed(13.0))
    .height(Length::Fixed(13.0))
    .on_press(msg)
    .style(move |_t, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(dot_color)),
            text_color: if hovered {
                Color::from_rgba(0.10, 0.10, 0.12, 0.85)
            } else {
                Color::TRANSPARENT
            },
            border: Border {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.18),
                width: 0.8,
                radius: 99.0.into(),
            },
            ..Default::default()
        }
    })
    .into()
}

fn resize_zone<'a>(
    w: Length,
    h: Length,
    dir: window::Direction,
    cursor_icon: mouse::Interaction,
) -> Element<'a, Message> {
    mouse_area(space::horizontal().width(w).height(h))
        .interaction(cursor_icon)
        .on_press(Message::StartWindowResize(dir))
        .into()
}

fn view_frameless_resize_borders<'a>() -> Element<'a, Message> {
    let edge = 8.0;
    let corner_box = 16.0;
    let side_corner_ext = corner_box - edge;

    let top_strip = row![
        resize_zone(
            Length::Fixed(corner_box),
            Length::Fixed(edge),
            window::Direction::NorthWest,
            mouse::Interaction::ResizingDiagonallyDown
        ),
        resize_zone(
            Length::Fill,
            Length::Fixed(edge),
            window::Direction::North,
            mouse::Interaction::ResizingVertically
        ),
        resize_zone(
            Length::Fixed(corner_box),
            Length::Fixed(edge),
            window::Direction::NorthEast,
            mouse::Interaction::ResizingDiagonallyUp
        ),
    ]
    .width(Length::Fill);

    let left_strip = column![
        resize_zone(
            Length::Fixed(edge),
            Length::Fixed(side_corner_ext),
            window::Direction::NorthWest,
            mouse::Interaction::ResizingDiagonallyDown
        ),
        resize_zone(
            Length::Fixed(edge),
            Length::Fill,
            window::Direction::West,
            mouse::Interaction::ResizingHorizontally
        ),
        resize_zone(
            Length::Fixed(edge),
            Length::Fixed(side_corner_ext),
            window::Direction::SouthWest,
            mouse::Interaction::ResizingDiagonallyUp
        ),
    ]
    .height(Length::Fill);

    let right_strip = column![
        resize_zone(
            Length::Fixed(edge),
            Length::Fixed(side_corner_ext),
            window::Direction::NorthEast,
            mouse::Interaction::ResizingDiagonallyUp
        ),
        resize_zone(
            Length::Fixed(edge),
            Length::Fill,
            window::Direction::East,
            mouse::Interaction::ResizingHorizontally
        ),
        resize_zone(
            Length::Fixed(edge),
            Length::Fixed(side_corner_ext),
            window::Direction::SouthEast,
            mouse::Interaction::ResizingDiagonallyDown
        ),
    ]
    .height(Length::Fill);

    let mid_strip = row![
        left_strip,
        space::horizontal().width(Length::Fill).height(Length::Fill),
        right_strip,
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    let bottom_strip = row![
        resize_zone(
            Length::Fixed(corner_box),
            Length::Fixed(edge),
            window::Direction::SouthWest,
            mouse::Interaction::ResizingDiagonallyUp
        ),
        resize_zone(
            Length::Fill,
            Length::Fixed(edge),
            window::Direction::South,
            mouse::Interaction::ResizingVertically
        ),
        resize_zone(
            Length::Fixed(corner_box),
            Length::Fixed(edge),
            window::Direction::SouthEast,
            mouse::Interaction::ResizingDiagonallyDown
        ),
    ]
    .width(Length::Fill);

    column![top_strip, mid_strip, bottom_strip]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

#[cfg(target_os = "windows")]
mod win32_frameless {
    use iced::window::raw_window_handle::RawWindowHandle;
    use iced::{window, Task};

    const SUBCLASS_ID: usize = 0x5052_4953; // "PRIS"

    const WM_NCDESTROY: u32 = 0x0082;
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_SYSCOMMAND: u32 = 0x0112;

    const HTCLIENT: isize = 1;
    const HTLEFT: isize = 10;
    const HTRIGHT: isize = 11;
    const HTTOP: isize = 12;
    const HTTOPLEFT: isize = 13;
    const HTTOPRIGHT: isize = 14;
    const HTBOTTOM: isize = 15;
    const HTBOTTOMLEFT: isize = 16;
    const HTBOTTOMRIGHT: isize = 17;

    const SC_SIZE: usize = 0xF000;
    const SC_MOVE_CAPTION: usize = 0xF012; // SC_MOVE (0xF010) | HTCAPTION (0x0002)

    const WMSZ_LEFT: usize = 1;
    const WMSZ_RIGHT: usize = 2;
    const WMSZ_TOP: usize = 3;
    const WMSZ_TOPLEFT: usize = 4;
    const WMSZ_TOPRIGHT: usize = 5;
    const WMSZ_BOTTOM: usize = 6;
    const WMSZ_BOTTOMLEFT: usize = 7;
    const WMSZ_BOTTOMRIGHT: usize = 8;

    const VK_LBUTTON: i32 = 0x01;
    const VK_RBUTTON: i32 = 0x02;
    const SM_SWAPBUTTON: i32 = 23;

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    type SubclassProc = Option<
        unsafe extern "system" fn(
            hwnd: isize,
            u_msg: u32,
            w_param: usize,
            l_param: isize,
            u_id_subclass: usize,
            dw_ref_data: usize,
        ) -> isize,
    >;

    #[link(name = "comctl32")]
    extern "system" {
        fn SetWindowSubclass(
            hwnd: isize,
            pfn_subclass: SubclassProc,
            u_id_subclass: usize,
            dw_ref_data: usize,
        ) -> i32;
        fn DefSubclassProc(hwnd: isize, u_msg: u32, w_param: usize, l_param: isize) -> isize;
        fn RemoveWindowSubclass(
            hwnd: isize,
            pfn_subclass: SubclassProc,
            u_id_subclass: usize,
        ) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetWindowRect(hwnd: isize, lp_rect: *mut Rect) -> i32;
        fn IsZoomed(hwnd: isize) -> i32;
        fn GetDpiForWindow(hwnd: isize) -> u32;
        fn ReleaseCapture() -> i32;
        fn PostMessageW(hwnd: isize, msg: u32, w_param: usize, l_param: isize) -> i32;
        fn GetAsyncKeyState(v_key: i32) -> i16;
        fn GetSystemMetrics(n_index: i32) -> i32;
    }

    fn extract_hwnd(win: &dyn window::Window) -> Option<isize> {
        let handle = win.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            _ => None,
        }
    }

    #[inline]
    fn scale_by_dpi(logical_px: i32, dpi: u32) -> i32 {
        let d = if dpi == 0 { 96 } else { dpi as i32 };
        (logical_px * d + 48) / 96
    }

    #[inline]
    unsafe fn is_primary_mouse_down() -> bool {
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        let vk = if swapped { VK_RBUTTON } else { VK_LBUTTON };
        (GetAsyncKeyState(vk) as u16 & 0x8000) != 0
    }

    unsafe extern "system" fn frameless_subclass_proc(
        hwnd: isize,
        u_msg: u32,
        w_param: usize,
        l_param: isize,
        _u_id_subclass: usize,
        _dw_ref_data: usize,
    ) -> isize {
        if u_msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(frameless_subclass_proc), SUBCLASS_ID);
            return DefSubclassProc(hwnd, u_msg, w_param, l_param);
        }

        if u_msg == WM_NCHITTEST {
            let hit = DefSubclassProc(hwnd, u_msg, w_param, l_param);
            if hit != HTCLIENT || IsZoomed(hwnd) != 0 {
                return hit;
            }

            let mut rect = Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return hit;
            }

            let cursor_x = (l_param & 0xFFFF) as i16 as i32;
            let cursor_y = ((l_param >> 16) & 0xFFFF) as i16 as i32;

            let x = cursor_x - rect.left;
            let y = cursor_y - rect.top;
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;

            if w <= 0 || h <= 0 || x < 0 || y < 0 || x >= w || y >= h {
                return hit;
            }

            let dpi = GetDpiForWindow(hwnd);
            // Outer island layout has a 12px margin and 18px rounded window corners;
            // top-left traffic lights start at (26, 26). A 9px straight-edge grip and
            // 18px corner box cover the visible rounded glass rim without overlapping controls.
            let edge = scale_by_dpi(9, dpi);
            let corner_box = scale_by_dpi(18, dpi);
            let corner_span = scale_by_dpi(22, dpi);

            let top_left = (x < corner_box && y < corner_box)
                || (x < edge && y < corner_span)
                || (y < edge && x < corner_span);
            if top_left {
                return HTTOPLEFT;
            }

            let top_right = (x >= w - corner_box && y < corner_box)
                || (x >= w - edge && y < corner_span)
                || (y < edge && x >= w - corner_span);
            if top_right {
                return HTTOPRIGHT;
            }

            let bottom_left = (x < corner_box && y >= h - corner_box)
                || (x < edge && y >= h - corner_span)
                || (y >= h - edge && x < corner_span);
            if bottom_left {
                return HTBOTTOMLEFT;
            }

            let bottom_right = (x >= w - corner_box && y >= h - corner_box)
                || (x >= w - edge && y >= h - corner_span)
                || (y >= h - edge && x >= w - corner_span);
            if bottom_right {
                return HTBOTTOMRIGHT;
            }

            if y < edge {
                return HTTOP;
            }
            if y >= h - edge {
                return HTBOTTOM;
            }
            if x < edge {
                return HTLEFT;
            }
            if x >= w - edge {
                return HTRIGHT;
            }

            return hit;
        }

        DefSubclassProc(hwnd, u_msg, w_param, l_param)
    }

    pub fn attach_resize_hook<M: Send + 'static>(id: window::Id) -> Task<M> {
        window::run(id, |win| {
            if let Some(hwnd) = extract_hwnd(win) {
                unsafe {
                    if SetWindowSubclass(hwnd, Some(frameless_subclass_proc), SUBCLASS_ID, 0) == 0
                    {
                        tracing::warn!("Failed to install Win32 frameless resize subclass");
                    }
                }
            }
        })
        .discard()
    }

    pub fn start_drag<M: Send + 'static>(id: window::Id) -> Task<M> {
        window::run(id, |win| {
            if let Some(hwnd) = extract_hwnd(win) {
                unsafe {
                    if is_primary_mouse_down() {
                        let _ = ReleaseCapture();
                        let _ = PostMessageW(hwnd, WM_SYSCOMMAND, SC_MOVE_CAPTION, 0);
                    }
                }
            }
        })
        .discard()
    }

    pub fn start_resize<M: Send + 'static>(id: window::Id, dir: window::Direction) -> Task<M> {
        let wmsz = match dir {
            window::Direction::West => WMSZ_LEFT,
            window::Direction::East => WMSZ_RIGHT,
            window::Direction::North => WMSZ_TOP,
            window::Direction::NorthWest => WMSZ_TOPLEFT,
            window::Direction::NorthEast => WMSZ_TOPRIGHT,
            window::Direction::South => WMSZ_BOTTOM,
            window::Direction::SouthWest => WMSZ_BOTTOMLEFT,
            window::Direction::SouthEast => WMSZ_BOTTOMRIGHT,
        };
        window::run(id, move |win| {
            if let Some(hwnd) = extract_hwnd(win) {
                unsafe {
                    if IsZoomed(hwnd) == 0 && is_primary_mouse_down() {
                        let _ = ReleaseCapture();
                        let _ = PostMessageW(hwnd, WM_SYSCOMMAND, SC_SIZE + wmsz, 0);
                    }
                }
            }
        })
        .discard()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responsive_layout_fits_all_window_widths() {
        for win_w in [760.0_f32, 900.0, 1080.0, 1280.0, 1440.0, 1920.0] {
            for agent_open in [false, true] {
                let m = LayoutMetrics::compute(win_w, agent_open);
                let gaps = 24.0 + 12.0 + if agent_open { 12.0 } else { 0.0 };
                let total = m.sidebar_w + m.main_w + m.agent_w + gaps;
                assert!(
                    total <= win_w + 0.5,
                    "overflow at win_w={win_w}, agent_open={agent_open}: total={total}, m={m:?}"
                );
                assert!(m.main_w >= 240.0, "main_w too small: {m:?}");
            }
        }
        // Narrow window stacks header, toolbar, hardware grid, and ports cleanly.
        let narrow = LayoutMetrics::compute(760.0, false);
        assert!(narrow.compact_header && narrow.stack_toolbar && narrow.hw_cols == 1 && narrow.compact_ports);
        // 1440px with agent open (~720px main area) uses compact header + stacked toolbar.
        let split = LayoutMetrics::compute(1440.0, true);
        assert!(split.compact_header && split.stack_toolbar && split.hw_cols == 2);
        // 1440px without agent keeps spacious horizontal header & toolbar.
        let wide = LayoutMetrics::compute(1440.0, false);
        assert!(!wide.compact_header && !wide.stack_toolbar && wide.hw_cols == 2 && !wide.compact_ports);
    }
}
