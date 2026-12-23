import React from "react";
import {
  ArrowRight,
  Box,
  CheckCircle2,
  Cpu,
  HardDrive,
  LifeBuoy,
  MemoryStick,
  Play,
  ScrollText,
  Sparkles,
  Wrench,
  AlertTriangle,
  XCircle,
} from "lucide-react";
import { useAppStore } from "../stores/appStore";
import { api, formatBytes, formatUptime, isNodeOnline } from "../lib/ipc";
import type { ContainerServiceInfo } from "../types/prism";
import { healthColor, healthLabel, TimelineSection } from "./HealthBanner";
import { RemoteAssistBar } from "./ProWorkspace";

function plainUsageHint(pct: number, kind: "cpu" | "mem" | "disk"): { text: string; color: string } {
  if (kind === "disk") {
    if (pct >= 90) return { text: "空间告急，建议立即清理", color: "var(--destructive)" };
    if (pct >= 80) return { text: "空间偏紧，注意及时清理", color: "var(--warning)" };
    return { text: "空间充足", color: "var(--success)" };
  }
  if (pct >= 88) return { text: "负载偏高，系统较繁忙", color: "var(--destructive)" };
  if (pct >= 70) return { text: "使用偏高，仍在正常范围", color: "var(--warning)" };
  return { text: "运行轻松平稳", color: "var(--success)" };
}

