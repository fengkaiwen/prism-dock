use crate::model::BackendEvent;
use futures::channel::mpsc as futures_mpsc;

pub const ICON_32_RGBA: &[u8] = include_bytes!("../assets/icon-32.rgba");
pub const ICON_64_RGBA: &[u8] = include_bytes!("../assets/icon-64.rgba");

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct TrayNodeSummary {
    pub alias: String,
    pub online: bool,
    pub summary: String,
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
        pub nodes: Vec<TrayNodeSummary>,
    }

    impl ksni::Tray for MonitorTray {
        fn id(&self) -> String {
            "prism-dock".into()
        }

        fn title(&self) -> String {
            format!("PrismDock ({}/{})", self.online_count, self.total_count)
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            let desc = if self.nodes.is_empty() {
                "正在扫描 ~/.ssh/config 服务器...".to_string()
            } else {
                self.nodes
                    .iter()
                    .map(|n| format!("{}: {}", n.alias, n.summary))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            ksni::ToolTip {
                icon_name: String::new(),
                icon_pixmap: Vec::new(),
                title: format!(
                    "PrismDock · 在线 {}/{}",
                    self.online_count, self.total_count
                ),
                description: desc,
            }
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let mut argb = ICON_32_RGBA.to_vec();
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

            items.push(
                StandardItem {
                    label: format!("配对服务器在线: {} / {}", self.online_count, self.total_count),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );

            for node in &self.nodes {
                let dot = if node.online { "●" } else { "○" };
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
            if let Some(ref h) = self.inner {
                let _ = h
                    .update(move |tray: &mut MonitorTray| {
                        tray.online_count = online;
                        tray.total_count = total;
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

    pub fn init_main_thread_tray() -> MainThreadTrayGuard {
        MainThreadTrayGuard
    }
}

// ── Windows & macOS Implementation: Native OS Tray (`tray-icon`) on Main UI Thread ──
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native_os_tray {
    use super::*;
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
        _tray: Option<TrayIcon>,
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
                MainThreadTrayGuard { _tray: Some(tray) }
            }
            Err(e) => {
                tracing::warn!("系统托盘初始化失败: {}", e);
                MainThreadTrayGuard { _tray: None }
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
