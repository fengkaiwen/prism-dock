import { create } from "zustand";
import { api } from "../lib/ipc";
import type {
  AgentEvent,
  AgentSettings,
  AlertSettings,
  BackendEvent,
  ConfirmRequest,
  HelpSendResult,
  HistoryRange,
  HostMetricsSample,
  InitialStateSnapshot,
  LogEntry,
  NodeDerivedUpdate,
  NodeSnapshotView,
  OnlineRelayCustomer,
  ProviderPreset,
  QuickFixPlan,
  QuickFixResult,
  RelayTunnelStatus,
  RemoteAssistAuditView,
  RustResult,
  TimelineEvent,
  UiPreferences,
  VendorRuntimeState,
} from "../types/prism";

const MAX_LIVE_SAMPLES = 900;
const MAX_LOG_LINES = 1500;

export type WorkspaceTab = "overview" | "containers" | "ports";
export type ViewMode = "simple" | "pro";

export type ChatItem =
  | { kind: "user"; id: number; text: string }
  | { kind: "assistant"; id: number; text: string }
  | {
      kind: "tool";
      id: number;
      call_id: number;
      title: string;
      detail: string;
      output: string | null;
      ok: boolean;
      expanded: boolean;
    }
  | {
      kind: "confirm";
      id: number;
      req: ConfirmRequest;
      decided: boolean | null;
      armed: boolean;
      showRawCmd: boolean;
    }
  | { kind: "notice"; id: number; text: string; isError: boolean };

export interface LogDrawerState {
  open: boolean;
  alias: string;
  containerId: string;
  containerName: string;
  lines: LogEntry[];
  error: string | null;
  filter: string;
  paused: boolean;
}

export interface ToastItem {
  id: number;
  text: string;
  isError: boolean;
  undoTrashDir?: string;
}

export interface AddServerPrefill {
  agentRequestId?: number;
  alias?: string;
  host?: string;
  port?: number;
  user?: string;
  note?: string;
  replaceExisting?: boolean;
}

export type ActiveModal =
  | { kind: "addServer"; prefill?: AddServerPrefill }
  | { kind: "deleteServer"; alias: string }
  | { kind: "alertSettings" }
  | { kind: "vendorCenter"; initialTab?: "customer" | "operator" | "customers" }
  | { kind: "assistAudit"; alias: string }
  | { kind: "quickFix"; plan: QuickFixPlan }
  | { kind: "help"; alias: string; focusContainer?: string; extraLogExcerpt?: string }
  | null;

interface AppState {
  hydrated: boolean;
  nodeOrder: string[];
  nodes: Record<string, NodeSnapshotView>;
  selectedAlias: string | null;
  activeTab: WorkspaceTab;
  viewMode: ViewMode;
  historyRange: HistoryRange;
  timelineEvents: TimelineEvent[];
  alertSettings: AlertSettings;
  alertTestFeedback: { ok: boolean; message: string } | null;
  vendorState: VendorRuntimeState;
  relayStatus: RelayTunnelStatus;
  onlineRelayCustomers: RustResult<OnlineRelayCustomer[], string> | null;
  relayCustomersLoading: boolean;
  assistBusy: Record<string, boolean>;
  assistAuditView: RemoteAssistAuditView | null;
  assistAuditLoading: boolean;
  quickFixRunning: boolean;
  quickFixResult: QuickFixResult | null;
  helpSending: boolean;
  helpResult: HelpSendResult | null;
  provisionProgress: { step: number; detail: string } | null;
  provisionResult: RustResult<string, string> | null;
  uiPrefs: UiPreferences;
  providerPresets: ProviderPreset[];
  logDrawer: LogDrawerState;
  agentOpen: boolean;
  agentSettingsOpen: boolean;
  agentSettings: AgentSettings;
  agentKeyConfigured: boolean;
  agentBusy: boolean;
  agentItems: ChatItem[];
  activeModal: ActiveModal;
  toasts: ToastItem[];

