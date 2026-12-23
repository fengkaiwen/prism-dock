use crate::ssh_manage::{DeletionOutcome, ProvisionRequest};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;

pub const MAX_HISTORY_POINTS: usize = 900; // ~30 minutes @ 2s interval
pub const MAX_LOG_LINES: usize = 1500;

/// One SSH endpoint (a jump host or the final target) with its resolved auth parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHop {
    /// `Host` alias (or raw `ProxyJump` spec) this hop was resolved from.
    pub alias: String,
    pub hostname: String,
    pub port: u16,
    pub user: String,
    pub identity_files: Vec<PathBuf>,
    pub identities_only: bool,
    /// OpenSSH `HostKeyAlias`, used for `known_hosts` verification when present.
    pub host_key_alias: Option<String>,
}

/// A way to reach a node: optional `ProxyJump` chain (in connection order) followed by the target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshRoute {
    pub target: SshHop,
    pub jumps: Vec<SshHop>,
    /// Optional remote Unix socket path on the final jump/relay host (`# prism-relay-socket: ...`).
    /// When set, the final hop connects via `direct-streamlocal@openssh.com` instead of TCP.
    pub relay_socket: Option<String>,
}

impl SshRoute {
    pub fn is_direct(&self) -> bool {
        self.jumps.is_empty() && self.relay_socket.is_none()
    }

