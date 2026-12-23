use crate::state::{NodeSnapshotView, StateMirror};
use futures::channel::mpsc as futures_mpsc;
use futures::StreamExt;
use prism_core::agent::runtime::AgentEvent;
use prism_core::correlator::CorrelatedTopology;
use prism_core::model::{BackendEvent, HealthLevel, HistoryRange};
use prism_core::quick_fix::QuickFixPlan;
use prism_core::tray::{render_badged_icon_rgba, TrayNodeSummary};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tokio::sync::RwLock;

#[derive(Debug, Clone, Serialize)]
pub struct NodeDerivedUpdate {
    pub alias: String,
    pub topology: CorrelatedTopology,
    pub quick_fixes: HashMap<String, QuickFixPlan>,
}

pub fn spawn_event_bridge(
    app: AppHandle,
    mirror: Arc<RwLock<StateMirror>>,
    mut event_rx: futures_mpsc::Receiver<BackendEvent>,
) {
    tauri::async_runtime::spawn(async move {
        let mut last_tray_badge: Option<(HealthLevel, bool)> = None;

        while let Some(ev) = event_rx.next().await {
            let mut derived_update: Option<NodeDerivedUpdate> = None;

            match &ev {
                BackendEvent::TraySummaryUpdated {
                    online,
                    total,
                    worst_level,
                    abnormal,
                    nodes,
                } => {
                    update_native_tray(
                        &app,
                        *online,
                        *total,
                        *worst_level,
                        *abnormal,
                        nodes,
                        &mut last_tray_badge,
                    );
                    continue;
                }
                BackendEvent::ServersDiscovered(list) => {
                    let mut m = mirror.write().await;
                    let keep: HashSet<&str> = list.iter().map(|s| s.alias.as_str()).collect();
                    m.nodes.retain(|k, _| keep.contains(k.as_str()));
                    m.node_order = list.iter().map(|s| s.alias.clone()).collect();
                    for cfg in list {
                        m.nodes
                            .entry(cfg.alias.clone())
                            .and_modify(|n| n.config = cfg.clone())
                            .or_insert_with(|| NodeSnapshotView::new(cfg.clone()));
                    }
                }
                BackendEvent::NodeConnectionChanged { alias, state } => {
                    let mut m = mirror.write().await;
                    if let Some(n) = m.nodes.get_mut(alias) {
                        n.connection = state.clone();
                    }
                }
                BackendEvent::NodeHostUpdated {
                    alias,
                    sys_info,
                    metrics,
                    raw_sockets,
                } => {
                    let mut m = mirror.write().await;
                    if let Some(n) = m.nodes.get_mut(alias) {
                        n.sys_info = sys_info.clone();
                        n.push_live_sample(metrics.clone());
                        n.raw_sockets = raw_sockets.clone();
                        n.recompute_topology();
                        derived_update = Some(NodeDerivedUpdate {
                            alias: alias.clone(),
                            topology: n.topology.clone(),
                            quick_fixes: n.quick_fixes.clone(),
                        });
                    }
                }
                BackendEvent::NodeDockerUpdated { alias, docker } => {
                    let mut m = mirror.write().await;
                    if let Some(n) = m.nodes.get_mut(alias) {
                        n.docker = docker.clone();
                        n.recompute_topology();
                        n.recompute_quick_fixes();
                        derived_update = Some(NodeDerivedUpdate {
                            alias: alias.clone(),
                            topology: n.topology.clone(),
                            quick_fixes: n.quick_fixes.clone(),
                        });
                    }
                }
                BackendEvent::NodeHealthUpdated { alias, health } => {
                    let mut m = mirror.write().await;
                    if let Some(n) = m.nodes.get_mut(alias) {
                        n.health = health.clone();
                        n.recompute_quick_fixes();
                        derived_update = Some(NodeDerivedUpdate {
                            alias: alias.clone(),
                            topology: n.topology.clone(),
                            quick_fixes: n.quick_fixes.clone(),
                        });
                    }
                }
                BackendEvent::NodeHistoryLoaded {
                    alias,
                    range,
                    samples,
                } => {
                    let mut m = mirror.write().await;
                    if let Some(n) = m.nodes.get_mut(alias) {
                        if matches!(range, HistoryRange::Min30 | HistoryRange::Min5)
                            && n.live_samples.is_empty()
                        {
                            n.live_samples = samples.clone();
                        } else {
                            n.range_samples = samples.clone();
                            n.range_loaded = *range;
                        }
                    }
                }
                BackendEvent::TimelineEventsUpdated(list) => {
                    let mut m = mirror.write().await;
                    m.timeline_events = list.clone();
                }
                BackendEvent::AlertSettingsLoaded(cfg) => {
                    let mut m = mirror.write().await;
                    m.alert_settings = cfg.clone();
                }
                BackendEvent::VendorStateUpdated(vs) => {
                    let mut m = mirror.write().await;
                    m.vendor_state = vs.clone();
                }
                BackendEvent::NodePollingModeChanged { alias, mode } => {
                    let mut m = mirror.write().await;
                    if let Some(n) = m.nodes.get_mut(alias) {
                        n.polling_mode = *mode;
                    }
                }
                BackendEvent::RemoteAssistStatusUpdated { alias, status } => {
                    let mut m = mirror.write().await;
                    if let Some(n) = m.nodes.get_mut(alias) {
                        n.assist_status = status.clone();
                    }
                }
                BackendEvent::RelayTunnelStatusChanged(st) => {
                    let mut m = mirror.write().await;
                    m.relay_status = st.clone();
                }
                BackendEvent::Agent(aev) => match aev {
                    AgentEvent::SettingsLoaded {
                        settings,
                        key_configured,
                    } => {
                        let mut m = mirror.write().await;
                        m.agent_settings = settings.clone();
                        m.agent_key_configured = *key_configured;
                    }
                    AgentEvent::Busy(b) => {
                        let mut m = mirror.write().await;
                        m.agent_busy = *b;
                    }
                    _ => {}
                },
                _ => {}
            }

            let _ = app.emit("prism://backend-event", &ev);
            if let Some(derived) = derived_update {
                let _ = app.emit("prism://node-derived", &derived);
            }
        }
    });
}

fn update_native_tray(
    app: &AppHandle,
    online: usize,
    total: usize,
    worst_level: HealthLevel,
    abnormal: usize,
    nodes: &[TrayNodeSummary],
    last_badge: &mut Option<(HealthLevel, bool)>,
) {
    let Some(tray) = app.tray_by_id("main-tray") else {
        return;
    };
    let show_badge = total > 0;
    if *last_badge != Some((worst_level, show_badge)) {
        let rgba = render_badged_icon_rgba(worst_level, show_badge);
        let img = tauri::image::Image::new_owned(rgba, 32, 32);
        let _ = tray.set_icon(Some(img));
        *last_badge = Some((worst_level, show_badge));
    }

    let header = if abnormal > 0 {
        format!(
            "PrismDock · 在线 {}/{} · {} 台异常",
            online, total, abnormal
        )
    } else {
        format!("PrismDock · 在线 {}/{} · 运行正常", online, total)
    };
    let mut tip = header;
    for n in nodes.iter().take(3) {
        let line = format!("{} {}: {}", n.level.emoji(), n.alias, n.summary);
        if tip.chars().count() + line.chars().count() + 1 < 120 {
            tip.push('\n');
            tip.push_str(&line);
        }
    }
    let _ = tray.set_tooltip(Some(tip));
}
