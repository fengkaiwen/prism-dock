import React, { useState } from "react";
import {
  Plus,
  RefreshCw,
  RotateCw,
  Search,
  Server,
  Trash2,
  Wifi,
} from "lucide-react";
import { useAppStore } from "../stores/appStore";
import { api, connShortLabel, isNodeOnline, routeSummary } from "../lib/ipc";
import type { HealthLevel } from "../types/prism";

function healthDotColor(level: HealthLevel, online: boolean): string {
  if (!online && level === "Healthy") return "var(--warning)";
  if (level === "Critical") return "var(--destructive)";
  if (level === "Warning") return "var(--warning)";
  return "var(--success)";
}

export const Sidebar: React.FC = () => {
  const nodeOrder = useAppStore((s) => s.nodeOrder);
  const nodes = useAppStore((s) => s.nodes);
  const selectedAlias = useAppStore((s) => s.selectedAlias);
  const selectNode = useAppStore((s) => s.selectNode);
  const openModal = useAppStore((s) => s.openModal);
  const relayStatus = useAppStore((s) => s.relayStatus);
  const pushToast = useAppStore((s) => s.pushToast);

  const [query, setQuery] = useState("");

  const filtered = nodeOrder.filter((alias) => {
    if (!query.trim()) return true;
    const n = nodes[alias];
    const q = query.trim().toLowerCase();
    return (
      alias.toLowerCase().includes(q) ||
      n?.config.hostname.toLowerCase().includes(q) ||
      (n?.config.comment_note ?? "").toLowerCase().includes(q)
    );
  });

  const onlineCount = nodeOrder.filter((a) =>
    nodes[a] ? isNodeOnline(nodes[a].connection) : false
  ).length;

  return (
    <aside className="glass-sidebar w-64 shrink-0 flex flex-col h-full">
      {/* Header actions */}
      <div className="p-3 pb-2 space-y-2 border-b border-[var(--border)]">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-1.5 text-[12px] font-semibold text-[var(--fg-secondary)]">
            <Server className="w-3.5 h-3.5 text-[var(--primary)]" />
            <span>服务器节点</span>
            <span className="text-[11px] font-normal text-[var(--fg-muted)]">
              ({onlineCount}/{nodeOrder.length})
            </span>
          </div>
          <div className="flex items-center gap-1">
            <button
              type="button"
              title="重新加载 ~/.ssh/config"
              onClick={() => {
                api.sendBackend({ type: "ReloadSshConfig" }).catch(() => {});
                pushToast("已触发 ~/.ssh/config 重新扫描");
              }}
              className="btn-ghost p-1 cursor-pointer"
            >
              <RefreshCw className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              title="新增服务器（自动生成密钥并配对）"
              onClick={() => openModal({ kind: "addServer" })}
              className="btn-primary px-2 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer"
            >
              <Plus className="w-3.5 h-3.5" />
              <span>新增</span>
            </button>
          </div>
        </div>

        <div className="relative">
          <Search className="w-3.5 h-3.5 text-[var(--fg-muted)] absolute left-2.5 top-1/2 -translate-y-1/2" />
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="搜索节点名 / IP / 备注..."
            className="glass-input w-full pl-8 pr-2.5 py-1.5 text-[12px]"
          />
        </div>
      </div>

      {/* Node list */}
      <div className="flex-1 overflow-y-auto p-2 space-y-1.5">
        {filtered.length === 0 ? (
          <div className="p-4 text-center space-y-2">
            <p className="text-[12px] text-[var(--fg-muted)]">
              {nodeOrder.length === 0
                ? "尚未发现 SSH 服务器配置"
                : "没有匹配的节点"}
            </p>
            {nodeOrder.length === 0 && (
              <button
                type="button"
                onClick={() => openModal({ kind: "addServer" })}
                className="btn-primary px-3 py-1.5 text-[12px] cursor-pointer"
              >
                + 添加第一台服务器
              </button>
            )}
          </div>
        ) : (
          filtered.map((alias) => {
            const node = nodes[alias];
            if (!node) return null;
            const active = alias === selectedAlias;
            const online = isNodeOnline(node.connection);
            const latest = node.live_samples[node.live_samples.length - 1];
            const memPct =
              latest && latest.mem_total_bytes > 0
                ? (latest.mem_used_bytes / latest.mem_total_bytes) * 100
                : 0;
            const rSummary = routeSummary(node.config);

            return (
              <div
                key={alias}
                onClick={() => selectNode(alias)}
                className={`group rounded-xl p-2.5 cursor-pointer transition border ${
                  active
                    ? "border-[var(--primary)] shadow-xs"
                    : "border-transparent hover:border-[var(--border)]"
                }`}
                style={{
                  background: active
                    ? "color-mix(in srgb, var(--primary) 13%, rgba(var(--card-rgb), 0.85))"
                    : "rgba(var(--card-rgb), 0.55)",
                }}
              >
                <div className="flex items-start justify-between gap-1.5">
                  <div className="flex items-center gap-2 min-w-0">
                    <span
                      className="w-2.5 h-2.5 rounded-full shrink-0"
                      style={{
                        background: healthDotColor(node.health.level, online),
                        boxShadow: `0 0 6px ${healthDotColor(node.health.level, online)}`,
                      }}
                    />
                    <span className="font-semibold text-[12.5px] truncate">
                      {alias}
                    </span>
                  </div>
                  <div className="flex items-center gap-1 opacity-0 group-hover:opacity-100 transition shrink-0">
                    <button
                      type="button"
                      title="重新连接"
                      onClick={(e) => {
                        e.stopPropagation();
                        api
                          .sendBackend({ type: "ReconnectNode", data: { alias } })
                          .catch(() => {});
                      }}
                      className="p-1 rounded hover:bg-[rgba(var(--sec-rgb),0.7)] text-[var(--fg-muted)] hover:text-[var(--fg)] cursor-pointer"
                    >
                      <RotateCw className="w-3 h-3" />
                    </button>
                    <button
                      type="button"
                      title="删除节点"
                      onClick={(e) => {
                        e.stopPropagation();
                        openModal({ kind: "deleteServer", alias });
                      }}
                      className="p-1 rounded hover:bg-[rgba(220,38,38,0.14)] text-[var(--fg-muted)] hover:text-[var(--destructive)] cursor-pointer"
                    >
                      <Trash2 className="w-3 h-3" />
                    </button>
                  </div>
                </div>

                <div className="mt-1 flex items-center justify-between text-[11px] text-[var(--fg-muted)] gap-1">
                  <span className="truncate font-mono-code">
                    {node.config.user}@{node.config.hostname}
                  </span>
                  <span
                    className="shrink-0 font-medium"
                    style={{
                      color: online ? "var(--success)" : "var(--warning)",
                    }}
                  >
                    {connShortLabel(node.connection)}
                  </span>
                </div>

                {node.config.comment_note && (
                  <p className="mt-0.5 text-[10.5px] text-[var(--fg-muted)] truncate">
                    {node.config.comment_note}
                  </p>
                )}

                {rSummary && (
                  <p className="mt-0.5 text-[10px] text-[var(--data-1)] truncate">
                    {rSummary}
                  </p>
                )}

                {/* Mini CPU / RAM bars */}
                {online && latest && (
                  <div className="mt-2 grid grid-cols-2 gap-2">
                    <div>
                      <div className="flex justify-between text-[10px] text-[var(--fg-muted)]">
                        <span>CPU</span>
                        <span className="font-mono-code">
                          {latest.cpu_total_pct.toFixed(0)}%
                        </span>
                      </div>
                      <div className="h-1 rounded-full bg-[rgba(var(--sec-rgb),0.7)] overflow-hidden mt-0.5">
                        <div
                          className="h-full rounded-full transition-all"
                          style={{
                            width: `${Math.min(100, latest.cpu_total_pct)}%`,
                            background: "var(--data-2)",
                          }}
                        />
                      </div>
                    </div>
                    <div>
                      <div className="flex justify-between text-[10px] text-[var(--fg-muted)]">
                        <span>RAM</span>
                        <span className="font-mono-code">{memPct.toFixed(0)}%</span>
                      </div>
                      <div className="h-1 rounded-full bg-[rgba(var(--sec-rgb),0.7)] overflow-hidden mt-0.5">
                        <div
                          className="h-full rounded-full transition-all"
                          style={{
                            width: `${Math.min(100, memPct)}%`,
                            background: "var(--data-3)",
                          }}
                        />
                      </div>
                    </div>
                  </div>
                )}

                {node.polling_mode === "LowFreq" && (
                  <div className="mt-1.5">
                    <span className="text-[10px] px-1.5 py-0.5 rounded bg-[rgba(var(--sec-rgb),0.6)] text-[var(--fg-muted)]">
                      低频巡检 (60s)
                    </span>
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>

      {/* Footer Relay Status */}
      {relayStatus.type !== "Inactive" && (
        <div className="px-3 py-2 border-t border-[var(--border)] text-[11px] flex items-center gap-1.5">
          <Wifi
            className="w-3.5 h-3.5 shrink-0"
            style={{
              color:
                relayStatus.type === "Online"
                  ? "var(--success)"
                  : relayStatus.type === "Connecting"
                    ? "var(--primary)"
                    : "var(--destructive)",
            }}
          />
          <span className="truncate text-[var(--fg-secondary)]">
            {relayStatus.type === "Online"
              ? `内网中继在线 (${relayStatus.data.relay_host})`
              : relayStatus.type === "Connecting"
                ? `中继连接中 (${relayStatus.data.relay_host})...`
                : `中继异常: ${relayStatus.data}`}
          </span>
        </div>
      )}
    </aside>
  );
};
