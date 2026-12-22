import { invoke } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type {
  AgentCommand,
  BackendCommand,
  BackendEvent,
  BindingPayload,
  CloudGuideSection,
  ConnectionState,
  DeletionPlan,
  FriendlySshError,
  InitialStateSnapshot,
  NodeDerivedUpdate,
  ParsedSshInput,
  PortBindingInfo,
  PortExposureKind,
  QuickFixPlan,
  ServerConfig,
  UiPreferences,
} from "../types/prism";

export const api = {
  getInitialState: () => invoke<InitialStateSnapshot>("get_initial_state"),
  sendBackend: (cmd: BackendCommand) => invoke<void>("send_backend_command", { cmd }),
  sendAgent: (cmd: AgentCommand) => invoke<void>("send_agent_command", { cmd }),
  saveUiPrefs: (prefs: UiPreferences) => invoke<UiPreferences>("save_ui_prefs", { prefs }),
  parseSshInput: (raw: string) => invoke<ParsedSshInput | null>("parse_ssh_input", { raw }),
  translateProvisionErr: (raw: string) =>
    invoke<FriendlySshError>("translate_provision_err", { raw }),
  translateConnErr: (state: ConnectionState) =>
    invoke<FriendlySshError>("translate_conn_err", { state }),
  getCloudGuide: () => invoke<CloudGuideSection[]>("get_cloud_guide"),
  analyzeDeletion: (alias: string) => invoke<DeletionPlan>("analyze_deletion", { alias }),
  previewKeyPath: (alias: string) => invoke<string>("preview_key_path", { alias }),
  buildQuickFixCleanDisk: (alias: string, mountPoint: string) =>
    invoke<QuickFixPlan>("build_quick_fix_clean_disk", { alias, mountPoint }),
  buildQuickFixStartContainer: (alias: string, container: string, enableAutostart: boolean) =>
    invoke<QuickFixPlan>("build_quick_fix_start_container", {
      alias,
      container,
      enableAutostart,
    }),
  buildQuickFixStartCompose: (
    alias: string,
    project: string,
    containers: string[],
    enableAutostart: boolean
  ) =>
    invoke<QuickFixPlan>("build_quick_fix_start_compose", {
      alias,
      project,
      containers,
      enableAutostart,
    }),
  decodeBindingCode: (code: string) => invoke<BindingPayload>("decode_binding_code", { code }),
  encodeBindingCode: (payload: BindingPayload) =>
    invoke<string>("encode_binding_code", { payload }),
  generateOperatorKeypair: (vendorId: string) =>
    invoke<{ private_key_path: string; public_key_line: string }>("generate_operator_keypair", {
      vendorId,
    }),
  generateRelayKey: () =>
    invoke<{
      private_key_path: string;
      private_key_pem: string;
      public_key_line: string;
    }>("generate_relay_key"),
  readRelayPubkeyPreview: () => invoke<string>("read_relay_pubkey_preview"),
  hideToTray: () => invoke<void>("hide_to_tray"),
  quitApp: () => invoke<void>("quit_app"),
  pickKeyFile: async (): Promise<string | null> => {
    const selected = await openDialog({
      multiple: false,
      directory: false,
      title: "选择 SSH 私钥文件 (.pem / id_ed25519 / id_rsa)",
    });
    return typeof selected === "string" ? selected : null;
  },
  onBackendEvent: (cb: (ev: BackendEvent) => void): Promise<UnlistenFn> =>
    listen<BackendEvent>("prism://backend-event", (e) => cb(e.payload)),
  onNodeDerived: (cb: (upd: NodeDerivedUpdate) => void): Promise<UnlistenFn> =>
    listen<NodeDerivedUpdate>("prism://node-derived", (e) => cb(e.payload)),
};

export const winControls = {
  minimize: () => getCurrentWindow().minimize(),
  toggleMaximize: () => getCurrentWindow().toggleMaximize(),
  hideToTray: () => api.hideToTray(),
  startDragging: () => getCurrentWindow().startDragging(),
};

export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    try {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      document.body.removeChild(ta);
      return true;
    } catch {
      return false;
    }
  }
}

export function formatBytes(bytes: number): string {
  const KB = 1024;
  const MB = KB * 1024;
  const GB = MB * 1024;
  const TB = GB * 1024;
  if (bytes >= TB) return `${(bytes / TB).toFixed(2)} TB`;
  if (bytes >= GB) return `${(bytes / GB).toFixed(2)} GB`;
  if (bytes >= MB) return `${(bytes / MB).toFixed(1)} MB`;
  if (bytes >= KB) return `${(bytes / KB).toFixed(1)} KB`;
  return `${Math.max(0, Math.round(bytes))} B`;
}

export function formatRateBps(bps: number): string {
  const KB = 1024;
  const MB = KB * 1024;
  const GB = MB * 1024;
  if (bps >= GB) return `${(bps / GB).toFixed(2)} GB/s`;
  if (bps >= MB) return `${(bps / MB).toFixed(2)} MB/s`;
  if (bps >= KB) return `${(bps / KB).toFixed(1)} KB/s`;
  return `${Math.max(0, Math.round(bps))} B/s`;
}

export function formatUptime(secs: number): string {
  const days = Math.floor(secs / 86400);
  const hours = Math.floor((secs % 86400) / 3600);
  const mins = Math.floor((secs % 3600) / 60);
  if (days > 0) return `${days}天 ${hours}小时 ${mins}分`;
  if (hours > 0) return `${hours}小时 ${mins}分`;
  return `${mins}分钟`;
}

export function formatTimeAgo(tsSecs: number): string {
  const d = new Date(tsSecs * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function connShortLabel(state: ConnectionState): string {
  switch (state.type) {
    case "Connecting":
      return "连接中...";
    case "Online":
      return `在线 · ${state.data.rtt_ms}ms`;
    case "MissingKey":
      return "密钥缺失";
    case "HostKeyChanged":
      return "指纹变更";
    case "AuthFailed":
      return "认证失败";
    case "Timeout":
      return "连接超时";
    case "Offline":
      return "离线/异常";
  }
}

export function isNodeOnline(state: ConnectionState): boolean {
  return state.type === "Online";
}

export function exposureBadgeText(kind: PortExposureKind): string {
  switch (kind) {
    case "Public":
      return "公网映射";
    case "HostNetworkPublic":
      return "Host直出";
    case "Loopback":
      return "本机回环";
    case "ContainerInternal":
      return "容器内网";
  }
}

export function formatPortMapping(p: PortBindingInfo): string {
  if (p.host_port != null && p.container_port != null && p.host_port !== p.container_port) {
    return `${p.bind_addr}:${p.host_port} -> ${p.container_port}/${p.protocol}`;
  }
  if (p.host_port != null) {
    return `${p.bind_addr}:${p.host_port}/${p.protocol}`;
  }
  if (p.container_port != null) {
    return `internal:${p.container_port}/${p.protocol}`;
  }
  return p.protocol;
}

export function routeSummary(cfg: ServerConfig): string | null {
  if (!cfg.routes || cfg.routes.length === 0) return null;
  const hasSpecial =
    cfg.routes.length > 1 || cfg.routes.some((r) => r.jumps.length > 0 || r.relay_socket != null);
  if (!hasSpecial) return null;
  return cfg.routes
    .map((r) => {
      if (r.jumps.length === 0) return `直连 ${r.target.hostname}`;
      const chain = r.jumps.map((j) => j.alias).join(" → ");
      return r.relay_socket ? `经 ${chain} 中转隧道` : `经 ${chain} 跳板`;
    })
    .join(" / ");
}