export const SimpleWorkspace: React.FC = () => {
  const selectedAlias = useAppStore((s) => s.selectedAlias);
  const node = useAppStore((s) =>
    s.selectedAlias ? s.nodes[s.selectedAlias] : undefined
  );
  const timelineEvents = useAppStore((s) => s.timelineEvents);
  const vendorState = useAppStore((s) => s.vendorState);
  const uiPrefs = useAppStore((s) => s.uiPrefs);
  const setViewMode = useAppStore((s) => s.setViewMode);
  const openModal = useAppStore((s) => s.openModal);
  const openLogDrawer = useAppStore((s) => s.openLogDrawer);
  const askAgentAboutIssue = useAppStore((s) => s.askAgentAboutIssue);

  if (!selectedAlias || !node) {
    return (
      <div className="flex-1 flex flex-col items-center justify-center p-8 text-center gap-3">
        <h2 className="text-[16px] font-semibold">还没有接入任何服务器</h2>
        <p className="text-[12.5px] text-[var(--fg-muted)] max-w-md">
          点击下方按钮，按向导填入服务器 IP 与一次性密码（或 .pem 密钥），10 秒内即可开始实时巡检。
        </p>
        <button
          type="button"
          onClick={() => openModal({ kind: "addServer" })}
          className="btn-primary px-4 py-2 text-[13px] cursor-pointer"
        >
          + 添加我的第一台服务器
        </button>
      </div>
    );
  }

  const online = isNodeOnline(node.connection);
  const latest = node.live_samples[node.live_samples.length - 1];
  const accent = healthColor(node.health.level);
  const showAgentAction =
    vendorState.mode === "Operator" ||
    !vendorState.customer_binding ||
    uiPrefs.show_agent_in_customer_mode;

  const HeroIcon =
    node.health.level === "Healthy"
      ? CheckCircle2
      : node.health.level === "Warning"
        ? AlertTriangle
        : XCircle;

  const [heroTitle, heroSub] =
    node.health.level === "Healthy"
      ? ["当前服务器运行一切正常", "各项核心硬件与应用均在健康范围内，无需干预。"]
      : node.health.level === "Warning"
        ? ["发现需要注意的预警项", "系统仍可运行，建议抽空点击下方一键处理或通知运维排查。"]
        : ["服务器存在异常，建议立即处理", "部分核心指标或应用出现故障，可先尝试下方一键修复或一键求助。"];

  const cpuPct = latest?.cpu_total_pct ?? 0;
  const memPct =
    latest && latest.mem_total_bytes > 0
      ? (latest.mem_used_bytes / latest.mem_total_bytes) * 100
      : 0;
  const rootDisk =
    latest?.disks.find((d) => d.mount_point === "/") ?? latest?.disks[0];
  const diskPct =
    rootDisk && rootDisk.total_bytes > 0
      ? (rootDisk.used_bytes / rootDisk.total_bytes) * 100
      : 0;

  const containers = node.topology.containers.length
    ? node.topology.containers
    : node.docker.containers;
  const groups = new Map<string, ContainerServiceInfo[]>();
  for (const c of containers) {
    const k = c.compose_project || `单应用:${c.name}`;
    const arr = groups.get(k) ?? [];
    arr.push(c);
    groups.set(k, arr);
  }

  return (
    <div className="flex-1 overflow-y-auto p-4 space-y-3.5 min-w-0">
      {/* 1. Traffic-light Hero Card */}
      <div
        className="glass-card p-4 space-y-3"
        style={{
          borderColor: `color-mix(in srgb, ${accent} 42%, var(--border))`,
          background: `color-mix(in srgb, ${accent} 6%, rgba(var(--card-rgb), 0.92))`,
        }}
      >
        <div className="flex items-start justify-between gap-3 flex-wrap">
          <div className="flex items-start gap-3 min-w-0">
            <HeroIcon className="w-7 h-7 shrink-0 mt-0.5" style={{ color: accent }} />
            <div className="min-w-0">
              <div className="flex items-center gap-2 flex-wrap">
                <h1 className="text-[17px] font-bold">{heroTitle}</h1>
                <span className="text-[11.5px] font-mono-code text-[var(--fg-muted)]">
                  {node.config.alias}
                </span>
              </div>
              <p className="text-[12.5px] text-[var(--fg-secondary)] mt-0.5">
                {node.health.headline || heroSub}
              </p>
              {node.sys_info.uptime_secs > 0 && (
                <p className="text-[11px] text-[var(--fg-muted)] mt-1">
                  已持续稳定运行 {formatUptime(node.sys_info.uptime_secs)} · {node.sys_info.os_name}
                </p>
              )}
            </div>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {showAgentAction && node.health.level !== "Healthy" && (
              <button
                type="button"
                onClick={() =>
                  askAgentAboutIssue(
                    node.config.alias,
                    node.health.headline,
                    node.health.issues[0]?.detail ?? ""
                  )
                }
                className="btn-ghost px-3 py-1.5 text-[12px] flex items-center gap-1.5 text-[var(--primary)] cursor-pointer"
              >
                <Sparkles className="w-3.5 h-3.5" />
                <span>让 AI 助手排查</span>
              </button>
            )}
            <button
              type="button"
              onClick={() => openModal({ kind: "help", alias: node.config.alias })}
              className="btn-primary px-3 py-1.5 text-[12px] flex items-center gap-1.5 cursor-pointer"
            >
              <LifeBuoy className="w-3.5 h-3.5" />
              <span>一键求助</span>
            </button>
          </div>
        </div>

        {/* Active Issues + Deterministic One-Click Fix Buttons */}
        {node.health.issues.length > 0 && (
          <div className="space-y-2 pt-1">
            {node.health.issues.map((issue) => {
              const ic = healthColor(issue.level);
              const plan = node.quick_fixes[issue.code];
              return (
                <div
                  key={issue.code}
                  className="rounded-xl px-3 py-2.5 flex items-center justify-between gap-3 flex-wrap"
                  style={{
                    background: `color-mix(in srgb, ${ic} 9%, rgba(var(--card-rgb), 0.7))`,
                    border: `1px solid color-mix(in srgb, ${ic} 30%, transparent)`,
                  }}
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5">
                      <span
                        className="text-[10.5px] font-semibold px-1.5 py-0.5 rounded"
                        style={{
                          background: `color-mix(in srgb, ${ic} 16%, transparent)`,
                          color: ic,
                        }}
                      >
                        {healthLabel(issue.level)}
                      </span>
                      <span className="font-semibold text-[12.5px]">{issue.title}</span>
                    </div>
                    <p className="text-[11.5px] text-[var(--fg-secondary)] mt-0.5">
                      {issue.detail}
                    </p>
                  </div>
                  {plan && (
                    <button
                      type="button"
                      onClick={() => openModal({ kind: "quickFix", plan })}
                      className="btn-primary px-3 py-1.5 text-[12px] flex items-center gap-1.5 shrink-0 cursor-pointer"
                    >
                      <Wrench className="w-3.5 h-3.5" />
                      <span>{plan.button_label}</span>
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* 2. Remote Assist Transparent Bar */}
      <RemoteAssistBar alias={node.config.alias} />

      {/* 3. Three Plain-Chinese Resource Cards */}
      <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
        {[
          {
            title: "处理器 (CPU)",
            icon: Cpu,
            pct: cpuPct,
            value: online && latest ? `${cpuPct.toFixed(0)}%` : "-",
            sub: latest ? `${node.sys_info.cpu_cores || "-"} 核 · 负载 ${latest.load_1.toFixed(2)}` : "等待采样",
            hint: plainUsageHint(cpuPct, "cpu"),
            action: null as React.ReactNode,
          },
          {
            title: "运行内存",
            icon: MemoryStick,
            pct: memPct,
            value: online && latest ? `${memPct.toFixed(0)}%` : "-",
            sub: latest
              ? `已用 ${formatBytes(latest.mem_used_bytes)} / 共 ${formatBytes(latest.mem_total_bytes)}`
              : "等待采样",
            hint: plainUsageHint(memPct, "mem"),
            action: null as React.ReactNode,
          },
          {
            title: `系统硬盘 (${rootDisk?.mount_point ?? "/"})`,
            icon: HardDrive,
            pct: diskPct,
            value: rootDisk ? `${diskPct.toFixed(0)}%` : "-",
            sub: rootDisk
              ? `剩余 ${formatBytes(rootDisk.avail_bytes)} / 共 ${formatBytes(rootDisk.total_bytes)}`
              : "等待采样",
            hint: plainUsageHint(diskPct, "disk"),
            action:
              rootDisk && diskPct >= 75 ? (
                <button
                  type="button"
                  onClick={async () => {
                    const plan = await api.buildQuickFixCleanDisk(
                      node.config.alias,
                      rootDisk.mount_point
                    );
                    openModal({ kind: "quickFix", plan });
                  }}
                  className="btn-ghost px-2 py-0.5 text-[11px] text-[var(--primary)] cursor-pointer"
                >
                  安全清理空间
                </button>
              ) : null,
          },
        ].map((card) => {
          const Icon = card.icon;
          return (
            <div key={card.title} className="glass-card p-3.5 space-y-2">
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-1.5 text-[12.5px] font-semibold">
                  <Icon className="w-4 h-4 text-[var(--primary)]" />
                  <span>{card.title}</span>
                </div>
                {card.action}
              </div>
              <div className="flex items-baseline justify-between">
                <span className="text-[24px] font-bold font-mono-code">{card.value}</span>
                <span className="text-[11.5px] font-medium" style={{ color: card.hint.color }}>
                  {card.hint.text}
                </span>
              </div>
              <div className="h-2 rounded-full bg-[rgba(var(--sec-rgb),0.7)] overflow-hidden">
                <div
                  className="h-full rounded-full transition-all"
                  style={{ width: `${Math.min(100, card.pct)}%`, background: card.hint.color }}
                />
              </div>
              <div className="text-[11px] text-[var(--fg-muted)]">{card.sub}</div>
            </div>
          );
        })}
      </div>

      {/* 4. Plain-Chinese Applications Section */}
      <div className="glass-card p-3.5 space-y-2.5">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-1.5 text-[13px] font-semibold">
            <Box className="w-4 h-4 text-[var(--primary)]" />
            <span>服务器上运行的应用 ({groups.size} 组)</span>
          </div>
          {!node.docker.available && (
            <span className="text-[11.5px] text-[var(--fg-muted)]">
              当前未检测到 Docker 容器应用
            </span>
          )}
        </div>

        {groups.size === 0 ? (
          <p className="text-[12px] text-[var(--fg-muted)] py-2">
            暂无容器化应用记录（可切换到专业视图查看宿主机原生端口和服务）。
          </p>
        ) : (
          <div className="grid grid-cols-1 md:grid-cols-2 gap-2.5">
            {Array.from(groups.entries()).map(([groupKey, items]) => {
              const isCompose = !groupKey.startsWith("单应用:");
              const title = isCompose ? groupKey : groupKey.replace("单应用:", "");
              const runningCount = items.filter((i) => i.state.toLowerCase() === "running").length;
              const stoppedItems = items.filter((i) => i.state.toLowerCase() !== "running");
              const allOk = runningCount === items.length;
              return (
                <div
                  key={groupKey}
                  className="glass-subtle p-3 flex flex-col justify-between gap-2"
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-1.5">
                        <span
                          className="w-2.5 h-2.5 rounded-full shrink-0"
                          style={{
                            background: allOk ? "var(--success)" : "var(--destructive)",
                          }}
                        />
                        <span className="font-semibold text-[13px] truncate">{title}</span>
                      </div>
                      <p className="text-[11.5px] text-[var(--fg-muted)] mt-0.5">
                        {allOk
                          ? `运行正常（共 ${items.length} 个服务全部在线）`
                          : `有 ${stoppedItems.length} 个服务已停止（运行中 ${runningCount}/${items.length}）`}
                      </p>
                    </div>

                    <div className="flex items-center gap-1.5 shrink-0">
                      {stoppedItems.length > 0 && (
                        <button
                          type="button"
                          onClick={async () => {
                            const plan = isCompose
                              ? await api.buildQuickFixStartCompose(
                                  node.config.alias,
                                  title,
                                  stoppedItems.map((x) => x.name),
                                  true
                                )
                              : await api.buildQuickFixStartContainer(
                                  node.config.alias,
                                  stoppedItems[0].name,
                                  true
                                );
                            openModal({ kind: "quickFix", plan });
                          }}
                          className="btn-primary px-2.5 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer"
                        >
                          <Play className="w-3 h-3" />
                          <span>一键启动</span>
                        </button>
                      )}
                      {items[0] && (
                        <button
                          type="button"
                          onClick={() =>
                            openLogDrawer(node.config.alias, items[0].id, items[0].name)
                          }
                          className="btn-ghost px-2 py-1 text-[11px] flex items-center gap-1 cursor-pointer"
                        >
                          <ScrollText className="w-3 h-3" />
                          <span>日志</span>
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* 5. Recent 24h Timeline */}
      <TimelineSection alias={node.config.alias} events={timelineEvents} />

      {/* 6. Link to Pro View */}
      <div className="glass-subtle px-4 py-2.5 flex items-center justify-between gap-2">
        <span className="text-[12px] text-[var(--fg-muted)]">
          想查看实时监控曲线、GPU 显存、网络连接端口或底层进程信息？
        </span>
        <button
          type="button"
          onClick={() => setViewMode("pro")}
          className="btn-ghost px-3 py-1 text-[12px] text-[var(--primary)] flex items-center gap-1 cursor-pointer shrink-0"
        >
          <span>切换到专业视图</span>
          <ArrowRight className="w-3.5 h-3.5" />
        </button>
      </div>
    </div>
  );
};
