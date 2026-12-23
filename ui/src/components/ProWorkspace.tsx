import React, { useEffect, useMemo, useState } from "react";
import {
  Activity,
  Box,
  Cpu,
  HardDrive,
  LifeBuoy,
  Network,
  Play,
  RefreshCw,
  ScrollText,
  Search,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  Wrench,
} from "lucide-react";
import { useAppStore } from "../stores/appStore";
import {
  api,
  connShortLabel,
  exposureBadgeText,
  formatBytes,
  formatPortMapping,
  formatRateBps,
  formatUptime,
  isNodeOnline,
  routeSummary,
} from "../lib/ipc";
import type {
  ContainerServiceInfo,
  FriendlySshError,
  HistoryRange,
  PortExposureKind,
} from "../types/prism";
import { MetricChart } from "./MetricChart";
import { HealthBanner, TimelineSection } from "./HealthBanner";

const RANGES: { key: HistoryRange; label: string }[] = [
  { key: "Min5", label: "5 分钟" },
  { key: "Min30", label: "30 分钟" },
  { key: "Hours24", label: "24 小时" },
  { key: "Days7", label: "7 天" },
];

export const RemoteAssistBar: React.FC<{ alias: string }> = ({ alias }) => {
  const node = useAppStore((s) => s.nodes[alias]);
  const vendorState = useAppStore((s) => s.vendorState);
  const relayStatus = useAppStore((s) => s.relayStatus);
  const assistBusy = useAppStore((s) => s.assistBusy[alias] ?? false);
  const setAssistBusy = useAppStore((s) => s.setAssistBusy);
  const openModal = useAppStore((s) => s.openModal);

  const profile =
    vendorState.mode === "Customer"
      ? vendorState.customer_binding?.profile
      : vendorState.operator?.profile;
  if (!node || !profile || !profile.vendor_id) return null;

  const st = node.assist_status;
  const enabled = st.type === "Enabled";
  const color =
    st.type === "Enabled"
      ? "var(--success)"
      : st.type === "Error"
        ? "var(--warning)"
        : "var(--fg-muted)";

  return (
    <div className="glass-subtle px-3.5 py-2 flex items-center justify-between gap-3 flex-wrap text-[12px]">
      <div className="flex items-center gap-2 min-w-0">
        <ShieldCheck className="w-4 h-4 shrink-0" style={{ color }} />
        <span className="font-medium truncate">
          服务商「{profile.vendor_name}」远程协助：
          {st.type === "Enabled"
            ? "已开启（可随时一键关闭）"
            : st.type === "Disabled"
              ? "已关闭（服务商无法登录）"
              : st.type === "Unknown"
                ? "正在检测授权状态..."
                : `检测失败 (${st.data})`}
        </span>
        {relayStatus.type === "Online" && (
          <span className="text-[10.5px] px-2 py-0.5 rounded-full bg-[color-mix(in_srgb,var(--success)_15%,transparent)] text-[var(--success)]">
            中继在线
          </span>
        )}
      </div>

      <div className="flex items-center gap-2 shrink-0">
        <button
          type="button"
          onClick={() => openModal({ kind: "assistAudit", alias })}
          className="btn-ghost px-2.5 py-1 text-[11.5px] cursor-pointer"
        >
          查看操作审计
        </button>
        <button
          type="button"
          disabled={assistBusy || !isNodeOnline(node.connection)}
          onClick={() => {
            setAssistBusy(alias, true);
            api
              .sendBackend({
                type: "ToggleRemoteAssist",
                data: { alias, enable: !enabled },
              })
              .catch(() => setAssistBusy(alias, false));
          }}
          className={`${enabled ? "btn-danger" : "btn-primary"} px-2.5 py-1 text-[11.5px] cursor-pointer`}
        >
          {assistBusy ? "处理中..." : enabled ? "一键撤销授权" : "开启远程协助"}
        </button>
      </div>
    </div>
  );
};

