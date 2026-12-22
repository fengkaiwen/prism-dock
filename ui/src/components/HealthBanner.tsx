import React from "react";
import { AlertTriangle, CheckCircle2, Clock, Sparkles, Wrench, XCircle } from "lucide-react";
import type { HealthLevel, NodeSnapshotView, TimelineEvent } from "../types/prism";
import { useAppStore } from "../stores/appStore";
import { formatTimeAgo } from "../lib/ipc";

export function healthColor(level: HealthLevel): string {
  switch (level) {
    case "Healthy":
      return "var(--success)";
    case "Warning":
      return "var(--warning)";
    case "Critical":
      return "var(--destructive)";
  }
}

export function healthLabel(level: HealthLevel): string {
  switch (level) {
    case "Healthy":
      return "正常";
    case "Warning":
      return "预警";
    case "Critical":
      return "异常";
  }
}

export const HealthBanner: React.FC<{
  node: NodeSnapshotView;
  showAgentAction: boolean;
}> = ({ node, showAgentAction }) => {
  const openModal = useAppStore((s) => s.openModal);
  const askAgentAboutIssue = useAppStore((s) => s.askAgentAboutIssue);
  const { health, quick_fixes } = node;
  const accent = healthColor(health.level);

  const Icon =
    health.level === "Healthy"
      ? CheckCircle2
      : health.level === "Warning"
        ? AlertTriangle
        : XCircle;

  return (
    <div
      className="glass-card p-3.5 space-y-2.5"
      style={{
        borderColor: `color-mix(in srgb, ${accent} 38%, var(--border))`,
      }}
    >
      <div className="flex items-center justify-between gap-2 flex-wrap">
        <div className="flex items-center gap-2 min-w-0">
          <Icon className="w-4 h-4 shrink-0" style={{ color: accent }} />
          <span
            className="text-[11px] font-semibold px-2 py-0.5 rounded-full shrink-0"
            style={{
              background: `color-mix(in srgb, ${accent} 16%, transparent)`,
              color: accent,
            }}
          >
            {healthLabel(health.level)}
          </span>
          <span className="text-[13px] font-medium truncate">{health.headline}</span>
        </div>

        <div className="flex items-center gap-2 shrink-0">
          {health.disk_days_to_full != null &&
            health.disk_days_to_full > 0 &&
            health.disk_days_to_full <= 30 && (
              <span
                className="text-[11px] px-2 py-0.5 rounded-full font-medium"
                style={{
                  background: "color-mix(in srgb, var(--warning) 16%, transparent)",
                  color: "var(--warning)",
                }}
              >
                {health.disk_days_to_full < 1
                  ? "系统盘预计 <1 天写满"
                  : `系统盘预计约 ${Math.round(health.disk_days_to_full)} 天写满`}
              </span>
            )}
          {showAgentAction && health.level !== "Healthy" && (
            <button
              type="button"
              onClick={() =>
                askAgentAboutIssue(
                  node.config.alias,
                  health.headline,
                  health.issues[0]?.detail ?? ""
                )
              }
              className="btn-ghost px-2.5 py-1 text-[11.5px] flex items-center gap-1 text-[var(--primary)] cursor-pointer"
            >
              <Sparkles className="w-3.5 h-3.5" />
              <span>让助手看看</span>
            </button>
          )}
        </div>
      </div>

      {health.issues.length > 0 && (
        <div className="space-y-1.5">
          {health.issues.slice(0, 6).map((issue) => {
            const ic = healthColor(issue.level);
            const plan = quick_fixes[issue.code];
            return (
              <div
                key={issue.code}
                className="rounded-lg px-3 py-2 flex items-start justify-between gap-3"
                style={{
                  background: `color-mix(in srgb, ${ic} 8%, transparent)`,
                  border: `1px solid color-mix(in srgb, ${ic} 28%, transparent)`,
                }}
              >
                <div className="min-w-0 space-y-0.5">
                  <div className="flex items-center gap-1.5">
                    <span
                      className="text-[10.5px] font-semibold px-1.5 py-0.2 rounded"
                      style={{
                        background: `color-mix(in srgb, ${ic} 16%, transparent)`,
                        color: ic,
                      }}
                    >
                      {healthLabel(issue.level)}
                    </span>
                    <span className="text-[12px] font-medium">{issue.title}</span>
                  </div>
                  <p className="text-[11.5px] text-[var(--fg-secondary)] selectable">
                    {issue.detail}
                  </p>
                </div>
                {plan && (
                  <button
                    type="button"
                    onClick={() => openModal({ kind: "quickFix", plan })}
                    className="btn-primary px-2.5 py-1 text-[11.5px] flex items-center gap-1 shrink-0 cursor-pointer"
                  >
                    <Wrench className="w-3 h-3" />
                    <span>{plan.button_label}</span>
                  </button>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};

export const TimelineSection: React.FC<{
  alias: string;
  events: TimelineEvent[];
}> = ({ alias, events }) => {
  const nodeEvents = events.filter((e) => e.alias === alias).slice(0, 20);
  return (
    <div className="glass-card p-3.5">
      <div className="flex items-center justify-between mb-2">
        <div className="flex items-center gap-1.5 text-[12.5px] font-semibold">
          <Clock className="w-3.5 h-3.5 text-[var(--primary)]" />
          <span>最近 24 小时事件时间线</span>
        </div>
        <span className="text-[11px] text-[var(--fg-muted)]">
          共 {nodeEvents.length} 条记录
        </span>
      </div>
      {nodeEvents.length === 0 ? (
        <p className="text-[12px] text-[var(--fg-muted)] py-2">
          过去 24 小时暂无异常或状态变更事件，运行平稳。
        </p>
      ) : (
        <div className="space-y-1.5 max-h-56 overflow-y-auto pr-1">
          {nodeEvents.map((ev) => {
            const c = healthColor(ev.level);
            return (
              <div
                key={ev.id}
                className="flex items-start gap-2.5 text-[12px] py-1.5 px-2.5 rounded-lg bg-[rgba(var(--sec-rgb),0.28)]"
              >
                <span
                  className="w-2 h-2 rounded-full mt-1.5 shrink-0"
                  style={{ background: c }}
                />
                <div className="min-w-0 flex-1">
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-medium truncate">{ev.title}</span>
                    <span className="text-[10.5px] font-mono-code text-[var(--fg-muted)] shrink-0">
                      {formatTimeAgo(ev.ts)}
                    </span>
                  </div>
                  {ev.detail && (
                    <p className="text-[11px] text-[var(--fg-muted)] mt-0.5 break-words">
                      {ev.detail}
                    </p>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
