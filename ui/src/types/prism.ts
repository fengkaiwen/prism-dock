export interface SshHop {
  alias: string;
  hostname: string;
  port: number;
  user: string;
  identity_files: string[];
  identities_only: boolean;
  host_key_alias: string | null;
}

export interface SshRoute {
  target: SshHop;
  jumps: SshHop[];
  relay_socket: string | null;
}

export interface ServerConfig {
  alias: string;
  hostname: string;
  port: number;
  user: string;
  identity_files: string[];
  identities_only: boolean;
  comment_note: string | null;
  routes: SshRoute[];
}

export type ConnectionState =
  | { type: "Connecting" }
  | { type: "Online"; data: { rtt_ms: number; connected_at: string; route: string | null } }
  | { type: "MissingKey"; data: { missing_path: string } }
  | {
      type: "HostKeyChanged";
      data: { detail: string; host: string; port: number; fingerprint: string };
    }
  | { type: "AuthFailed"; data: { detail: string } }
  | { type: "Timeout"; data: { detail: string } }
  | { type: "Offline"; data: { detail: string } };

export interface SystemInfo {
  hostname: string;
  os_name: string;
  kernel: string;
  arch: string;
  cpu_model: string;
  cpu_cores: number;
  uptime_secs: number;
}

export interface NetIfSample {
  name: string;
  rx_bps: number;
  tx_bps: number;
  total_rx_bytes: number;
  total_tx_bytes: number;
}

export interface DiskMountInfo {
  device: string;
  mount_point: string;
  total_bytes: number;
  used_bytes: number;
  avail_bytes: number;
}

export interface GpuSample {
  index: number;
  vendor: string;
  name: string;
  uuid: string;
  util_pct: number | null;
  mem_util_pct: number | null;
  mem_used_bytes: number;
  mem_total_bytes: number;
  temp_c: number | null;
  power_w: number | null;
  power_limit_w: number | null;
  fan_pct: number | null;
}

export interface GpuProcess {
  gpu_uuid: string;
  gpu_index: number | null;
  pid: number;
  process_name: string;
  used_mem_bytes: number | null;
  container_id: string | null;
}

export interface HostMetricsSample {
  timestamp_secs: number;
  time_label: string;
  cpu_total_pct: number;
  cpu_per_core_pct: number[];
  load_1: number;
  load_5: number;
  load_15: number;
  mem_total_bytes: number;
  mem_used_bytes: number;
  mem_available_bytes: number;
  mem_cached_bytes: number;
  swap_total_bytes: number;
  swap_used_bytes: number;
  net_rx_bps: number;
  net_tx_bps: number;
  net_interfaces: NetIfSample[];
  disk_read_bps: number;
  disk_write_bps: number;
  disks: DiskMountInfo[];
  gpus: GpuSample[];
  gpu_processes: GpuProcess[];
  oom_kill_count: number | null;
  oom_kill_delta: number;
  max_inode_pct: [string, number] | null;
  failed_units: string[];
  reboot_required: boolean;
  ssh_failed_logins_10m: number | null;
}

export type PortExposureKind =
  | "Public"
  | "HostNetworkPublic"
  | "Loopback"
  | "ContainerInternal";

export interface PortBindingInfo {
  protocol: string;
  bind_addr: string;
  host_port: number | null;
  container_port: number | null;
  exposure: PortExposureKind;
  process_name: string;
  pid: number | null;
  owner_container_id: string | null;
  owner_container_name: string | null;
  cgroup_hint: string | null;
  service_hint: string;
}

export interface ContainerServiceInfo {
  id: string;
  short_id: string;
  name: string;
  image: string;
  compose_project: string | null;
  compose_service: string | null;
  state: string;
  status_text: string;
  health: string | null;
  network_mode: string;
  root_pid: number | null;
  service_role: string;
  main_process: string;
  cpu_pct: number;
  mem_usage_bytes: number;
  mem_limit_bytes: number;
  mem_pct: number;
  net_rx_bytes: number;
  net_tx_bytes: number;
  blk_read_bytes: number;
  blk_write_bytes: number;
  ports: PortBindingInfo[];
  restart_count: number;
  exit_code: number | null;
  oom_killed: boolean;
  finished_at: number | null;
  restart_policy: string | null;
}

export interface DockerSnapshot {
  available: boolean;
  version: string | null;
  error: string | null;
  containers: ContainerServiceInfo[];
}

export interface CorrelatedTopology {
  containers: ContainerServiceInfo[];
  host_ports: PortBindingInfo[];
  native_services: PortBindingInfo[];
}

export interface LogEntry {
  timestamp: string;
  is_stderr: boolean;
  text: string;
}