    /// Human-readable route label, e.g. `直连 192.168.31.172`, `经 server-145 跳板`, or `经 server-145 中转隧道`.
    pub fn label(&self) -> String {
        if self.jumps.is_empty() {
            format!("直连 {}", self.target.hostname)
        } else {
            let chain: Vec<&str> = self.jumps.iter().map(|h| h.alias.as_str()).collect();
            if self.relay_socket.is_some() {
                format!("经 {} 中转隧道", chain.join(" → "))
            } else {
                format!("经 {} 跳板", chain.join(" → "))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub alias: String,
    /// Top-level fields mirror the primary route's target (`routes[0].target`).
    pub hostname: String,
    pub port: u16,
    pub user: String,
    pub identity_files: Vec<PathBuf>,
    pub identities_only: bool,
    pub comment_note: Option<String>,
    /// Candidate routes in priority order (never empty). `routes[1..]` are fallbacks merged from
    /// other `Host` blocks whose `HostKeyAlias` points at this node.
    pub routes: Vec<SshRoute>,
}

impl ServerConfig {
    /// Candidate routes; falls back to a single direct route built from the top-level fields.
    pub fn route_list(&self) -> Vec<SshRoute> {
        if !self.routes.is_empty() {
            return self.routes.clone();
        }
        vec![SshRoute {
            target: SshHop {
                alias: self.alias.clone(),
                hostname: self.hostname.clone(),
                port: self.port,
                user: self.user.clone(),
                identity_files: self.identity_files.clone(),
                identities_only: self.identities_only,
                host_key_alias: None,
            },
            jumps: Vec::new(),
            relay_socket: None,
        }]
    }

    /// Whether the UI should show which route is in use (multi-route or jump-host nodes).
    pub fn shows_route(&self) -> bool {
        self.routes.len() > 1 || self.routes.iter().any(|r| !r.is_direct())
    }

    /// Summary of all candidate routes, e.g. `直连 192.168.31.172 / 经 server-145 跳板`.
    pub fn routes_summary(&self) -> String {
        self.routes
            .iter()
            .map(|r| r.label())
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ConnectionState {
    Connecting,
    Online {
        rtt_ms: u32,
        connected_at: String,
        /// Route currently in use; `None` for plain single direct-route nodes.
        route: Option<String>,
    },
    MissingKey {
        missing_path: String,
    },
    HostKeyChanged {
        detail: String,
        host: String,
        port: u16,
        fingerprint: String,
    },
    AuthFailed {
        detail: String,
    },
    Timeout {
        detail: String,
    },
    Offline {
        detail: String,
    },
}

impl ConnectionState {
    pub fn is_online(&self) -> bool {
        matches!(self, ConnectionState::Online { .. })
    }

    pub fn short_label(&self) -> String {
        match self {
            ConnectionState::Connecting => "连接中...".to_string(),
            ConnectionState::Online { rtt_ms, .. } => format!("在线 · {}ms", rtt_ms),
            ConnectionState::MissingKey { .. } => "密钥缺失".to_string(),
            ConnectionState::HostKeyChanged { .. } => "指纹变更".to_string(),
            ConnectionState::AuthFailed { .. } => "认证失败".to_string(),
            ConnectionState::Timeout { .. } => "连接超时".to_string(),
            ConnectionState::Offline { .. } => "离线/异常".to_string(),
        }
    }

    pub fn detail_message(&self) -> Option<&str> {
        match self {
            ConnectionState::Connecting | ConnectionState::Online { .. } => None,
            ConnectionState::MissingKey { missing_path } => Some(missing_path.as_str()),
            ConnectionState::HostKeyChanged { detail, .. }
            | ConnectionState::AuthFailed { detail }
            | ConnectionState::Timeout { detail }
            | ConnectionState::Offline { detail } => Some(detail.as_str()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SystemInfo {
    pub hostname: String,
    pub os_name: String,
    pub kernel: String,
    pub arch: String,
    pub cpu_model: String,
    pub cpu_cores: usize,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetIfSample {
    pub name: String,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiskMountInfo {
    pub device: String,
    pub mount_point: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub avail_bytes: u64,
}

impl DiskMountInfo {
    pub fn used_pct(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.used_bytes as f64 / self.total_bytes as f64 * 100.0) as f32
        }
    }
}

/// One physical GPU snapshot (NVIDIA via `nvidia-smi`, AMD via `amdgpu` sysfs).
#[derive(Debug, Clone, Default, Serialize)]
pub struct GpuSample {
    pub index: u32,
    pub vendor: &'static str,
    pub name: String,
    /// NVIDIA GPU UUID, or DRM card name (e.g. `card0`) for AMD.
    pub uuid: String,
    pub util_pct: Option<f32>,
    pub mem_util_pct: Option<f32>,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
    pub temp_c: Option<f32>,
    pub power_w: Option<f32>,
    pub power_limit_w: Option<f32>,
    pub fan_pct: Option<f32>,
}

impl GpuSample {
    pub fn mem_pct(&self) -> f32 {
        if self.mem_total_bytes == 0 {
            0.0
        } else {
            (self.mem_used_bytes as f64 / self.mem_total_bytes as f64 * 100.0) as f32
        }
    }
}

/// A compute process currently holding GPU memory (NVIDIA only).
#[derive(Debug, Clone, Serialize)]
pub struct GpuProcess {
    pub gpu_uuid: String,
    pub gpu_index: Option<u32>,
    pub pid: u32,
    pub process_name: String,
    pub used_mem_bytes: Option<u64>,
    pub container_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HostMetricsSample {
    /// Unix timestamp in seconds when this sample was collected.
    pub timestamp_secs: i64,
    pub time_label: String,
    pub cpu_total_pct: f32,
    pub cpu_per_core_pct: Vec<f32>,
    pub load_1: f32,
    pub load_5: f32,
    pub load_15: f32,
    pub mem_total_bytes: u64,
    pub mem_used_bytes: u64,
    pub mem_available_bytes: u64,
    pub mem_cached_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
    pub net_interfaces: Vec<NetIfSample>,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    pub disks: Vec<DiskMountInfo>,
    pub gpus: Vec<GpuSample>,
    pub gpu_processes: Vec<GpuProcess>,
    /// Cumulative `/proc/vmstat oom_kill` counter.
    pub oom_kill_count: Option<u64>,
    /// New OOM kills observed since the previous frame.
    pub oom_kill_delta: u64,
    /// Highest inode usage `(mount_point, used_pct)` across physical mounts (`df -Pi`).
    pub max_inode_pct: Option<(String, f32)>,
    /// Failed systemd unit names (refreshed ~every 30s).
    pub failed_units: Vec<String>,
    /// Whether `/var/run/reboot-required` exists (refreshed ~every 30s).
    pub reboot_required: bool,
    /// Failed SSH authentication attempts in the last 10 minutes (refreshed ~every 30s).
    pub ssh_failed_logins_10m: Option<u32>,
}

impl HostMetricsSample {
    /// Average utilization across GPUs that report it.
    pub fn gpu_avg_util_pct(&self) -> Option<f32> {
        let vals: Vec<f32> = self.gpus.iter().filter_map(|g| g.util_pct).collect();
        if vals.is_empty() {
            None
        } else {
            Some(vals.iter().sum::<f32>() / vals.len() as f32)
        }
    }

    /// Aggregate VRAM usage percentage across all GPUs.
    pub fn gpu_mem_pct(&self) -> Option<f32> {
        let total: u64 = self.gpus.iter().map(|g| g.mem_total_bytes).sum();
        if total == 0 {
            return None;
        }
        let used: u64 = self.gpus.iter().map(|g| g.mem_used_bytes).sum();
        Some((used as f64 / total as f64 * 100.0) as f32)
    }

    pub fn mem_pct(&self) -> f32 {
        if self.mem_total_bytes == 0 {
            0.0
        } else {
            (self.mem_used_bytes as f64 / self.mem_total_bytes as f64 * 100.0) as f32
        }
    }

    pub fn swap_pct(&self) -> f32 {
        if self.swap_total_bytes == 0 {
            0.0
        } else {
            (self.swap_used_bytes as f64 / self.swap_total_bytes as f64 * 100.0) as f32
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MetricsHistory {
    pub samples: VecDeque<HostMetricsSample>,
    pub generation: u64,
}

impl MetricsHistory {
    pub fn push(&mut self, sample: HostMetricsSample) {
        if self.samples.len() >= MAX_HISTORY_POINTS {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn latest(&self) -> Option<&HostMetricsSample> {
        self.samples.back()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PortExposureKind {
    /// 0.0.0.0 / :: mapped or host-exposed port reachable externally
    Public,
    /// Container using `network_mode: host` directly listening on host public/wildcard IP
    HostNetworkPublic,
    /// Bound only to 127.0.0.1 / ::1 loopback
    Loopback,
    /// Exposed only within Docker bridge / Compose internal network
    ContainerInternal,
}

impl PortExposureKind {
    pub fn badge_text(&self) -> &'static str {
        match self {
            PortExposureKind::Public => "公网映射",
            PortExposureKind::HostNetworkPublic => "Host直出",
            PortExposureKind::Loopback => "本机回环",
            PortExposureKind::ContainerInternal => "容器内网",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PortBindingInfo {
    pub protocol: String,
    pub bind_addr: String,
    pub host_port: Option<u16>,
    pub container_port: Option<u16>,
    pub exposure: PortExposureKind,
    pub process_name: String,
    pub pid: Option<u32>,
    pub owner_container_id: Option<String>,
    pub owner_container_name: Option<String>,
    pub cgroup_hint: Option<String>,
    pub service_hint: String,
}

impl PortBindingInfo {
    pub fn display_mapping(&self) -> String {
        match (self.host_port, self.container_port) {
            (Some(hp), Some(cp)) if hp != cp => {
                format!("{}:{} -> {}/{}", self.bind_addr, hp, cp, self.protocol)
            }
            (Some(hp), Some(_)) => {
                format!("{}:{}/{}", self.bind_addr, hp, self.protocol)
            }
            (Some(hp), None) => {
                format!("{}:{}/{}", self.bind_addr, hp, self.protocol)
            }
            (None, Some(cp)) => {
                format!("internal:{}/{}", cp, self.protocol)
            }
            (None, None) => self.protocol.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ContainerServiceInfo {
    pub id: String,
    pub short_id: String,
    pub name: String,
    pub image: String,
    pub compose_project: Option<String>,
    pub compose_service: Option<String>,
    pub state: String,
    pub status_text: String,
    pub health: Option<String>,
    pub network_mode: String,
    pub root_pid: Option<u32>,
    pub service_role: String,
    pub main_process: String,
    pub cpu_pct: f32,
    pub mem_usage_bytes: u64,
    pub mem_limit_bytes: u64,
    pub mem_pct: f32,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub blk_read_bytes: u64,
    pub blk_write_bytes: u64,
    pub ports: Vec<PortBindingInfo>,
    /// Container restart count from Docker inspect.
    pub restart_count: u32,
    /// Last exit code from Docker inspect (`State.ExitCode`).
    pub exit_code: Option<i64>,
    /// Whether Docker flagged `State.OOMKilled = true`.
    pub oom_killed: bool,
    /// Unix timestamp (secs) when container last finished (`State.FinishedAt`).
    pub finished_at: Option<i64>,
    /// Restart policy name (`no`, `always`, `unless-stopped`, `on-failure`).
    pub restart_policy: Option<String>,
}

impl ContainerServiceInfo {
    pub fn is_running(&self) -> bool {
        self.state.eq_ignore_ascii_case("running")
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DockerSnapshot {
    pub available: bool,
    pub version: Option<String>,
    pub error: Option<String>,
    pub containers: Vec<ContainerServiceInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RawHostListeningSocket {
    pub protocol: String,
    pub bind_addr: String,
    pub port: u16,
    pub pid: Option<u32>,
    pub process_name: String,
    pub cgroup_container_id: Option<String>,
    pub systemd_unit: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub timestamp: String,
    pub is_stderr: bool,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub enum HealthLevel {
    #[default]
    Healthy,
    Warning,
    Critical,
}

impl HealthLevel {
    pub fn label_cn(self) -> &'static str {
        match self {
            HealthLevel::Healthy => "正常",
            HealthLevel::Warning => "预警",
            HealthLevel::Critical => "异常",
        }
    }

    pub fn emoji(self) -> &'static str {
        match self {
            HealthLevel::Healthy => "🟢",
            HealthLevel::Warning => "🟡",
            HealthLevel::Critical => "🔴",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthIssue {
    /// Stable deduplication key (e.g. `disk:/`, `compose:deploy`, `offline`, `oom`).
    pub code: String,
    pub level: HealthLevel,
    pub title: String,
    pub detail: String,
    /// Optional container/compose/service/mount target for downstream one-click fix (P4).
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeHealthReport {
    pub level: HealthLevel,
    pub headline: String,
    pub issues: Vec<HealthIssue>,
    /// Estimated days until root disk reaches 100%, if steadily growing.
    pub disk_days_to_full: Option<f32>,
}

impl Default for NodeHealthReport {
    fn default() -> Self {
        Self {
            level: HealthLevel::Healthy,
            headline: "正在采集状态...".to_string(),
            issues: Vec::new(),
            disk_days_to_full: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HistoryRange {
    Min5,
    #[default]
    Min30,
    Hours24,
    Days7,
}

impl HistoryRange {
    pub fn label(self) -> &'static str {
        match self {
            HistoryRange::Min5 => "5 分钟",
            HistoryRange::Min30 => "30 分钟",
            HistoryRange::Hours24 => "24 小时",
            HistoryRange::Days7 => "7 天",
        }
    }

    /// Expected gap threshold (seconds) above which charts draw a visible disconnect gap.
    pub fn gap_threshold_secs(self) -> i64 {
        match self {
            HistoryRange::Min5 | HistoryRange::Min30 => 15,
            HistoryRange::Hours24 => 300,
            HistoryRange::Days7 => 2400,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub id: u64,
    pub ts: i64,
    pub alias: String,
    pub level: HealthLevel,
    /// `alert_open`, `alert_resolved`, `online`, `offline`, `container`.
    pub kind: String,
    pub code: String,
    pub title: String,
    pub detail: String,
    pub resolved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlertChannelKind {
    Desktop,
    WeCom,
    DingTalk,
    Feishu,
}

impl AlertChannelKind {
    pub fn label(self) -> &'static str {
        match self {
            AlertChannelKind::Desktop => "系统桌面通知",
            AlertChannelKind::WeCom => "企业微信机器人",
            AlertChannelKind::DingTalk => "钉钉机器人",
            AlertChannelKind::Feishu => "飞书机器人",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NodePollingMode {
    #[default]
    Realtime,
    /// Lightweight 60s health patrol used for unselected nodes in Operator Mode (~100-200 servers).
    LowFreq,
}

impl NodePollingMode {
    pub fn label_cn(self) -> &'static str {
        match self {
            NodePollingMode::Realtime => "实时采集 (2s)",
            NodePollingMode::LowFreq => "低频巡检 (60s)",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum BackendCommand {
    ReloadSshConfig,
    /// Tells the fleet scheduler which server is currently selected (Operator Mode gives Realtime
    /// to the active node and 60s LowFreq patrol to background nodes).
    SetActiveNode {
        alias: Option<String>,
    },
    /// Notifies backend whether the main GUI window is visible; when hidden to tray, all nodes
    /// automatically switch to 60s low-frequency health patrol to minimize remote CPU/bandwidth.
    SetWindowVisible(bool),
    ReconnectNode {
        alias: String,
    },
    /// Remove stale `known_hosts` entry for `(host, port)` after user confirms host reinstall,
    /// then trigger reconnect so TOFU records the new key.
    TrustNewHostKey {
        alias: String,
        host: String,
        port: u16,
    },
    StartContainerLogs {
        alias: String,
        container_id: String,
        container_name: String,
    },
    StopContainerLogs,
    ProvisionNewServer(ProvisionRequest),
    DeleteServer {
        alias: String,
        remove_remote_key: bool,
    },
    UndoDeleteServer {
        trash_dir: PathBuf,
    },
    UpdateAlertSettings(crate::alerts::AlertSettings),
    TestAlertChannel {
        channel: AlertChannelKind,
        settings: crate::alerts::AlertSettings,
    },
    RequestNodeHistory {
        alias: String,
        range: HistoryRange,
    },
    SaveOperatorProfile(crate::vendor::OperatorProfile),
    ExitOperatorMode,
    ApplyCustomerBinding(crate::vendor::CustomerBinding),
    ClearCustomerBinding,
    SaveCustomerRegistry(crate::vendor::CustomerRegistry),
    ToggleRemoteAssist {
        alias: String,
        enable: bool,
    },
    #[allow(dead_code)]
    RefreshRemoteAssistStatus {
        alias: String,
    },
    FetchRemoteAssistAudit {
        alias: String,
    },
    RefreshOnlineRelayCustomers,
    ConnectRelayCustomer {
        customer_id: String,
        customer_name: String,
        remote_user: String,
        relay_jump_alias: String,
        socket_path: String,
    },
    ExecuteQuickFix(crate::quick_fix::QuickFixPlan),
    SendHelpRequest(crate::quick_fix::HelpRequestInput),
    Shutdown,
    Agent(crate::agent::runtime::AgentCommand),
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data")]
pub enum BackendEvent {
    ServersDiscovered(Vec<ServerConfig>),
    NodeConnectionChanged {
        alias: String,
        state: ConnectionState,
    },
    NodeHostUpdated {
        alias: String,
        sys_info: SystemInfo,
        metrics: HostMetricsSample,
        raw_sockets: Vec<RawHostListeningSocket>,
    },
    NodeDockerUpdated {
        alias: String,
        docker: DockerSnapshot,
    },
    NodeHealthUpdated {
        alias: String,
        health: NodeHealthReport,
    },
    NodeHistoryLoaded {
        alias: String,
        range: HistoryRange,
        samples: Vec<HostMetricsSample>,
    },
    TimelineEventsUpdated(Vec<TimelineEvent>),
    AlertSettingsLoaded(crate::alerts::AlertSettings),
    AlertTestResult {
        channel: String,
        ok: bool,
        message: String,
    },
    VendorStateUpdated(crate::vendor::VendorRuntimeState),
    NodePollingModeChanged {
        alias: String,
        mode: NodePollingMode,
    },
    RemoteAssistStatusUpdated {
        alias: String,
        status: crate::remote_assist::AssistStatus,
    },
    RemoteAssistActionFinished {
        alias: String,
        ok: bool,
        message: String,
    },
    RemoteAssistAuditLoaded(crate::remote_assist::RemoteAssistAuditView),
    RelayTunnelStatusChanged(crate::relay::RelayTunnelStatus),
    OnlineRelayCustomersLoaded(Result<Vec<crate::relay::OnlineRelayCustomer>, String>),
    QuickFixFinished(crate::quick_fix::QuickFixResult),
    HelpRequestFinished(crate::quick_fix::HelpSendResult),
    ContainerLogBatch {
        alias: String,
        container_id: String,
        lines: Vec<LogEntry>,
    },
    ContainerLogError {
        alias: String,
        container_id: String,
        error: String,
    },
    ProvisionProgress {
        step: u8,
        detail: String,
    },
    ProvisionFinished {
        result: Result<String, String>,
    },
    ServerDeleted {
        alias: String,
        result: Result<DeletionOutcome, String>,
    },
    ServerRestored {
        result: Result<String, String>,
    },
    TraySummaryUpdated {
        online: usize,
        total: usize,
        worst_level: HealthLevel,
        abnormal: usize,
        nodes: Vec<crate::tray::TrayNodeSummary>,
    },
    Agent(crate::agent::runtime::AgentEvent),
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

pub fn format_rate_bps(bps: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    if bps >= GB {
        format!("{:.2} GB/s", bps / GB)
    } else if bps >= MB {
        format!("{:.2} MB/s", bps / MB)
    } else if bps >= KB {
        format!("{:.1} KB/s", bps / KB)
    } else {
        format!("{:.0} B/s", bps.max(0.0))
    }
}

pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{}天 {}小时 {}分", days, hours, mins)
    } else if hours > 0 {
        format!("{}小时 {}分", hours, mins)
    } else {
        format!("{}分钟", mins)
    }
}