  hydrate: (snap: InitialStateSnapshot) => void;
  applyBackendEvent: (ev: BackendEvent) => void;
  applyNodeDerived: (upd: NodeDerivedUpdate) => void;
  selectNode: (alias: string) => void;
  setActiveTab: (tab: WorkspaceTab) => void;
  setViewMode: (mode: ViewMode) => void;
  setHistoryRange: (range: HistoryRange) => void;
  updateUiPrefs: (patch: Partial<UiPreferences>) => void;
  openLogDrawer: (alias: string, containerId: string, containerName: string) => void;
  closeLogDrawer: () => void;
  setLogFilter: (filter: string) => void;
  toggleLogPaused: () => void;
  clearLogs: () => void;
  setAgentOpen: (open: boolean) => void;
  setAgentSettingsOpen: (open: boolean) => void;
  sendAgentPrompt: (text: string) => void;
  decideAgentConfirm: (requestId: number, approve: boolean) => void;
  toggleAgentToolExpand: (callId: number) => void;
  toggleAgentConfirmRaw: (requestId: number) => void;
  resetAgentChat: () => void;
  askAgentAboutIssue: (alias: string, title: string, detail: string) => void;
  openModal: (modal: ActiveModal) => void;
  closeModal: () => void;
  setAssistBusy: (alias: string, busy: boolean) => void;
  setQuickFixRunning: (running: boolean) => void;
  setHelpSending: (sending: boolean) => void;
  setRelayCustomersLoading: (loading: boolean) => void;
  setAssistAuditLoading: (loading: boolean) => void;
  clearProvisionState: () => void;
  pushToast: (text: string, isError?: boolean, undoTrashDir?: string) => void;
  dismissToast: (id: number) => void;
}

let nextLocalId = 1;
const uid = () => nextLocalId++;

const DEFAULT_ALERT_SETTINGS: AlertSettings = {
  desktop_enabled: true,
  notify_warning: true,
  cooldown_mins: 30,
  thresholds: {
    disk_warn_pct: 80,
    disk_crit_pct: 90,
    mem_avail_warn_pct: 10,
    mem_avail_crit_pct: 5,
    offline_grace_secs: 45,
  },
  wecom_webhook: "",
  dingtalk_webhook: "",
  dingtalk_secret: "",
  feishu_webhook: "",
  feishu_secret: "",
};

const DEFAULT_VENDOR_STATE: VendorRuntimeState = {
  mode: "Customer",
  operator: null,
  customer_binding: null,
  customers: { customers: [] },
};