export type HealthLevel = "Healthy" | "Warning" | "Critical";

export interface HealthIssue {
  code: string;
  level: HealthLevel;
  title: string;
  detail: string;
  target: string | null;
}

export interface NodeHealthReport {
  level: HealthLevel;
  headline: string;
  issues: HealthIssue[];
  disk_days_to_full: number | null;
}

export type HistoryRange = "Min5" | "Min30" | "Hours24" | "Days7";
export type AlertChannelKind = "Desktop" | "WeCom" | "DingTalk" | "Feishu";
export type NodePollingMode = "Realtime" | "LowFreq";

export interface TimelineEvent {
  id: number;
  ts: number;
  alias: string;
  level: HealthLevel;
  kind: string;
  code: string;
  title: string;
  detail: string;
  resolved: boolean;
}

export interface HealthThresholds {
  disk_warn_pct: number;
  disk_crit_pct: number;
  mem_avail_warn_pct: number;
  mem_avail_crit_pct: number;
  offline_grace_secs: number;
}

export interface AlertSettings {
  desktop_enabled: boolean;
  notify_warning: boolean;
  cooldown_mins: number;
  thresholds: HealthThresholds;
  wecom_webhook: string;
  dingtalk_webhook: string;
  dingtalk_secret: string;
  feishu_webhook: string;
  feishu_secret: string;
}

export type AppMode = "Customer" | "Operator";
export type CustomerAccessMode = "Direct" | "Relay";

export interface VendorProfile {
  vendor_id: string;
  vendor_name: string;
  contact_info: string;
  support_public_key: string;
  relay_host: string;
  relay_port: number;
  relay_user: string;
  relay_private_key_pem: string | null;
  help_wecom_webhook: string;
  help_dingtalk_webhook: string;
  help_dingtalk_secret: string;
  help_feishu_webhook: string;
  help_feishu_secret: string;
}

export interface BindingPayload {
  customer_id: string;
  customer_name: string;
  profile: VendorProfile;
}

export interface CustomerBinding {
  customer_id: string;
  customer_name: string;
  profile: VendorProfile;
  bound_at: string;
  assist_enabled_default: boolean;
  from_embedded: boolean;
}

export interface OperatorProfile {
  profile: VendorProfile;
  support_private_key_path: string;
  low_freq_polling_enabled: boolean;
}

export interface CustomerRecord {
  customer_id: string;
  customer_name: string;
  contact: string;
  access_mode: CustomerAccessMode;
  notes: string;
  server_aliases: string[];
}

export interface CustomerRegistry {
  customers: CustomerRecord[];
}

export interface VendorRuntimeState {
  mode: AppMode;
  operator: OperatorProfile | null;
  customer_binding: CustomerBinding | null;
  customers: CustomerRegistry;
}

export type AssistStatus =
  | { type: "Unknown" }
  | { type: "Enabled" }
  | { type: "Disabled" }
  | { type: "Error"; data: string };

export interface VendorAuditEntry {
  ts: string;
  vendor_id: string;
  vendor_name: string;
  action: string;
  summary: string;
  ok: boolean;
}

export interface VendorLoginEntry {
  line: string;
}

export interface RemoteAssistAuditView {
  alias: string;
  status: AssistStatus;
  vendor_name: string;
  vendor_fingerprint: string;
  audit_entries: VendorAuditEntry[];
  login_entries: VendorLoginEntry[];
  note: string | null;
}

export type RelayTunnelStatus =
  | { type: "Inactive" }
  | { type: "Connecting"; data: { relay_host: string } }
  | { type: "Online"; data: { relay_host: string; socket_path: string; target_addr: string } }
  | { type: "Error"; data: string };

export interface OnlineRelayCustomer {
  customer_id: string;
  socket_path: string;
  customer_name: string | null;
  mapped_alias: string | null;
}

export type QuickFixKind =
  | {
      type: "StartComposeGroup";
      data: { project: string; containers: string[]; enable_autostart: boolean };
    }
  | { type: "StartContainer"; data: { container: string; enable_autostart: boolean } }
  | { type: "CleanDiskSpace"; data: { mount_point: string } }
  | { type: "RestartSystemdUnit"; data: { unit: string } }
  | { type: "InspectProblemLogs"; data: { container: string } };

export interface QuickFixPlan {
  id: string;
  alias: string;
  kind: QuickFixKind;
  title: string;
  button_label: string;
  what_it_does: string;
  service_impact: string;
  reversible: string;
  command_preview: string;
  is_read_only: boolean;
}

export interface QuickFixResult {
  alias: string;
  plan_title: string;
  ok: boolean;
  is_read_only: boolean;
  verified_summary: string;
  detail_output: string;
  suggest_help: boolean;
  target_container: string | null;
}

