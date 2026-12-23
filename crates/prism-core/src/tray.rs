use crate::model::{BackendEvent, HealthLevel};
use futures::channel::mpsc as futures_mpsc;
use serde::{Deserialize, Serialize};

pub const ICON_32_RGBA: &[u8] = include_bytes!("../../../assets/icon-32.rgba");
pub const ICON_64_RGBA: &[u8] = include_bytes!("../../../assets/icon-64.rgba");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrayNodeSummary {
    pub alias: String,
    pub online: bool,
    pub level: HealthLevel,
    pub summary: String,
}

/// Renders the 32x32 RGBA tray icon overlaid with a crisp status badge dot in the bottom-right
/// corner (green = healthy, amber = warning, red = critical).
pub fn render_badged_icon_rgba(level: HealthLevel, show_badge: bool) -> Vec<u8> {
    let mut rgba = ICON_32_RGBA.to_vec();
    if !show_badge || rgba.len() != 32 * 32 * 4 {
        return rgba;
    }
    let (r, g, b): (u8, u8, u8) = match level {
        HealthLevel::Healthy => (34, 197, 94),   // green
        HealthLevel::Warning => (245, 158, 11),  // amber
        HealthLevel::Critical => (239, 68, 68),  // red
    };
    let cx = 25.0_f32;
    let cy = 25.0_f32;
    let inner_r = 4.6_f32;
    let border_r = 6.0_f32;

    for y in 18..32usize {
        for x in 18..32usize {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * 32 + x) * 4;
            if dist <= inner_r {
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;
            } else if dist <= border_r {
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = 240;
            }
        }
    }
    rgba
}

pub fn summarize_tray_state(nodes: &[TrayNodeSummary]) -> (HealthLevel, usize) {
    let mut worst = HealthLevel::Healthy;
    let mut abnormal = 0usize;
    for n in nodes {
        let lvl = if !n.online && n.level == HealthLevel::Healthy {
            HealthLevel::Warning
        } else {
            n.level
        };
        if lvl > worst {
            worst = lvl;
        }
        if lvl != HealthLevel::Healthy {
            abnormal += 1;
        }
    }
    (worst, abnormal)
}

/// Platform-agnostic tray event bridge: emits `BackendEvent::TraySummaryUpdated` so the GUI host
/// (Tauri) updates the native system tray icon and tooltip on the main thread without conflicting
/// tray handles.
#[derive(Clone)]
pub struct PlatformTrayHandle {
    event_tx: futures_mpsc::Sender<BackendEvent>,
}

impl PlatformTrayHandle {
    pub async fn spawn(event_tx: futures_mpsc::Sender<BackendEvent>) -> Self {
        Self { event_tx }
    }

    pub async fn update_stats(
        &self,
        online: usize,
        total: usize,
        nodes: Vec<TrayNodeSummary>,
    ) {
        let (worst_level, abnormal) = summarize_tray_state(&nodes);
        let mut tx = self.event_tx.clone();
        let _ = tx.try_send(BackendEvent::TraySummaryUpdated {
            online,
            total,
            worst_level,
            abnormal,
            nodes,
        });
    }

    pub async fn shutdown(self) {}
}