export const useAppStore = create<AppState>((set, get) => ({
  hydrated: false,
  nodeOrder: [],
  nodes: {},
  selectedAlias: null,
  activeTab: "overview",
  viewMode: "simple",
  historyRange: "Min30",
  timelineEvents: [],
  alertSettings: DEFAULT_ALERT_SETTINGS,
  alertTestFeedback: null,
  vendorState: DEFAULT_VENDOR_STATE,
  relayStatus: { type: "Inactive" },
  onlineRelayCustomers: null,
  relayCustomersLoading: false,
  assistBusy: {},
  assistAuditView: null,
  assistAuditLoading: false,
  quickFixRunning: false,
  quickFixResult: null,
  helpSending: false,
  helpResult: null,
  provisionProgress: null,
  provisionResult: null,
  uiPrefs: {
    is_light: true,
    glass_alpha: 0.86,
    show_agent_in_customer_mode: false,
    preferred_view_mode: null,
  },
  providerPresets: [],
  logDrawer: {
    open: false,
    alias: "",
    containerId: "",
    containerName: "",
    lines: [],
    error: null,
    filter: "",
    paused: false,
  },
  agentOpen: false,
  agentSettingsOpen: false,
  agentSettings: {
    preset: "deepseek",
    base_url: "https://api.deepseek.com/v1",
    model: "deepseek-chat",
    proxy: "",
  },
  agentKeyConfigured: false,
  agentBusy: false,
  agentItems: [],
  activeModal: null,
  toasts: [],

  hydrate: (snap) => {
    const firstAlias = snap.node_order[0] ?? null;
    const savedView = snap.ui_prefs.preferred_view_mode;
    const defaultViewMode: ViewMode =
      savedView === "simple" || savedView === "pro"
        ? savedView
        : snap.vendor_state.mode === "Operator"
          ? "pro"
          : "simple";
    set({
      hydrated: true,
      nodeOrder: snap.node_order,
      nodes: snap.nodes,
      selectedAlias: get().selectedAlias && snap.nodes[get().selectedAlias!]
        ? get().selectedAlias
        : firstAlias,
      viewMode: defaultViewMode,
      timelineEvents: snap.timeline_events,
      alertSettings: snap.alert_settings,
      vendorState: snap.vendor_state,
      relayStatus: snap.relay_status,
      agentSettings: snap.agent_settings,
      agentKeyConfigured: snap.agent_key_configured,
      agentBusy: snap.agent_busy,
      uiPrefs: snap.ui_prefs,
      providerPresets: snap.provider_presets,
    });
    if (firstAlias) {
      api.sendBackend({ type: "SetActiveNode", data: { alias: firstAlias } }).catch(() => {});
    }
  },

  applyNodeDerived: (upd: NodeDerivedUpdate) => {
    set((s) => {
      const existing = s.nodes[upd.alias];
      if (!existing) return s;
      return {
        nodes: {
          ...s.nodes,
          [upd.alias]: {
            ...existing,
            topology: upd.topology,
            quick_fixes: upd.quick_fixes,
          },
        },
      };
    });
  },

  applyBackendEvent: (ev: BackendEvent) => {
    const st = get();
    switch (ev.type) {
      case "ServersDiscovered": {
        const list = ev.data;
        const nextOrder = list.map((c) => c.alias);
        const nextNodes: Record<string, NodeSnapshotView> = {};
        for (const cfg of list) {
          const prev = st.nodes[cfg.alias];
          nextNodes[cfg.alias] = prev
            ? { ...prev, config: cfg }
            : {
                config: cfg,
                connection: { type: "Connecting" },
                sys_info: {
                  hostname: "",
                  os_name: "",
                  kernel: "",
                  arch: "",
                  cpu_model: "",
                  cpu_cores: 0,
                  uptime_secs: 0,
                },
                live_samples: [],
                range_samples: [],
                range_loaded: "Min30",
                docker: { available: false, version: null, error: null, containers: [] },
                topology: { containers: [], host_ports: [], native_services: [] },
                health: {
                  level: "Healthy",
                  headline: "正在采集状态...",
                  issues: [],
                  disk_days_to_full: null,
                },
                polling_mode: "Realtime",
                assist_status: { type: "Unknown" },
                quick_fixes: {},
              };
        }
        const selected =
          st.selectedAlias && nextNodes[st.selectedAlias]
            ? st.selectedAlias
            : nextOrder[0] ?? null;
        set({ nodeOrder: nextOrder, nodes: nextNodes, selectedAlias: selected });
        if (selected !== st.selectedAlias) {
          api.sendBackend({ type: "SetActiveNode", data: { alias: selected } }).catch(() => {});
        }
        break;
      }

      case "NodeConnectionChanged": {
        const { alias, state } = ev.data;
        set((s) => {
          const cur = s.nodes[alias];
          if (!cur) return s;
          return { nodes: { ...s.nodes, [alias]: { ...cur, connection: state } } };
        });
        break;
      }

      case "NodeHostUpdated": {
        const { alias, sys_info, metrics } = ev.data;
        set((s) => {
          const cur = s.nodes[alias];
          if (!cur) return s;
          const prevLast = cur.live_samples[cur.live_samples.length - 1];
          let samples: HostMetricsSample[];
          if (prevLast && metrics.timestamp_secs < prevLast.timestamp_secs) {
            // Drop stale replayed sample older than hydrated snapshot
            samples = cur.live_samples;
          } else if (prevLast && metrics.timestamp_secs === prevLast.timestamp_secs) {
            // Idempotent replacement if startup replay overlaps hydrated frame
            samples = [...cur.live_samples.slice(0, -1), metrics];
          } else if (cur.live_samples.length >= MAX_LIVE_SAMPLES) {
            samples = [...cur.live_samples.slice(1), metrics];
          } else {
            samples = [...cur.live_samples, metrics];
          }
          return {
            nodes: {
              ...s.nodes,
              [alias]: { ...cur, sys_info, live_samples: samples },
            },
          };
        });
        break;
      }

      case "NodeDockerUpdated": {
        const { alias, docker } = ev.data;
        set((s) => {
          const cur = s.nodes[alias];
          if (!cur) return s;
          return { nodes: { ...s.nodes, [alias]: { ...cur, docker } } };
        });
        break;
      }

      case "NodeHealthUpdated": {
        const { alias, health } = ev.data;
        set((s) => {
          const cur = s.nodes[alias];
          if (!cur) return s;
          return { nodes: { ...s.nodes, [alias]: { ...cur, health } } };
        });
        break;
      }

      case "NodeHistoryLoaded": {
        const { alias, range, samples } = ev.data;
        set((s) => {
          const cur = s.nodes[alias];
          if (!cur) return s;
          if ((range === "Min30" || range === "Min5") && cur.live_samples.length === 0) {
            return { nodes: { ...s.nodes, [alias]: { ...cur, live_samples: samples } } };
          }
          return {
            nodes: {
              ...s.nodes,
              [alias]: { ...cur, range_samples: samples, range_loaded: range },
            },
          };
        });
        break;
      }

      case "TimelineEventsUpdated":
        set({ timelineEvents: ev.data });
        break;

      case "AlertSettingsLoaded":
        set({ alertSettings: ev.data });
        break;

      case "AlertTestResult":
        set({ alertTestFeedback: { ok: ev.data.ok, message: ev.data.message } });
        st.pushToast(`${ev.data.channel}: ${ev.data.message}`, !ev.data.ok);
        break;

      case "VendorStateUpdated": {
        const savedView = st.uiPrefs.preferred_view_mode;
        if (savedView !== "simple" && savedView !== "pro") {
          set({
            vendorState: ev.data,
            viewMode: ev.data.mode === "Operator" ? "pro" : "simple",
          });
        } else {
          set({ vendorState: ev.data });
        }
        break;
      }

      case "NodePollingModeChanged": {
        const { alias, mode } = ev.data;
        set((s) => {
          const cur = s.nodes[alias];
          if (!cur) return s;
          return { nodes: { ...s.nodes, [alias]: { ...cur, polling_mode: mode } } };
        });
        break;
      }

      case "RemoteAssistStatusUpdated": {
        const { alias, status } = ev.data;
        set((s) => {
          const cur = s.nodes[alias];
          if (!cur) return s;
          return { nodes: { ...s.nodes, [alias]: { ...cur, assist_status: status } } };
        });
        break;
      }

      case "RemoteAssistActionFinished": {
        const { alias, ok, message } = ev.data;
        set((s) => ({ assistBusy: { ...s.assistBusy, [alias]: false } }));
        st.pushToast(message, !ok);
        break;
      }

      case "RemoteAssistAuditLoaded":
        set({ assistAuditView: ev.data, assistAuditLoading: false });
        break;

      case "RelayTunnelStatusChanged":
        set({ relayStatus: ev.data });
        break;

      case "OnlineRelayCustomersLoaded":
        set({ onlineRelayCustomers: ev.data, relayCustomersLoading: false });
        break;

      case "QuickFixFinished":
        set({ quickFixRunning: false, quickFixResult: ev.data });
        break;

      case "HelpRequestFinished":
        set({ helpSending: false, helpResult: ev.data });
        break;

      case "ContainerLogBatch": {
        const { alias, container_id, lines } = ev.data;
        set((s) => {
          const d = s.logDrawer;
          if (!d.open || d.paused || d.alias !== alias || d.containerId !== container_id) {
            return s;
          }
          const combined = [...d.lines, ...lines];
          const trimmed =
            combined.length > MAX_LOG_LINES
              ? combined.slice(combined.length - MAX_LOG_LINES)
              : combined;
          return { logDrawer: { ...d, lines: trimmed, error: null } };
        });
        break;
      }

      case "ContainerLogError": {
        const { alias, container_id, error } = ev.data;
        set((s) => {
          const d = s.logDrawer;
          if (!d.open || d.alias !== alias || d.containerId !== container_id) return s;
          return { logDrawer: { ...d, error } };
        });
        break;
      }

      case "ProvisionProgress":
        set({ provisionProgress: ev.data });
        break;

      case "ProvisionFinished": {
        const res = ev.data.result;
        set({ provisionProgress: null, provisionResult: res });
        const modal = get().activeModal;
        const agentReqId =
          modal?.kind === "addServer" ? modal.prefill?.agentRequestId : undefined;
        if (agentReqId !== undefined) {
          api.sendAgent({
            type: "AddServerResult",
            data: { request_id: agentReqId, result: res },
          }).catch(() => {});
        }
        if ("Ok" in res) {
          st.pushToast(res.Ok, false);
        }
        break;
      }

      case "ServerDeleted": {
        const res = ev.data.result;
        if ("Ok" in res) {
          st.pushToast(res.Ok.message, false, res.Ok.trash_dir);
          if (get().activeModal?.kind === "deleteServer") {
            set({ activeModal: null });
          }
        } else {
          st.pushToast(`删除失败: ${res.Err}`, true);
        }
        break;
      }

      case "ServerRestored": {
        const res = ev.data.result;
        if ("Ok" in res) {
          st.pushToast(res.Ok, false);
        } else {
          st.pushToast(`恢复失败: ${res.Err}`, true);
        }
        break;
      }

      case "Agent":
        applyAgentEvent(ev.data, set, get);
        break;
    }
  },

  selectNode: (alias) => {
    set({ selectedAlias: alias });
    api.sendBackend({ type: "SetActiveNode", data: { alias } }).catch(() => {});
    const range = get().historyRange;
    if (range === "Hours24" || range === "Days7") {
      api.sendBackend({ type: "RequestNodeHistory", data: { alias, range } }).catch(() => {});
    }
  },

  setActiveTab: (tab) => set({ activeTab: tab }),
  setViewMode: (mode) => {
    set({ viewMode: mode });
    get().updateUiPrefs({ preferred_view_mode: mode });
  },

  setHistoryRange: (range) => {
    set({ historyRange: range });
    const alias = get().selectedAlias;
    if (alias && (range === "Hours24" || range === "Days7")) {
      api.sendBackend({ type: "RequestNodeHistory", data: { alias, range } }).catch(() => {});
    }
  },

  updateUiPrefs: (patch) => {
    const next = { ...get().uiPrefs, ...patch };
    next.glass_alpha = Math.min(0.98, Math.max(0.42, next.glass_alpha));
    set({ uiPrefs: next });
    api.saveUiPrefs(next).catch(() => {});
  },

  openLogDrawer: (alias, containerId, containerName) => {
    set({
      logDrawer: {
        open: true,
        alias,
        containerId,
        containerName,
        lines: [],
        error: null,
        filter: "",
        paused: false,
      },
    });
    api
      .sendBackend({
        type: "StartContainerLogs",
        data: { alias, container_id: containerId, container_name: containerName },
      })
      .catch(() => {});
  },

  closeLogDrawer: () => {
    set((s) => ({ logDrawer: { ...s.logDrawer, open: false } }));
    api.sendBackend({ type: "StopContainerLogs" }).catch(() => {});
  },

  setLogFilter: (filter) => set((s) => ({ logDrawer: { ...s.logDrawer, filter } })),
  toggleLogPaused: () => set((s) => ({ logDrawer: { ...s.logDrawer, paused: !s.logDrawer.paused } })),
  clearLogs: () => set((s) => ({ logDrawer: { ...s.logDrawer, lines: [] } })),

  setAgentOpen: (open) => set({ agentOpen: open }),
  setAgentSettingsOpen: (open) => set({ agentSettingsOpen: open }),

  sendAgentPrompt: (text) => {
    const trimmed = text.trim();
    if (!trimmed) return;
    set((s) => ({
      agentOpen: true,
      agentSettingsOpen: false,
      agentItems: [...s.agentItems, { kind: "user", id: uid(), text: trimmed }],
    }));
    api.sendAgent({ type: "Prompt", data: { text: trimmed } }).catch(() => {});
  },

  decideAgentConfirm: (requestId, approve) => {
    let shouldSend = false;
    set((s) => ({
      agentItems: s.agentItems.map((it) => {
        if (it.kind !== "confirm" || it.req.request_id !== requestId || it.decided !== null) {
          return it;
        }
        if (approve && it.req.risk === "High" && !it.armed) {
          return { ...it, armed: true };
        }
        shouldSend = true;
        return { ...it, decided: approve };
      }),
    }));
    if (shouldSend) {
      api.sendAgent({ type: "Confirm", data: { request_id: requestId, approve } }).catch(() => {});
    }
  },

  toggleAgentToolExpand: (callId) => {
    set((s) => ({
      agentItems: s.agentItems.map((it) =>
        it.kind === "tool" && it.call_id === callId ? { ...it, expanded: !it.expanded } : it
      ),
    }));
  },

  toggleAgentConfirmRaw: (requestId) => {
    set((s) => ({
      agentItems: s.agentItems.map((it) =>
        it.kind === "confirm" && it.req.request_id === requestId
          ? { ...it, showRawCmd: !it.showRawCmd }
          : it
      ),
    }));
  },

  resetAgentChat: () => {
    set({ agentItems: [], agentBusy: false });
    api.sendAgent({ type: "Reset" }).catch(() => {});
  },

  askAgentAboutIssue: (alias, title, detail) => {
    const prompt = `请帮我排查服务器「${alias}」当前异常：「${title}」。详情：${detail}。请先用只读工具核实情况，给出原因和建议的处理方式。`;
    get().sendAgentPrompt(prompt);
  },

  openModal: (modal) => {
    if (modal?.kind === "quickFix") {
      set({ activeModal: modal, quickFixRunning: false, quickFixResult: null });
    } else if (modal?.kind === "help") {
      set({ activeModal: modal, helpSending: false, helpResult: null });
    } else if (modal?.kind === "addServer") {
      set({ activeModal: modal, provisionProgress: null, provisionResult: null });
    } else if (modal?.kind === "alertSettings") {
      set({ activeModal: modal, alertTestFeedback: null });
    } else if (modal?.kind === "assistAudit") {
      set({ activeModal: modal, assistAuditView: null, assistAuditLoading: true });
      api
        .sendBackend({ type: "FetchRemoteAssistAudit", data: { alias: modal.alias } })
        .catch(() => {});
    } else {
      set({ activeModal: modal });
    }
  },

  closeModal: () => {
    const modal = get().activeModal;
    if (
      modal?.kind === "addServer" &&
      modal.prefill?.agentRequestId !== undefined &&
      get().provisionResult === null
    ) {
      api
        .sendAgent({
          type: "AddServerResult",
          data: {
            request_id: modal.prefill.agentRequestId,
            result: { Err: "用户取消了添加服务器弹窗" },
          },
        })
        .catch(() => {});
    }
    set({ activeModal: null });
  },

  setAssistBusy: (alias, busy) =>
    set((s) => ({ assistBusy: { ...s.assistBusy, [alias]: busy } })),
  setQuickFixRunning: (running) => set({ quickFixRunning: running }),
  setHelpSending: (sending) => set({ helpSending: sending }),
  setRelayCustomersLoading: (loading) => set({ relayCustomersLoading: loading }),
  setAssistAuditLoading: (loading) => set({ assistAuditLoading: loading }),
  clearProvisionState: () => set({ provisionProgress: null, provisionResult: null }),

  pushToast: (text, isError = false, undoTrashDir) => {
    const id = uid();
    set((s) => ({
      toasts: [...s.toasts.slice(-3), { id, text, isError, undoTrashDir }],
    }));
    const ttl = undoTrashDir ? 12000 : 5000;
    setTimeout(() => {
      get().dismissToast(id);
    }, ttl);
  },

  dismissToast: (id) => {
    set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }));
  },
}));