export interface HelpRequestInput {
  alias: string;
  user_note: string;
  focus_container: string | null;
  extra_log_excerpt: string | null;
}

export interface HelpSendResult {
  alias: string;
  sent_channels: string[];
  failed_channels: string[];
  packet_text: string;
  has_any_webhook: boolean;
}

export interface ParsedSshInput {
  hostname: string;
  port: number | null;
  user: string | null;
}

export type CloudGuideTab = "Checklist" | "Aliyun" | "Tencent" | "Huawei" | "Aws";

export interface CloudGuideSection {
  tab: CloudGuideTab;
  label: string;
  lines: string[];
}

export type FriendlyErrorAction =
  | "None"
  | "SwitchToPemKey"
  | "OpenCloudGuide"
  | "RePairServer"
  | "RetryConnect"
  | "TrustNewHostKey";

export interface FriendlySshError {
  title: string;
  cause: string;
  next_steps: string[];
  action: FriendlyErrorAction;
  raw_detail: string;
}

export type ProvisionAuth =
  | { type: "Password"; data: string }
  | { type: "PrivateKeyFile"; data: { path: string; passphrase: string } };

export interface ProvisionRequest {
  alias: string;
  hostname: string;
  port: number;
  user: string;
  auth: ProvisionAuth;
  comment_note: string;
  install_vendor_key: [string, string] | null;
  replace_existing: boolean;
}

export interface DeletionOutcome {
  message: string;
  trash_dir: string;
}

export interface DeletionPlan {
  alias: string;
  hostname: string;
  port: number;
  host_key_alias: string | null;
  known_hosts_shared: boolean;
  exclusive_keys_to_remove: string[];
  protected_shared_keys: [string, string][];
  missing_keys: string[];
}

export interface ProviderPreset {
  id: string;
  label: string;
  base_url: string;
  model: string;
}

export interface AgentSettings {
  preset: string;
  base_url: string;
  model: string;
  proxy: string;
  plaintext_api_key?: string | null;
}

export type RiskLevel = "Normal" | "High";

export interface ConfirmRequest {
  request_id: number;
  alias: string;
  title: string;
  command: string;
  reason: string;
  effect: string;
  impact: string;
  reversible: string;
  risk: RiskLevel;
  risk_reasons: string[];
  extra: string | null;
}

export type AgentCommand =
  | { type: "Prompt"; data: { text: string } }
  | { type: "Confirm"; data: { request_id: number; approve: boolean } }
  | { type: "AddServerResult"; data: { request_id: number; result: { Ok: string } | { Err: string } } }
  | { type: "Cancel" }
  | { type: "Reset" }
  | { type: "SaveSettings"; data: { settings: AgentSettings; api_key: string | null } }
  | { type: "TestConnection" };

export type AgentEvent =
  | { type: "SettingsLoaded"; data: { settings: AgentSettings; key_configured: boolean } }
  | { type: "AssistantText"; data: { text: string } }
  | { type: "ToolStarted"; data: { call_id: number; title: string; detail: string } }
  | { type: "ToolFinished"; data: { call_id: number; ok: boolean; output: string } }
  | { type: "ConfirmRequest"; data: ConfirmRequest }
  | {
      type: "OpenAddServer";
      data: {
        request_id: number;
        host: string;
        port: number;
        user: string;
        alias: string | null;
        note: string | null;
      };
    }
  | { type: "Notice"; data: { text: string; is_error: boolean } }
  | { type: "Busy"; data: boolean }
  | { type: "TurnFinished" };

export type BackendCommand =
  | { type: "ReloadSshConfig" }
  | { type: "SetActiveNode"; data: { alias: string | null } }
  | { type: "SetWindowVisible"; data: boolean }
  | { type: "ReconnectNode"; data: { alias: string } }
  | { type: "TrustNewHostKey"; data: { alias: string; host: string; port: number } }
  | {
      type: "StartContainerLogs";
      data: { alias: string; container_id: string; container_name: string };
    }
  | { type: "StopContainerLogs" }
  | { type: "ProvisionNewServer"; data: ProvisionRequest }
  | { type: "DeleteServer"; data: { alias: string; remove_remote_key: boolean } }
  | { type: "UndoDeleteServer"; data: { trash_dir: string } }
  | { type: "UpdateAlertSettings"; data: AlertSettings }
  | { type: "TestAlertChannel"; data: { channel: AlertChannelKind; settings: AlertSettings } }
  | { type: "RequestNodeHistory"; data: { alias: string; range: HistoryRange } }
  | { type: "SaveOperatorProfile"; data: OperatorProfile }
  | { type: "ExitOperatorMode" }
  | { type: "ApplyCustomerBinding"; data: CustomerBinding }
  | { type: "ClearCustomerBinding" }
  | { type: "SaveCustomerRegistry"; data: CustomerRegistry }
  | { type: "ToggleRemoteAssist"; data: { alias: string; enable: boolean } }
  | { type: "RefreshRemoteAssistStatus"; data: { alias: string } }
  | { type: "FetchRemoteAssistAudit"; data: { alias: string } }
  | { type: "RefreshOnlineRelayCustomers" }
  | {
      type: "ConnectRelayCustomer";
      data: {
        customer_id: string;
        customer_name: string;
        remote_user: string;
        relay_jump_alias: string;
        socket_path: string;
      };
    }
  | { type: "ExecuteQuickFix"; data: QuickFixPlan }
  | { type: "SendHelpRequest"; data: HelpRequestInput }
  | { type: "Shutdown" }
  | { type: "Agent"; data: AgentCommand };