export const ProWorkspace: React.FC = () => {
  const selectedAlias = useAppStore((s) => s.selectedAlias);
  const node = useAppStore((s) =>
    s.selectedAlias ? s.nodes[s.selectedAlias] : undefined
  );
  const activeTab = useAppStore((s) => s.activeTab);
  const setActiveTab = useAppStore((s) => s.setActiveTab);
  const historyRange = useAppStore((s) => s.historyRange);
  const setHistoryRange = useAppStore((s) => s.setHistoryRange);
  const timelineEvents = useAppStore((s) => s.timelineEvents);
  const uiPrefs = useAppStore((s) => s.uiPrefs);
  const vendorState = useAppStore((s) => s.vendorState);
  const openLogDrawer = useAppStore((s) => s.openLogDrawer);
  const openModal = useAppStore((s) => s.openModal);

  const [friendlyErr, setFriendlyErr] = useState<FriendlySshError | null>(null);
  const [containerSearch, setContainerSearch] = useState("");
  const [portSearch, setPortSearch] = useState("");
  const [portFilter, setPortFilter] = useState<"ALL" | PortExposureKind | "NATIVE">("ALL");

  useEffect(() => {
    if (!node || isNodeOnline(node.connection) || node.connection.type === "Connecting") {
      setFriendlyErr(null);
      return;
    }
    let cancelled = false;
    api
      .translateConnErr(node.connection)
      .then((res) => {
        if (!cancelled) setFriendlyErr(res);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [node?.config.alias, node?.connection]);

  const chartSamples = useMemo(() => {
    if (!node) return [];
    if (historyRange === "Hours24" || historyRange === "Days7") {
      return node.range_loaded === historyRange && node.range_samples.length > 0
        ? node.range_samples
        : node.live_samples;
    }
    if (historyRange === "Min5") {
      const cutoff = Math.floor(Date.now() / 1000) - 300;
      const sliced = node.live_samples.filter((s) => s.timestamp_secs >= cutoff);
      return sliced.length > 1 ? sliced : node.live_samples;
    }
    return node.live_samples;
  }, [node, historyRange]);

  if (!selectedAlias || !node) {
    return (
      <div className="flex-1 flex flex-col items-center justify-center p-8 text-center gap-3">
        <Terminal className="w-10 h-10 text-[var(--primary)] opacity-75" />
        <h2 className="text-[16px] font-semibold">欢迎使用 PrismDock</h2>
        <p className="text-[12.5px] text-[var(--fg-muted)] max-w-md">
          纯 Rust 无侵入多服务器监控面板。在左侧选择服务器，或点击下方按钮一键配对新服务器。
        </p>
        <button
          type="button"
          onClick={() => openModal({ kind: "addServer" })}
          className="btn-primary px-4 py-2 text-[13px] cursor-pointer"
        >
          + 添加服务器
        </button>
      </div>
    );
  }

  const online = isNodeOnline(node.connection);
  const latest = node.live_samples[node.live_samples.length - 1];
  const memPct =
    latest && latest.mem_total_bytes > 0
      ? (latest.mem_used_bytes / latest.mem_total_bytes) * 100
      : 0;
  const rSummary = routeSummary(node.config);
  const showAgentAction =
    vendorState.mode === "Operator" ||
    !vendorState.customer_binding ||
    uiPrefs.show_agent_in_customer_mode;

  const containers = node.topology.containers.length
    ? node.topology.containers
    : node.docker.containers;

  const filteredContainers = containers.filter((c) => {
    if (!containerSearch.trim()) return true;
    const q = containerSearch.toLowerCase();
    return (
      c.name.toLowerCase().includes(q) ||
      c.image.toLowerCase().includes(q) ||
      (c.compose_project ?? "").toLowerCase().includes(q) ||
      c.main_process.toLowerCase().includes(q)
    );
  });

  const composeGroups = new Map<string, ContainerServiceInfo[]>();
  for (const c of filteredContainers) {
    const key = c.compose_project || "__standalone__";
    const arr = composeGroups.get(key) ?? [];
    arr.push(c);
    composeGroups.set(key, arr);
  }

  const allPorts = node.topology.host_ports;
  const filteredPorts = allPorts.filter((p) => {
    if (portFilter === "NATIVE" && p.owner_container_name != null) return false;
    if (portFilter !== "ALL" && portFilter !== "NATIVE" && p.exposure !== portFilter) {
      return false;
    }
    if (!portSearch.trim()) return true;
    const q = portSearch.toLowerCase();
    return (
      String(p.host_port ?? "").includes(q) ||
      p.process_name.toLowerCase().includes(q) ||
      (p.owner_container_name ?? "").toLowerCase().includes(q) ||
      p.service_hint.toLowerCase().includes(q) ||
      p.bind_addr.toLowerCase().includes(q)
    );
  });

  return (
    <div className="flex-1 overflow-y-auto p-4 space-y-3.5 min-w-0">
      {/* Node Header Card */}
      <div className="glass-card p-3.5 space-y-2.5">
        <div className="flex items-start justify-between gap-3 flex-wrap">
          <div className="min-w-0">
            <div className="flex items-center gap-2 flex-wrap">
              <h1 className="text-[16px] font-bold tracking-tight">
                {node.config.alias}
              </h1>
              <span
                className="text-[11px] font-medium px-2 py-0.5 rounded-full"
                style={{
                  background: online
                    ? "color-mix(in srgb, var(--success) 15%, transparent)"
                    : "color-mix(in srgb, var(--warning) 16%, transparent)",
                  color: online ? "var(--success)" : "var(--warning)",
                }}
              >
                {connShortLabel(node.connection)}
              </span>
              {node.docker.available && node.docker.version && (
                <span className="text-[11px] px-2 py-0.5 rounded-full bg-[color-mix(in_srgb,var(--data-1)_14%,transparent)] text-[var(--data-1)] font-mono-code">
                  Docker {node.docker.version}
                </span>
              )}
            </div>
            <div className="mt-1 flex items-center gap-2 flex-wrap text-[11.5px] text-[var(--fg-muted)] selectable">
              <span className="font-mono-code">
                {node.config.user}@{node.config.hostname}:{node.config.port}
              </span>
              {node.sys_info.os_name && (
                <>
                  <span>·</span>
                  <span>
                    {node.sys_info.os_name} ({node.sys_info.arch})
                  </span>
                </>
              )}
              {node.sys_info.cpu_cores > 0 && (
                <>
                  <span>·</span>
                  <span>{node.sys_info.cpu_cores} 核</span>
                </>
              )}
              {node.sys_info.uptime_secs > 0 && (
                <>
                  <span>·</span>
                  <span>运行 {formatUptime(node.sys_info.uptime_secs)}</span>
                </>
              )}
              {rSummary && (
                <>
                  <span>·</span>
                  <span className="text-[var(--data-1)]">{rSummary}</span>
                </>
              )}
            </div>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            <button
              type="button"
              onClick={() => openModal({ kind: "help", alias: node.config.alias })}
              className="btn-ghost px-2.5 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer"
            >
              <LifeBuoy className="w-3.5 h-3.5 text-[var(--primary)]" />
              <span>求助诊断</span>
            </button>
            <button
              type="button"
              onClick={() =>
                api
                  .sendBackend({
                    type: "ReconnectNode",
                    data: { alias: node.config.alias },
                  })
                  .catch(() => {})
              }
              className="btn-ghost px-2.5 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer"
            >
              <RefreshCw className="w-3.5 h-3.5" />
              <span>重连</span>
            </button>
          </div>
        </div>

        {/* Workspace Tab Bar + History Range Selector */}
        <div className="flex items-center justify-between gap-2 flex-wrap pt-1 border-t border-[var(--border)]">
          <div className="flex items-center gap-1">
            {(
              [
                { id: "overview", label: "硬件与趋势", icon: Activity },
                {
                  id: "containers",
                  label: `容器编排 (${containers.length})`,
                  icon: Box,
                },
                {
                  id: "ports",
                  label: `端口拓扑 (${allPorts.length})`,
                  icon: Network,
                },
              ] as const
            ).map((t) => {
              const Icon = t.icon;
              const isAct = activeTab === t.id;
              return (
                <button
                  key={t.id}
                  type="button"
                  onClick={() => setActiveTab(t.id)}
                  className={`px-3 py-1.5 text-[12px] rounded-lg flex items-center gap-1.5 transition cursor-pointer ${
                    isAct
                      ? "bg-[var(--primary)] text-white font-medium shadow-xs"
                      : "text-[var(--fg-secondary)] hover:bg-[rgba(var(--sec-rgb),0.5)]"
                  }`}
                >
                  <Icon className="w-3.5 h-3.5" />
                  <span>{t.label}</span>
                </button>
              );
            })}
          </div>

          {activeTab === "overview" && (
            <div className="flex items-center gap-1 rounded-lg p-0.5 border border-[var(--border)] bg-[rgba(var(--sec-rgb),0.35)]">
              {RANGES.map((r) => (
                <button
                  key={r.key}
                  type="button"
                  onClick={() => setHistoryRange(r.key)}
                  className={`px-2 py-0.5 text-[11px] rounded-md transition cursor-pointer ${
                    historyRange === r.key
                      ? "bg-[var(--primary)] text-white font-medium"
                      : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
                  }`}
                >
                  {r.label}
                </button>
              ))}
            </div>
          )}
        </div>
      </div>

      {/* Friendly Connection Error Card */}
      {friendlyErr && (
        <div
          className="glass-card p-3.5 space-y-2"
          style={{
            borderColor: "color-mix(in srgb, var(--destructive) 45%, var(--border))",
            background: "color-mix(in srgb, var(--destructive) 7%, rgba(var(--card-rgb), 0.92))",
          }}
        >
          <div className="flex items-start justify-between gap-3">
            <div className="flex items-start gap-2">
              <ShieldAlert className="w-4 h-4 text-[var(--destructive)] shrink-0 mt-0.5" />
              <div>
                <div className="font-semibold text-[13px]">{friendlyErr.title}</div>
                <p className="text-[12px] text-[var(--fg-secondary)] mt-0.5">
                  {friendlyErr.cause}
                </p>
              </div>
            </div>
            <div className="flex items-center gap-2 shrink-0">
              {node.connection.type === "HostKeyChanged" && (
                <button
                  type="button"
                  onClick={() => {
                    if (node.connection.type === "HostKeyChanged") {
                      api
                        .sendBackend({
                          type: "TrustNewHostKey",
                          data: {
                            alias: node.config.alias,
                            host: node.connection.data.host,
                            port: node.connection.data.port,
                          },
                        })
                        .catch(() => {});
                    }
                  }}
                  className="btn-danger px-2.5 py-1 text-[11.5px] cursor-pointer"
                >
                  我确认已重装，信任新指纹
                </button>
              )}
              {friendlyErr.action === "RePairServer" && (
                <button
                  type="button"
                  onClick={() =>
                    openModal({
                      kind: "addServer",
                      prefill: {
                        alias: node.config.alias,
                        host: node.config.hostname,
                        port: node.config.port,
                        user: node.config.user,
                        note: node.config.comment_note ?? undefined,
                        replaceExisting: true,
                      },
                    })
                  }
                  className="btn-primary px-2.5 py-1 text-[11.5px] cursor-pointer"
                >
                  一键重新配对
                </button>
              )}
              <button
                type="button"
                onClick={() =>
                  api
                    .sendBackend({
                      type: "ReconnectNode",
                      data: { alias: node.config.alias },
                    })
                    .catch(() => {})
                }
                className="btn-ghost px-2.5 py-1 text-[11.5px] cursor-pointer"
              >
                重试连接
              </button>
            </div>
          </div>
          {friendlyErr.next_steps.length > 0 && (
            <ul className="list-disc pl-6 text-[11.5px] text-[var(--fg-secondary)] space-y-0.5">
              {friendlyErr.next_steps.map((s, i) => (
                <li key={i}>{s}</li>
              ))}
            </ul>
          )}
          <details className="text-[11px] text-[var(--fg-muted)]">
            <summary className="cursor-pointer">查看底层原始错误详情</summary>
            <pre className="mt-1 p-2 rounded bg-[rgba(var(--code-rgb),0.9)] font-mono-code whitespace-pre-wrap break-all selectable">
              {friendlyErr.raw_detail}
            </pre>
          </details>
        </div>
      )}

      {/* Remote Assist status bar (if vendor configured) */}
      <RemoteAssistBar alias={node.config.alias} />

      {/* TAB 1: OVERVIEW */}
      {activeTab === "overview" && (
        <div className="space-y-3.5">
          <HealthBanner node={node} showAgentAction={showAgentAction} />

          {/* 4 KPI Summary Cards */}
          <div className="grid grid-cols-2 xl:grid-cols-4 gap-3">
            <div className="glass-card p-3">
              <div className="flex items-center justify-between text-[11.5px] text-[var(--fg-muted)]">
                <span>CPU 占用</span>
                <Cpu className="w-3.5 h-3.5 text-[var(--data-2)]" />
              </div>
              <div className="text-[22px] font-bold font-mono-code mt-1">
                {latest ? `${latest.cpu_total_pct.toFixed(1)}%` : "-"}
              </div>
              <div className="text-[11px] text-[var(--fg-muted)] font-mono-code mt-0.5">
                {latest
                  ? `Load ${latest.load_1.toFixed(2)} / ${latest.load_5.toFixed(2)} / ${latest.load_15.toFixed(2)}`
                  : "等待采样"}
              </div>
            </div>

            <div className="glass-card p-3">
              <div className="flex items-center justify-between text-[11.5px] text-[var(--fg-muted)]">
                <span>内存使用</span>
                <Activity className="w-3.5 h-3.5 text-[var(--data-3)]" />
              </div>
              <div className="text-[22px] font-bold font-mono-code mt-1">
                {latest ? `${memPct.toFixed(1)}%` : "-"}
              </div>
              <div className="text-[11px] text-[var(--fg-muted)] font-mono-code mt-0.5">
                {latest
                  ? `${formatBytes(latest.mem_used_bytes)} / ${formatBytes(latest.mem_total_bytes)}`
                  : "等待采样"}
              </div>
            </div>

            <div className="glass-card p-3">
              <div className="flex items-center justify-between text-[11.5px] text-[var(--fg-muted)]">
                <span>网络实时吞吐</span>
                <Network className="w-3.5 h-3.5 text-[var(--data-1)]" />
              </div>
              <div className="text-[15px] font-bold font-mono-code mt-1.5">
                {latest ? `↓ ${formatRateBps(latest.net_rx_bps)}` : "-"}
              </div>
              <div className="text-[12px] font-mono-code text-[var(--data-3)] mt-0.5">
                {latest ? `↑ ${formatRateBps(latest.net_tx_bps)}` : "等待采样"}
              </div>
            </div>

            <div className="glass-card p-3">
              <div className="flex items-center justify-between text-[11.5px] text-[var(--fg-muted)]">
                <span>磁盘 I/O</span>
                <HardDrive className="w-3.5 h-3.5 text-[var(--data-4)]" />
              </div>
              <div className="text-[15px] font-bold font-mono-code mt-1.5">
                {latest ? `读 ${formatRateBps(latest.disk_read_bps)}` : "-"}
              </div>
              <div className="text-[12px] font-mono-code text-[var(--data-4)] mt-0.5">
                {latest ? `写 ${formatRateBps(latest.disk_write_bps)}` : "等待采样"}
              </div>
            </div>
          </div>

          {/* 2x2 Real-time Interactive Area Charts */}
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-3">
            <MetricChart
              title="CPU 与系统负载趋势"
              samples={chartSamples}
              kind="cpu"
              range={historyRange}
              isLight={uiPrefs.is_light}
            />
            <MetricChart
              title="内存与 Swap 趋势"
              samples={chartSamples}
              kind="memory"
              range={historyRange}
              isLight={uiPrefs.is_light}
            />
            <MetricChart
              title="物理网卡上下行吞吐"
              samples={chartSamples}
              kind="network"
              range={historyRange}
              isLight={uiPrefs.is_light}
            />
            <MetricChart
              title="磁盘块设备读写速率"
              samples={chartSamples}
              kind="disk"
              range={historyRange}
              isLight={uiPrefs.is_light}
            />
          </div>

          {/* Per-Core CPU Grid */}
          {latest && latest.cpu_per_core_pct.length > 0 && (
            <div className="glass-card p-3.5">
              <div className="flex items-center justify-between mb-2">
                <span className="text-[12.5px] font-semibold">
                  CPU 分核利用率 ({latest.cpu_per_core_pct.length} 核)
                </span>
                <span className="text-[11px] text-[var(--fg-muted)] truncate max-w-md">
                  {node.sys_info.cpu_model}
                </span>
              </div>
              <div className="grid grid-cols-4 sm:grid-cols-8 xl:grid-cols-12 gap-1.5">
                {latest.cpu_per_core_pct.map((pct, idx) => (
                  <div key={idx} className="glass-subtle px-2 py-1 text-center">
                    <div className="text-[10px] text-[var(--fg-muted)] font-mono-code">
                      #{idx}
                    </div>
                    <div className="text-[11px] font-semibold font-mono-code">
                      {pct.toFixed(0)}%
                    </div>
                    <div className="h-1 rounded-full bg-[rgba(var(--sec-rgb),0.7)] overflow-hidden mt-0.5">
                      <div
                        className="h-full"
                        style={{
                          width: `${Math.min(100, pct)}%`,
                          background:
                            pct > 85
                              ? "var(--destructive)"
                              : pct > 60
                                ? "var(--warning)"
                                : "var(--data-2)",
                        }}
                      />
                    </div>
                  </div>
                ))}
              </div>
            </div>
          )}

          {/* GPU Acceleration Cards */}
          {latest && latest.gpus.length > 0 && (
            <div className="space-y-3">
              <div className="grid grid-cols-1 lg:grid-cols-2 gap-3">
                {latest.gpus.map((gpu, idx) => {
                  const vramPct =
                    gpu.mem_total_bytes > 0
                      ? (gpu.mem_used_bytes / gpu.mem_total_bytes) * 100
                      : 0;
                  const gpuProcs = latest.gpu_processes.filter(
                    (p) => p.gpu_uuid === gpu.uuid || p.gpu_index === gpu.index
                  );
                  return (
                    <div key={gpu.uuid || idx} className="space-y-2.5">
                      <div className="glass-card p-3.5 space-y-2">
                        <div className="flex items-center justify-between gap-2">
                          <div>
                            <span className="text-[11px] px-1.5 py-0.5 rounded bg-[color-mix(in_srgb,var(--data-5)_16%,transparent)] text-[var(--data-5)] font-mono-code mr-1.5">
                              {gpu.vendor} #{gpu.index}
                            </span>
                            <span className="font-semibold text-[13px]">{gpu.name}</span>
                          </div>
                          <div className="text-[11.5px] font-mono-code text-[var(--fg-secondary)] flex gap-2">
                            {gpu.temp_c != null && <span>{gpu.temp_c.toFixed(0)}°C</span>}
                            {gpu.power_w != null && (
                              <span>
                                {gpu.power_w.toFixed(0)}W
                                {gpu.power_limit_w ? `/${gpu.power_limit_w.toFixed(0)}W` : ""}
                              </span>
                            )}
                            {gpu.fan_pct != null && <span>风扇 {gpu.fan_pct.toFixed(0)}%</span>}
                          </div>
                        </div>

                        <div className="grid grid-cols-2 gap-3 text-[11.5px]">
                          <div>
                            <div className="flex justify-between">
                              <span className="text-[var(--fg-muted)]">GPU 利用率</span>
                              <span className="font-mono-code font-semibold">
                                {(gpu.util_pct ?? 0).toFixed(0)}%
                              </span>
                            </div>
                            <div className="h-1.5 rounded-full bg-[rgba(var(--sec-rgb),0.7)] overflow-hidden mt-1">
                              <div
                                className="h-full"
                                style={{
                                  width: `${Math.min(100, gpu.util_pct ?? 0)}%`,
                                  background: "var(--data-5)",
                                }}
                              />
                            </div>
                          </div>
                          <div>
                            <div className="flex justify-between">
                              <span className="text-[var(--fg-muted)]">显存 (VRAM)</span>
                              <span className="font-mono-code font-semibold">
                                {formatBytes(gpu.mem_used_bytes)} / {formatBytes(gpu.mem_total_bytes)}
                              </span>
                            </div>
                            <div className="h-1.5 rounded-full bg-[rgba(var(--sec-rgb),0.7)] overflow-hidden mt-1">
                              <div
                                className="h-full"
                                style={{
                                  width: `${Math.min(100, vramPct)}%`,
                                  background: "var(--data-1)",
                                }}
                              />
                            </div>
                          </div>
                        </div>

                        {gpuProcs.length > 0 && (
                          <div className="pt-1.5 border-t border-[var(--border)] space-y-1">
                            <div className="text-[11px] text-[var(--fg-muted)]">
                              GPU 计算进程 ({gpuProcs.length})
                            </div>
                            {gpuProcs.map((gp) => {
                              const owner = gp.container_id
                                ? containers.find((c) =>
                                    c.id.startsWith(gp.container_id!.slice(0, 12))
                                  )?.name
                                : null;
                              return (
                                <div
                                  key={`${gp.pid}-${gp.process_name}`}
                                  className="flex items-center justify-between text-[11px] font-mono-code bg-[rgba(var(--sec-rgb),0.3)] px-2 py-1 rounded"
                                >
                                  <span className="truncate">
                                    PID {gp.pid} · {gp.process_name}
                                    {owner ? ` [${owner}]` : ""}
                                  </span>
                                  <span className="shrink-0 ml-2">
                                    {gp.used_mem_bytes ? formatBytes(gp.used_mem_bytes) : "-"}
                                  </span>
                                </div>
                              );
                            })}
                          </div>
                        )}
                      </div>

                      <MetricChart
                        title={`GPU #${gpu.index} 算力与显存趋势`}
                        samples={chartSamples}
                        kind="gpu"
                        gpuIndex={idx}
                        range={historyRange}
                        isLight={uiPrefs.is_light}
                      />
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {/* Disk Partitions & Network Interfaces */}
          {latest && (
            <div className="grid grid-cols-1 lg:grid-cols-2 gap-3">
              <div className="glass-card p-3.5 space-y-2">
                <div className="text-[12.5px] font-semibold">磁盘分区容量</div>
                {latest.disks.length === 0 ? (
                  <p className="text-[12px] text-[var(--fg-muted)]">暂无磁盘信息</p>
                ) : (
                  <div className="space-y-2">
                    {latest.disks.map((d) => {
                      const pct = d.total_bytes > 0 ? (d.used_bytes / d.total_bytes) * 100 : 0;
                      const barColor =
                        pct >= 90
                          ? "var(--destructive)"
                          : pct >= 80
                            ? "var(--warning)"
                            : "var(--data-2)";
                      return (
                        <div key={d.mount_point} className="space-y-1">
                          <div className="flex items-center justify-between text-[11.5px] gap-2">
                            <span className="font-mono-code font-medium truncate">
                              {d.mount_point}{" "}
                              <span className="text-[var(--fg-muted)] font-normal">
                                ({d.device})
                              </span>
                            </span>
                            <div className="flex items-center gap-2 shrink-0">
                              <span className="font-mono-code text-[var(--fg-secondary)]">
                                {formatBytes(d.used_bytes)} / {formatBytes(d.total_bytes)} (
                                {pct.toFixed(1)}%)
                              </span>
                              {pct >= 75 && (
                                <button
                                  type="button"
                                  onClick={async () => {
                                    const plan = await api.buildQuickFixCleanDisk(
                                      node.config.alias,
                                      d.mount_point
                                    );
                                    openModal({ kind: "quickFix", plan });
                                  }}
                                  className="btn-ghost px-1.5 py-0.5 text-[10.5px] text-[var(--primary)] cursor-pointer flex items-center gap-0.5"
                                >
                                  <Wrench className="w-2.5 h-2.5" />
                                  清理
                                </button>
                              )}
                            </div>
                          </div>
                          <div className="h-1.5 rounded-full bg-[rgba(var(--sec-rgb),0.7)] overflow-hidden">
                            <div
                              className="h-full rounded-full"
                              style={{ width: `${Math.min(100, pct)}%`, background: barColor }}
                            />
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>

              <div className="glass-card p-3.5 space-y-2">
                <div className="text-[12.5px] font-semibold">物理网卡明细</div>
                {latest.net_interfaces.length === 0 ? (
                  <p className="text-[12px] text-[var(--fg-muted)]">暂无网卡信息</p>
                ) : (
                  <div className="space-y-1.5">
                    {latest.net_interfaces.map((iface) => (
                      <div
                        key={iface.name}
                        className="flex items-center justify-between text-[11.5px] px-2.5 py-1.5 rounded-lg bg-[rgba(var(--sec-rgb),0.3)] font-mono-code"
                      >
                        <span className="font-semibold">{iface.name}</span>
                        <span className="text-[var(--data-1)]">
                          ↓ {formatRateBps(iface.rx_bps)}
                        </span>
                        <span className="text-[var(--data-3)]">
                          ↑ {formatRateBps(iface.tx_bps)}
                        </span>
                        <span className="text-[10.5px] text-[var(--fg-muted)]">
                          总计 {formatBytes(iface.total_rx_bytes + iface.total_tx_bytes)}
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          )}

          <TimelineSection alias={node.config.alias} events={timelineEvents} />
        </div>
      )}

      {/* TAB 2: CONTAINERS */}
      {activeTab === "containers" && (
        <div className="space-y-3">
          <div className="flex items-center justify-between gap-3 flex-wrap">
            <div className="relative flex-1 min-w-[220px] max-w-md">
              <Search className="w-3.5 h-3.5 text-[var(--fg-muted)] absolute left-2.5 top-1/2 -translate-y-1/2" />
              <input
                type="text"
                value={containerSearch}
                onChange={(e) => setContainerSearch(e.target.value)}
                placeholder="筛选容器名、Compose 项目、镜像或主进程..."
                className="glass-input w-full pl-8 pr-3 py-1.5 text-[12px]"
              />
            </div>
            {!node.docker.available && (
              <span className="text-[12px] text-[var(--warning)]">
                Docker 不可用：{node.docker.error ?? "未检测到 /var/run/docker.sock"}
              </span>
            )}
          </div>

          {filteredContainers.length === 0 ? (
            <div className="glass-card p-8 text-center text-[12.5px] text-[var(--fg-muted)]">
              {node.docker.available ? "当前无匹配容器" : "该服务器未运行 Docker 或无权限访问 docker.sock"}
            </div>
          ) : (
            Array.from(composeGroups.entries()).map(([proj, items]) => (
              <div key={proj} className="glass-card p-3.5 space-y-2.5">
                <div className="flex items-center justify-between">
                  <div className="flex items-center gap-2">
                    <Box className="w-4 h-4 text-[var(--primary)]" />
                    <span className="font-semibold text-[13px]">
                      {proj === "__standalone__" ? "独立容器" : `Compose 项目: ${proj}`}
                    </span>
                    <span className="text-[11px] text-[var(--fg-muted)]">
                      ({items.filter((i) => i.state.toLowerCase() === "running").length}/
                      {items.length} 运行中)
                    </span>
                  </div>
                </div>

                <div className="space-y-2">
                  {items.map((c) => {
                    const running = c.state.toLowerCase() === "running";
                    return (
                      <div
                        key={c.id}
                        className="rounded-xl p-3 border border-[var(--border)] bg-[rgba(var(--sec-rgb),0.25)] space-y-2"
                      >
                        <div className="flex items-start justify-between gap-2 flex-wrap">
                          <div className="min-w-0 space-y-0.5">
                            <div className="flex items-center gap-2 flex-wrap">
                              <span
                                className="w-2 h-2 rounded-full shrink-0"
                                style={{
                                  background: running
                                    ? "var(--success)"
                                    : "var(--destructive)",
                                }}
                              />
                              <span className="font-semibold text-[13px] selectable">
                                {c.name}
                              </span>
                              <span className="text-[10.5px] px-1.5 py-0.5 rounded bg-[color-mix(in_srgb,var(--primary)_13%,transparent)] text-[var(--primary)]">
                                {c.service_role}
                              </span>
                              <span className="text-[10.5px] px-1.5 py-0.5 rounded bg-[rgba(var(--sec-rgb),0.7)] text-[var(--fg-secondary)] font-mono-code">
                                {c.network_mode}
                              </span>
                              {c.oom_killed && (
                                <span className="text-[10.5px] px-1.5 py-0.5 rounded bg-[color-mix(in_srgb,var(--destructive)_18%,transparent)] text-[var(--destructive)] font-semibold">
                                  OOMKilled
                                </span>
                              )}
                              {c.restart_count > 0 && (
                                <span className="text-[10.5px] px-1.5 py-0.5 rounded bg-[color-mix(in_srgb,var(--warning)_16%,transparent)] text-[var(--warning)]">
                                  重启 {c.restart_count} 次
                                </span>
                              )}
                            </div>
                            <div className="text-[11px] text-[var(--fg-muted)] font-mono-code truncate selectable">
                              镜像: {c.image} · 主进程: {c.main_process || "-"} · 状态:{" "}
                              {c.status_text}
                            </div>
                          </div>

                          <div className="flex items-center gap-2 shrink-0">
                            {running && (
                              <div className="text-right text-[11px] font-mono-code mr-1">
                                <div>CPU {c.cpu_pct.toFixed(1)}%</div>
                                <div className="text-[var(--fg-muted)]">
                                  RAM {formatBytes(c.mem_usage_bytes)}
                                </div>
                              </div>
                            )}
                            {!running && (
                              <button
                                type="button"
                                onClick={async () => {
                                  const plan = await api.buildQuickFixStartContainer(
                                    node.config.alias,
                                    c.name,
                                    false
                                  );
                                  openModal({ kind: "quickFix", plan });
                                }}
                                className="btn-primary px-2.5 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer"
                              >
                                <Play className="w-3 h-3" />
                                <span>启动</span>
                              </button>
                            )}
                            <button
                              type="button"
                              onClick={() =>
                                openLogDrawer(node.config.alias, c.id, c.name)
                              }
                              className="btn-ghost px-2.5 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer"
                            >
                              <ScrollText className="w-3.5 h-3.5" />
                              <span>实时日志</span>
                            </button>
                          </div>
                        </div>

                        {c.ports.length > 0 && (
                          <div className="flex items-center gap-1.5 flex-wrap">
                            {c.ports.map((p, i) => {
                              const pCol =
                                p.exposure === "Public" || p.exposure === "HostNetworkPublic"
                                  ? "var(--data-4)"
                                  : p.exposure === "Loopback"
                                    ? "var(--data-1)"
                                    : "var(--fg-muted)";
                              return (
                                <span
                                  key={i}
                                  className="text-[10.5px] font-mono-code px-2 py-0.5 rounded-md border"
                                  style={{
                                    borderColor: `color-mix(in srgb, ${pCol} 35%, transparent)`,
                                    background: `color-mix(in srgb, ${pCol} 10%, transparent)`,
                                    color: pCol,
                                  }}
                                >
                                  [{exposureBadgeText(p.exposure)}] {formatPortMapping(p)}
                                </span>
                              );
                            })}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            ))
          )}
        </div>
      )}

      {/* TAB 3: PORTS TOPOLOGY */}
      {activeTab === "ports" && (
        <div className="space-y-3">
          <div className="flex items-center justify-between gap-2 flex-wrap">
            <div className="relative flex-1 min-w-[200px] max-w-sm">
              <Search className="w-3.5 h-3.5 text-[var(--fg-muted)] absolute left-2.5 top-1/2 -translate-y-1/2" />
              <input
                type="text"
                value={portSearch}
                onChange={(e) => setPortSearch(e.target.value)}
                placeholder="搜索端口号、进程、容器或服务..."
                className="glass-input w-full pl-8 pr-3 py-1.5 text-[12px]"
              />
            </div>

            <div className="flex items-center gap-1 flex-wrap">
              {(
                [
                  ["ALL", "全部"],
                  ["Public", "公网映射"],
                  ["HostNetworkPublic", "Host直出"],
                  ["Loopback", "本机回环"],
                  ["ContainerInternal", "容器内网"],
                  ["NATIVE", "宿主机原生"],
                ] as const
              ).map(([k, lbl]) => (
                <button
                  key={k}
                  type="button"
                  onClick={() => setPortFilter(k)}
                  className={`px-2.5 py-1 text-[11px] rounded-lg transition cursor-pointer ${
                    portFilter === k
                      ? "bg-[var(--primary)] text-white font-medium"
                      : "btn-ghost"
                  }`}
                >
                  {lbl}
                </button>
              ))}
            </div>
          </div>

          <div className="glass-card overflow-hidden">
            <div className="overflow-x-auto">
              <table className="w-full text-left border-collapse text-[12px]">
                <thead>
                  <tr className="border-b border-[var(--border)] bg-[rgba(var(--sec-rgb),0.35)] text-[11px] text-[var(--fg-muted)]">
                    <th className="py-2 px-3">协议与映射</th>
                    <th className="py-2 px-3">暴露级别</th>
                    <th className="py-2 px-3">归属容器 / 宿主机</th>
                    <th className="py-2 px-3">监听进程 (PID)</th>
                    <th className="py-2 px-3">服务识别</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--border)] selectable">
                  {filteredPorts.length === 0 ? (
                    <tr>
                      <td
                        colSpan={5}
                        className="py-8 text-center text-[var(--fg-muted)]"
                      >
                        暂无匹配的监听端口
                      </td>
                    </tr>
                  ) : (
                    filteredPorts.map((p, i) => {
                      const col =
                        p.exposure === "Public"
                          ? "var(--destructive)"
                          : p.exposure === "HostNetworkPublic"
                            ? "var(--data-4)"
                            : p.exposure === "Loopback"
                              ? "var(--data-1)"
                              : "var(--fg-muted)";
                      return (
                        <tr
                          key={`${p.protocol}-${p.bind_addr}-${p.host_port}-${i}`}
                          className="hover:bg-[rgba(var(--sec-rgb),0.22)]"
                        >
                          <td className="py-2 px-3 font-mono-code font-medium">
                            {formatPortMapping(p)}
                          </td>
                          <td className="py-2 px-3">
                            <span
                              className="text-[10.5px] px-2 py-0.5 rounded-full font-medium"
                              style={{
                                background: `color-mix(in srgb, ${col} 15%, transparent)`,
                                color: col,
                              }}
                            >
                              {exposureBadgeText(p.exposure)}
                            </span>
                          </td>
                          <td className="py-2 px-3">
                            {p.owner_container_name ? (
                              <span className="font-medium text-[var(--primary)]">
                                🐳 {p.owner_container_name}
                              </span>
                            ) : (
                              <span className="text-[var(--fg-secondary)]">宿主机原生服务</span>
                            )}
                          </td>
                          <td className="py-2 px-3 font-mono-code text-[11.5px]">
                            {p.process_name || "-"}
                            {p.pid ? (
                              <span className="text-[var(--fg-muted)]"> ({p.pid})</span>
                            ) : null}
                          </td>
                          <td className="py-2 px-3 text-[var(--fg-secondary)]">
                            {p.service_hint}
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
