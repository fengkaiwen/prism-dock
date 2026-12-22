use crate::model::{BackendEvent, HealthLevel};
use futures::channel::mpsc as futures_mpsc;

pub const ICON_32_RGBA: &[u8] = include_bytes!("../assets/icon-32.rgba");
pub const ICON_64_RGBA: &[u8] = include_bytes!("../assets/icon-64.rgba");

#[derive(Debug, Clone)]
#[allow(dead_code)]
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

fn summarize_tray_state(nodes: &[TrayNodeSummary]) -> (HealthLevel, usize) {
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

// ── Linux Implementation: Pure-Rust D-Bus StatusNotifierItem (`ksni`) ──
#[cfg(target_os = "linux")]
mod linux_tray {
    use super::*;
    use ksni::TrayMethods;

    pub struct MonitorTray {
        pub event_tx: futures_mpsc::Sender<BackendEvent>,
        pub online_count: usize,
        pub total_count: usize,
        pub worst_level: HealthLevel,
        pub alert_count: usize,
        pub nodes: Vec<TrayNodeSummary>,
    }

    impl ksni::Tray for MonitorTray {
        fn id(&self) -> String {
            "prism-dock".into()
        }

        fn title(&self) -> String {
            if self.alert_count > 0 {
                format!(
                    "PrismDock ({}/{} · {} 异常)",
                    self.online_count, self.total_count, self.alert_count
                )
            } else {
                format!("PrismDock ({}/{})", self.online_count, self.total_count)
            }
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            let desc = if self.nodes.is_empty() {
                "正在扫描 ~/.ssh/config 服务器...".to_string()
            } else {
                self.nodes
                    .iter()
                    .map(|n| format!("{} {}: {}", n.level.emoji(), n.alias, n.summary))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let title = if self.alert_count > 0 {
                format!(
                    "PrismDock · 在线 {}/{} · {} 台异常",
                    self.online_count, self.total_count, self.alert_count
                )
            } else {
                format!(
                    "PrismDock · 在线 {}/{} · 全部正常",
                    self.online_count, self.total_count
                )
            };
            ksni::ToolTip {
                icon_name: String::new(),
                icon_pixmap: Vec::new(),
                title,
                description: desc,
            }
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let mut argb = render_badged_icon_rgba(self.worst_level, self.total_count > 0);
            for px in argb.chunks_exact_mut(4) {
                px.rotate_right(1); // RGBA -> ARGB32 network byte order
            }
            vec![ksni::Icon {
                width: 32,
                height: 32,
                data: argb,
            }]
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            let _ = self.event_tx.try_send(BackendEvent::TrayToggleWindow);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::*;
            let mut items: Vec<ksni::MenuItem<Self>> = Vec::new();

            items.push(
                StandardItem {
                    label: "打开 PrismDock 主面板".into(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.event_tx.try_send(BackendEvent::TrayShowWindow);
                    }),
                    ..Default::default()
                }
                .into(),
            );

            items.push(MenuItem::Separator);

            let status_hdr = if self.alert_count > 0 {
                format!(
                    "服务器在线: {} / {} · {} 台异常",
                    self.online_count, self.total_count, self.alert_count
                )
            } else {
                format!(
                    "服务器在线: {} / {} · 运行正常",
                    self.online_count, self.total_count
                )
            };
            items.push(
                StandardItem {
                    label: status_hdr,
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );

            for node in &self.nodes {
                let dot = node.level.emoji();
                items.push(
                    StandardItem {
                        label: format!("{} {} — {}", dot, node.alias, node.summary),
                        activate: Box::new(|this: &mut Self| {
                            let _ = this.event_tx.try_send(BackendEvent::TrayShowWindow);
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
            }

            items.push(MenuItem::Separator);

            items.push(
                StandardItem {
                    label: "彻底退出 PrismDock".into(),
                    icon_name: "application-exit".into(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.event_tx.try_send(BackendEvent::TrayExitRequested);
                    }),
                    ..Default::default()
                }
                .into(),
            );

            items
        }
    }

    #[derive(Clone)]
    pub struct PlatformTrayHandle {
        inner: Option<ksni::Handle<MonitorTray>>,
    }

    impl PlatformTrayHandle {
        pub async fn spawn(event_tx: futures_mpsc::Sender<BackendEvent>) -> Self {
            let tray = MonitorTray {
                event_tx,
                online_count: 0,
                total_count: 0,
                worst_level: HealthLevel::Healthy,
                alert_count: 0,
                nodes: Vec::new(),
            };
            match tray.spawn().await {
                Ok(h) => {
                    tracing::info!("系统托盘 (Linux StatusNotifierItem) 已启动");
                    Self { inner: Some(h) }
                }
                Err(e) => {
                    tracing::warn!("系统托盘启动失败: {}", e);
                    Self { inner: None }
                }
            }
        }

        pub async fn update_stats(
            &self,
            online: usize,
            total: usize,
            nodes: Vec<TrayNodeSummary>,
        ) {
            let (worst_level, alert_count) = summarize_tray_state(&nodes);
            if let Some(ref h) = self.inner {
                let _ = h
                    .update(move |tray: &mut MonitorTray| {
                        tray.online_count = online;
                        tray.total_count = total;
                        tray.worst_level = worst_level;
                        tray.alert_count = alert_count;
                        tray.nodes = nodes;
                    })
                    .await;
            }
        }

        pub async fn shutdown(self) {
            if let Some(h) = self.inner {
                h.shutdown().await;
            }
        }
    }

    pub struct MainThreadTrayGuard;

    impl MainThreadTrayGuard {
        /// Linux tray updates asynchronously via D-Bus (`ksni`); no-op on UI thread.
        pub fn update_health_summary(
            &self,
            _online: usize,
            _total: usize,
            _worst: HealthLevel,
            _abnormal: usize,
            _lines: &[String],
        ) {
        }
    }

    pub fn init_main_thread_tray() -> MainThreadTrayGuard {
        MainThreadTrayGuard
    }
}

// ── Windows & macOS Implementation: Native OS Tray (`tray-icon`) on Main UI Thread ──
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native_os_tray {
    use super::*;
    use std::cell::Cell;
    use std::sync::{Mutex, OnceLock};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    static TRAY_EVENT_TX: OnceLock<Mutex<Option<futures_mpsc::Sender<BackendEvent>>>> =
        OnceLock::new();

    fn emit_tray_event(ev: BackendEvent) {
        if let Some(lock) = TRAY_EVENT_TX.get() {
            if let Ok(mut guard) = lock.lock() {
                if let Some(ref mut tx) = *guard {
                    let _ = tx.try_send(ev);
                }
            }
        }
    }

    pub struct MainThreadTrayGuard {
        tray: Option<TrayIcon>,
        last_icon_state: Cell<(HealthLevel, bool)>,
    }

    impl MainThreadTrayGuard {
        /// Updates the native Windows/macOS tray icon badge & tooltip safely on the main UI thread.
        pub fn update_health_summary(
            &self,
            online: usize,
            total: usize,
            worst: HealthLevel,
            abnormal: usize,
            lines: &[String],
        ) {
            let Some(ref tray) = self.tray else {
                return;
            };
            let show_badge = total > 0;
            if self.last_icon_state.get() != (worst, show_badge) {
                let rgba = render_badged_icon_rgba(worst, show_badge);
                if let Ok(icon) = Icon::from_rgba(rgba, 32, 32) {
                    let _ = tray.set_icon(Some(icon));
                    self.last_icon_state.set((worst, show_badge));
                }
            }
            let header = if abnormal > 0 {
                format!("PrismDock · 在线 {}/{} · {} 台异常", online, total, abnormal)
            } else {
                format!("PrismDock · 在线 {}/{} · 运行正常", online, total)
            };
            // Windows Shell_NotifyIcon tooltip limit is 128 chars; keep concise
            let mut tip = header;
            for line in lines.iter().take(3) {
                if tip.chars().count() + line.chars().count() + 1 < 120 {
                    tip.push('\n');
                    tip.push_str(line);
                }
            }
            let _ = tray.set_tooltip(Some(tip));
        }
    }

    pub fn init_main_thread_tray() -> MainThreadTrayGuard {
        let _ = TRAY_EVENT_TX.get_or_init(|| Mutex::new(None));

        let menu = Menu::new();
        let open_item = MenuItem::new("打开 PrismDock 主面板", true, None);
        let quit_item = MenuItem::new("彻底退出 PrismDock", true, None);
        let open_id = open_item.id().clone();
        let quit_id = quit_item.id().clone();

        let _ = menu.append(&open_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&quit_item);

        let handler: std::sync::Arc<dyn Fn(MenuEvent) + Send + Sync> =
            std::sync::Arc::new(move |event: MenuEvent| {
                if event.id == open_id {
                    emit_tray_event(BackendEvent::TrayShowWindow);
                } else if event.id == quit_id {
                    emit_tray_event(BackendEvent::TrayExitRequested);
                }
            });
        MenuEvent::set_event_handler(Some(handler));

        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                emit_tray_event(BackendEvent::TrayToggleWindow);
            }
        }));

        let icon_opt = Icon::from_rgba(ICON_32_RGBA.to_vec(), 32, 32).ok();
        let mut builder = TrayIconBuilder::new()
            .with_tooltip("PrismDock — 服务器与容器实时监控")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false);
        if let Some(ic) = icon_opt {
            builder = builder.with_icon(ic);
        }

        match builder.build() {
            Ok(tray) => {
                tracing::info!("系统托盘 (Windows/macOS Native Tray) 已启动");
                MainThreadTrayGuard {
                    tray: Some(tray),
                    last_icon_state: Cell::new((HealthLevel::Healthy, false)),
                }
            }
            Err(e) => {
                tracing::warn!("系统托盘初始化失败: {}", e);
                MainThreadTrayGuard {
                    tray: None,
                    last_icon_state: Cell::new((HealthLevel::Healthy, false)),
                }
            }
        }
    }

    #[derive(Clone)]
    pub struct PlatformTrayHandle;

    impl PlatformTrayHandle {
        pub async fn spawn(event_tx: futures_mpsc::Sender<BackendEvent>) -> Self {
            let cell = TRAY_EVENT_TX.get_or_init(|| Mutex::new(None));
            if let Ok(mut guard) = cell.lock() {
                *guard = Some(event_tx);
            }
            Self
        }

        pub async fn update_stats(
            &self,
            _online: usize,
            _total: usize,
            _nodes: Vec<TrayNodeSummary>,
        ) {
            // Updated on the main UI thread via `MainThreadTrayGuard::update_health_summary`.
        }

        pub async fn shutdown(self) {
            if let Some(lock) = TRAY_EVENT_TX.get() {
                if let Ok(mut guard) = lock.lock() {
                    *guard = None;
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_tray::{init_main_thread_tray, MainThreadTrayGuard, PlatformTrayHandle};

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub use native_os_tray::{init_main_thread_tray, MainThreadTrayGuard, PlatformTrayHandle};