export type RustResult<T, E = string> = { Ok: T } | { Err: E };

export type BackendEvent =
  | { type: "ServersDiscovered"; data: ServerConfig[] }
  | { type: "NodeConnectionChanged"; data: { alias: string; state: ConnectionState } }
  | {
      type: "NodeHostUpdated";
      data: {
        alias: string;
        sys_info: SystemInfo;
        metrics: HostMetricsSample;
      };
    }
  | { type: "NodeDockerUpdated"; data: { alias: string; docker: DockerSnapshot } }
  | { type: "NodeHealthUpdated"; data: { alias: string; health: NodeHealthReport } }
  | {
      type: "NodeHistoryLoaded";
      data: { alias: string; range: HistoryRange; samples: HostMetricsSample[] };
    }
  | { type: "TimelineEventsUpdated"; data: TimelineEvent[] }
  | { type: "AlertSettingsLoaded"; data: AlertSettings }
  | { type: "AlertTestResult"; data: { channel: string; ok: boolean; message: string } }
  | { type: "VendorStateUpdated"; data: VendorRuntimeState }
  | { type: "NodePollingModeChanged"; data: { alias: string; mode: NodePollingMode } }
  | { type: "RemoteAssistStatusUpdated"; data: { alias: string; status: AssistStatus } }
  | { type: "RemoteAssistActionFinished"; data: { alias: string; ok: boolean; message: string } }
  | { type: "RemoteAssistAuditLoaded"; data: RemoteAssistAuditView }
  | { type: "RelayTunnelStatusChanged"; data: RelayTunnelStatus }
  | { type: "OnlineRelayCustomersLoaded"; data: RustResult<OnlineRelayCustomer[], string> }
  | { type: "QuickFixFinished"; data: QuickFixResult }
  | { type: "HelpRequestFinished"; data: HelpSendResult }
  | {
      type: "ContainerLogBatch";
      data: { alias: string; container_id: string; lines: LogEntry[] };
    }
  | { type: "ContainerLogError"; data: { alias: string; container_id: string; error: string } }
  | { type: "ProvisionProgress"; data: { step: number; detail: string } }
  | { type: "ProvisionFinished"; data: { result: RustResult<string, string> } }
  | { type: "ServerDeleted"; data: { alias: string; result: RustResult<DeletionOutcome, string> } }
  | { type: "ServerRestored"; data: { result: RustResult<string, string> } }
  | { type: "Agent"; data: AgentEvent };

export interface NodeDerivedUpdate {
  alias: string;
  topology: CorrelatedTopology;
  quick_fixes: Record<string, QuickFixPlan>;
}

export interface UiPreferences {
  is_light: boolean;
  glass_alpha: number;
  show_agent_in_customer_mode: boolean;
  preferred_view_mode?: "simple" | "pro" | null;
}

export interface NodeSnapshotView {
  config: ServerConfig;
  connection: ConnectionState;
  sys_info: SystemInfo;
  live_samples: HostMetricsSample[];
  range_samples: HostMetricsSample[];
  range_loaded: HistoryRange;
  docker: DockerSnapshot;
  topology: CorrelatedTopology;
  health: NodeHealthReport;
  polling_mode: NodePollingMode;
  assist_status: AssistStatus;
  quick_fixes: Record<string, QuickFixPlan>;
}

export interface InitialStateSnapshot {
  node_order: string[];
  nodes: Record<string, NodeSnapshotView>;
  timeline_events: TimelineEvent[];
  alert_settings: AlertSettings;
  vendor_state: VendorRuntimeState;
  relay_status: RelayTunnelStatus;
  agent_settings: AgentSettings;
  agent_key_configured: boolean;
  agent_busy: boolean;
  ui_prefs: UiPreferences;
  provider_presets: ProviderPreset[];
}