function applyAgentEvent(
  ev: AgentEvent,
  set: (partial: Partial<AppState> | ((s: AppState) => Partial<AppState>)) => void,
  get: () => AppState
) {
  switch (ev.type) {
    case "SettingsLoaded":
      set({
        agentSettings: ev.data.settings,
        agentKeyConfigured: ev.data.key_configured,
      });
      break;
    case "AssistantText":
      set((s) => ({
        agentItems: [...s.agentItems, { kind: "assistant", id: uid(), text: ev.data.text }],
      }));
      break;
    case "ToolStarted":
      set((s) => ({
        agentItems: [
          ...s.agentItems,
          {
            kind: "tool",
            id: uid(),
            call_id: ev.data.call_id,
            title: ev.data.title,
            detail: ev.data.detail,
            output: null,
            ok: false,
            expanded: false,
          },
        ],
      }));
      break;
    case "ToolFinished":
      set((s) => ({
        agentItems: s.agentItems.map((it) =>
          it.kind === "tool" && it.call_id === ev.data.call_id
            ? { ...it, ok: ev.data.ok, output: ev.data.output }
            : it
        ),
      }));
      break;
    case "ConfirmRequest":
      set((s) => ({
        agentOpen: true,
        agentSettingsOpen: false,
        agentItems: [
          ...s.agentItems,
          {
            kind: "confirm",
            id: uid(),
            req: ev.data,
            decided: null,
            armed: false,
            showRawCmd: false,
          },
        ],
      }));
      break;
    case "OpenAddServer":
      get().openModal({
        kind: "addServer",
        prefill: {
          agentRequestId: ev.data.request_id,
          host: ev.data.host,
          port: ev.data.port,
          user: ev.data.user,
          alias: ev.data.alias ?? undefined,
          note: ev.data.note ?? undefined,
        },
      });
      break;
    case "Notice":
      set((s) => ({
        agentItems: [
          ...s.agentItems,
          { kind: "notice", id: uid(), text: ev.data.text, isError: ev.data.is_error },
        ],
      }));
      break;
    case "Busy":
      set((s) => ({
        agentBusy: ev.data,
        agentItems: ev.data
          ? s.agentItems
          : s.agentItems.map((it) =>
              it.kind === "confirm" && it.decided === null ? { ...it, decided: false } : it
            ),
      }));
      break;
    case "TurnFinished":
      break;
  }
}
