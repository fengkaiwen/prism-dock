use crate::state::{AppBridgeState, InitialStateSnapshot};
use prism_core::agent::runtime::AgentCommand;
use prism_core::model::{BackendCommand, ConnectionState};
use prism_core::onboarding::{
    parse_smart_ssh_input, translate_connection_error, translate_provision_error, CloudGuideTab,
    FriendlySshError, ParsedSshInput,
};
use prism_core::prefs::UiPreferences;
use prism_core::quick_fix::{
    build_clean_disk_plan, build_start_compose_plan, build_start_container_plan, QuickFixPlan,
};
use prism_core::relay::generate_relay_keypair;
use prism_core::ssh_config::user_home_dir;
use prism_core::ssh_manage::{analyze_server_deletion, preview_generated_key_path, DeletionPlan};
use prism_core::ssh_worker::cleanup_runtime_sock_dir;
use prism_core::vendor::{generate_operator_support_keypair, BindingPayload};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

#[derive(Debug, Clone, Serialize)]
pub struct CloudGuideSection {
    pub tab: CloudGuideTab,
    pub label: &'static str,
    pub lines: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GeneratedKeypairResult {
    pub private_key_path: String,
    pub public_key_line: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GeneratedRelayKeyResult {
    pub private_key_path: String,
    pub private_key_pem: String,
    pub public_key_line: String,
}

#[tauri::command]
pub async fn get_initial_state(
    state: State<'_, AppBridgeState>,
) -> Result<InitialStateSnapshot, String> {
    let guard = state.mirror.read().await;
    Ok(guard.snapshot())
}

#[tauri::command]
pub async fn send_backend_command(
    cmd: BackendCommand,
    state: State<'_, AppBridgeState>,
) -> Result<(), String> {
    state
        .cmd_tx
        .send(cmd)
        .map_err(|_| "后台引擎通道已关闭".to_string())
}

#[tauri::command]
pub async fn send_agent_command(
    cmd: AgentCommand,
    state: State<'_, AppBridgeState>,
) -> Result<(), String> {
    state
        .cmd_tx
        .send(BackendCommand::Agent(cmd))
        .map_err(|_| "后台运维助手通道已关闭".to_string())
}

#[tauri::command]
pub async fn save_ui_prefs(
    prefs: UiPreferences,
    state: State<'_, AppBridgeState>,
) -> Result<UiPreferences, String> {
    let mut clamped = prefs;
    clamped.glass_alpha = clamped.glass_alpha.clamp(0.42, 0.98);
    clamped.save();
    let mut guard = state.mirror.write().await;
    guard.ui_prefs = clamped.clone();
    Ok(clamped)
}

#[tauri::command]
pub fn parse_ssh_input(raw: String) -> Option<ParsedSshInput> {
    parse_smart_ssh_input(&raw)
}

#[tauri::command]
pub fn translate_provision_err(raw: String) -> FriendlySshError {
    translate_provision_error(&raw)
}

#[tauri::command]
pub fn translate_conn_err(state: ConnectionState) -> FriendlySshError {
    translate_connection_error(&state)
}

#[tauri::command]
pub fn get_cloud_guide() -> Vec<CloudGuideSection> {
    [
        CloudGuideTab::Checklist,
        CloudGuideTab::Aliyun,
        CloudGuideTab::Tencent,
        CloudGuideTab::Huawei,
        CloudGuideTab::Aws,
    ]
    .into_iter()
    .map(|tab| CloudGuideSection {
        tab,
        label: tab.label(),
        lines: tab.lines().to_vec(),
    })
    .collect()
}

#[tauri::command]
pub fn analyze_deletion(alias: String) -> Result<DeletionPlan, String> {
    analyze_server_deletion(&alias)
}

#[tauri::command]
pub fn preview_key_path(alias: String) -> String {
    preview_generated_key_path(&alias)
}

#[tauri::command]
pub fn build_quick_fix_clean_disk(alias: String, mount_point: String) -> QuickFixPlan {
    build_clean_disk_plan(&alias, &mount_point)
}

#[tauri::command]
pub fn build_quick_fix_start_container(
    alias: String,
    container: String,
    enable_autostart: bool,
) -> QuickFixPlan {
    build_start_container_plan(&alias, &container, enable_autostart)
}

#[tauri::command]
pub fn build_quick_fix_start_compose(
    alias: String,
    project: String,
    containers: Vec<String>,
    enable_autostart: bool,
) -> QuickFixPlan {
    build_start_compose_plan(&alias, &project, containers, enable_autostart)
}

#[tauri::command]
pub fn decode_binding_code(code: String) -> Result<BindingPayload, String> {
    BindingPayload::decode_binding_code(&code)
}

#[tauri::command]
pub fn encode_binding_code(payload: BindingPayload) -> Result<String, String> {
    payload.encode_binding_code()
}

#[tauri::command]
pub fn generate_operator_keypair(vendor_id: String) -> Result<GeneratedKeypairResult, String> {
    let (path, pubkey) = generate_operator_support_keypair(&vendor_id)?;
    Ok(GeneratedKeypairResult {
        private_key_path: path.to_string_lossy().to_string(),
        public_key_line: pubkey,
    })
}

#[tauri::command]
pub fn generate_relay_key() -> Result<GeneratedRelayKeyResult, String> {
    let (path, pem, pubkey) = generate_relay_keypair()?;
    Ok(GeneratedRelayKeyResult {
        private_key_path: path.to_string_lossy().to_string(),
        private_key_pem: pem,
        public_key_line: pubkey,
    })
}

#[tauri::command]
pub fn read_relay_pubkey_preview() -> String {
    let p = user_home_dir()
        .join(".ssh")
        .join("id_ed25519_prismdock_relay.pub");
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

#[tauri::command]
pub async fn hide_to_tray(
    app: AppHandle,
    state: State<'_, AppBridgeState>,
) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
    let _ = state.cmd_tx.send(BackendCommand::SetWindowVisible(false));
    Ok(())
}

#[tauri::command]
pub async fn quit_app(
    app: AppHandle,
    state: State<'_, AppBridgeState>,
) -> Result<(), String> {
    let _ = state.cmd_tx.send(BackendCommand::Shutdown);
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    cleanup_runtime_sock_dir();
    app.exit(0);
    Ok(())
}
