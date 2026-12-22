use prism_core::agent::config::{AgentSettings, ProviderPreset, PROVIDER_PRESETS};
use prism_core::alerts::AlertSettings;
use prism_core::correlator::{correlate_topology, CorrelatedTopology};
use prism_core::model::{
    BackendCommand, ConnectionState, DockerSnapshot, HistoryRange, HostMetricsSample,
    NodeHealthReport, NodePollingMode, RawHostListeningSocket, ServerConfig, SystemInfo,
    TimelineEvent, MAX_HISTORY_POINTS,
};
use prism_core::prefs::UiPreferences;
use prism_core::quick_fix::{suggest_quick_fix_for_issue, QuickFixPlan};
use prism_core::relay::RelayTunnelStatus;
use prism_core::remote_assist::AssistStatus;
use prism_core::vendor::VendorRuntimeState;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};

#[derive(Debug, Clone, Serialize)]
pub struct NodeSnapshotView {
    pub config: ServerConfig,
    pub connection: ConnectionState,
    pub sys_info: SystemInfo,
    pub live_samples: Vec<HostMetricsSample>,
    pub range_samples: Vec<HostMetricsSample>,
    pub range_loaded: HistoryRange,
    pub docker: DockerSnapshot,
    pub topology: CorrelatedTopology,
    pub health: NodeHealthReport,
    pub polling_mode: NodePollingMode,
    pub assist_status: AssistStatus,
    pub quick_fixes: HashMap<String, QuickFixPlan>,
    #[serde(skip)]
    pub raw_sockets: Vec<RawHostListeningSocket>,
}

impl NodeSnapshotView {
    pub fn new(config: ServerConfig) -> Self {
        Self {
            config,
            connection: ConnectionState::Connecting,
            sys_info: SystemInfo::default(),
            live_samples: Vec::new(),
            range_samples: Vec::new(),
            range_loaded: HistoryRange::Min30,
            docker: DockerSnapshot::default(),
            topology: CorrelatedTopology::default(),
            health: NodeHealthReport::default(),
            polling_mode: NodePollingMode::Realtime,
            assist_status: AssistStatus::Unknown,
            quick_fixes: HashMap::new(),
            raw_sockets: Vec::new(),
        }
    }

    pub fn push_live_sample(&mut self, sample: HostMetricsSample) {
        if self.live_samples.len() >= MAX_HISTORY_POINTS {
            self.live_samples.remove(0);
        }
        self.live_samples.push(sample);
    }

    pub fn recompute_topology(&mut self) {
        self.topology = correlate_topology(
            &self.docker.containers,
            &HashMap::new(),
            &self.raw_sockets,
        );
    }

    pub fn recompute_quick_fixes(&mut self) {
        let mut map = HashMap::new();
        let docker_opt = self.docker.available.then_some(&self.docker);
        for issue in &self.health.issues {
            if let Some(plan) =
                suggest_quick_fix_for_issue(&self.config.alias, issue, docker_opt)
            {
                map.insert(issue.code.clone(), plan);
            }
        }
        self.quick_fixes = map;
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct InitialStateSnapshot {
    pub node_order: Vec<String>,
    pub nodes: HashMap<String, NodeSnapshotView>,
    pub timeline_events: Vec<TimelineEvent>,
    pub alert_settings: AlertSettings,
    pub vendor_state: VendorRuntimeState,
    pub relay_status: RelayTunnelStatus,
    pub agent_settings: AgentSettings,
    pub agent_key_configured: bool,
    pub agent_busy: bool,
    pub ui_prefs: UiPreferences,
    pub provider_presets: Vec<ProviderPreset>,
}

#[derive(Debug, Default)]
pub struct StateMirror {
    pub node_order: Vec<String>,
    pub nodes: HashMap<String, NodeSnapshotView>,
    pub timeline_events: Vec<TimelineEvent>,
    pub alert_settings: AlertSettings,
    pub vendor_state: VendorRuntimeState,
    pub relay_status: RelayTunnelStatus,
    pub agent_settings: AgentSettings,
    pub agent_key_configured: bool,
    pub agent_busy: bool,
    pub ui_prefs: UiPreferences,
}

impl StateMirror {
    pub fn new() -> Self {
        Self {
            alert_settings: AlertSettings::load(),
            vendor_state: VendorRuntimeState::load_from_disk(),
            agent_settings: AgentSettings::load(),
            ui_prefs: UiPreferences::load(),
            ..Default::default()
        }
    }

    pub fn snapshot(&self) -> InitialStateSnapshot {
        InitialStateSnapshot {
            node_order: self.node_order.clone(),
            nodes: self.nodes.clone(),
            timeline_events: self.timeline_events.clone(),
            alert_settings: self.alert_settings.clone(),
            vendor_state: self.vendor_state.clone(),
            relay_status: self.relay_status.clone(),
            agent_settings: self.agent_settings.clone(),
            agent_key_configured: self.agent_key_configured,
            agent_busy: self.agent_busy,
            ui_prefs: self.ui_prefs.clone(),
            provider_presets: PROVIDER_PRESETS.to_vec(),
        }
    }
}

#[derive(Clone)]
pub struct AppBridgeState {
    pub cmd_tx: mpsc::UnboundedSender<BackendCommand>,
    pub mirror: Arc<RwLock<StateMirror>>,
}
