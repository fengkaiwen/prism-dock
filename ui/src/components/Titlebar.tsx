import React from "react";
import {
  Bell,
  Building2,
  Moon,
  Sparkles,
  Sun,
  SlidersHorizontal,
} from "lucide-react";
import { useAppStore } from "../stores/appStore";
import { winControls } from "../lib/ipc";

export const Titlebar: React.FC = () => {
  const uiPrefs = useAppStore((s) => s.uiPrefs);
  const updateUiPrefs = useAppStore((s) => s.updateUiPrefs);
  const viewMode = useAppStore((s) => s.viewMode);
  const setViewMode = useAppStore((s) => s.setViewMode);
  const vendorState = useAppStore((s) => s.vendorState);
  const nodes = useAppStore((s) => s.nodes);
  const agentOpen = useAppStore((s) => s.agentOpen);
  const setAgentOpen = useAppStore((s) => s.setAgentOpen);
  const agentBusy = useAppStore((s) => s.agentBusy);
  const agentKeyConfigured = useAppStore((s) => s.agentKeyConfigured);
  const openModal = useAppStore((s) => s.openModal);

  const abnormalCount = Object.values(nodes).filter(
    (n) => n.health.level !== "Healthy"
  ).length;

  const showAgentBtn =
    vendorState.mode === "Operator" ||
    !vendorState.customer_binding ||
    uiPrefs.show_agent_in_customer_mode ||
    agentKeyConfigured ||
    agentOpen;

  return (
    <header
      data-tauri-drag-region
      onDoubleClick={() => winControls.toggleMaximize()}
      className="glass-titlebar flex items-center justify-between gap-3 px-3.5 h-12 shrink-0"
    >
      {/* Left: Traffic Lights + Brand + View Mode */}
      <div className="flex items-center gap-3 min-w-0">
        <div className="flex items-center gap-2 shrink-0">
          <button
            type="button"
            title="隐藏到系统托盘"
            onClick={() => winControls.hideToTray()}
            className="w-3 h-3 rounded-full bg-[#ff5f57] hover:brightness-95 border border-black/15 cursor-pointer"
          />
          <button
            type="button"
            title="最小化"
            onClick={() => winControls.minimize()}
            className="w-3 h-3 rounded-full bg-[#febc2e] hover:brightness-95 border border-black/15 cursor-pointer"
          />
          <button
            type="button"
            title="最大化 / 还原"
            onClick={() => winControls.toggleMaximize()}
            className="w-3 h-3 rounded-full bg-[#28c840] hover:brightness-95 border border-black/15 cursor-pointer"
          />
        </div>

        <div data-tauri-drag-region className="flex items-center gap-2 min-w-0">
          <span className="font-semibold text-[13.5px] tracking-tight truncate">
            PrismDock
          </span>
          <span
            className="text-[11px] px-2 py-0.5 rounded-full font-medium shrink-0"
            style={{
              background:
                vendorState.mode === "Operator"
                  ? "color-mix(in srgb, var(--data-5) 16%, transparent)"
                  : "color-mix(in srgb, var(--primary) 13%, transparent)",
              color:
                vendorState.mode === "Operator"
                  ? "var(--data-5)"
                  : "var(--primary)",
            }}
          >
            {vendorState.mode === "Operator"
              ? "运维模式"
              : vendorState.customer_binding
                ? `已绑定 · ${vendorState.customer_binding.profile.vendor_name}`
                : "客户/个人模式"}
          </span>
        </div>

        <div className="flex items-center rounded-lg p-0.5 border border-[var(--border)] bg-[rgba(var(--sec-rgb),0.45)] shrink-0">
          <button
            type="button"
            onClick={() => setViewMode("simple")}
            className={`px-2.5 py-0.5 text-[11.5px] rounded-md transition cursor-pointer ${
              viewMode === "simple"
                ? "bg-[var(--primary)] text-white font-medium shadow-xs"
                : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
            }`}
          >
            简洁视图
          </button>
          <button
            type="button"
            onClick={() => setViewMode("pro")}
            className={`px-2.5 py-0.5 text-[11.5px] rounded-md transition cursor-pointer ${
              viewMode === "pro"
                ? "bg-[var(--primary)] text-white font-medium shadow-xs"
                : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
            }`}
          >
            专业视图
          </button>
        </div>
      </div>

      {/* Right: Glass Alpha + Theme + Alerts + Vendor + AI Assistant */}
      <div className="flex items-center gap-2 shrink-0">
        <div
          className="hidden lg:flex items-center gap-1.5 px-2 py-1 rounded-lg border border-[var(--border)] bg-[rgba(var(--sec-rgb),0.3)]"
          title="调节液态毛玻璃透光度 (42% - 98%)"
        >
          <SlidersHorizontal className="w-3.5 h-3.5 text-[var(--fg-muted)]" />
          <input
            type="range"
            min={0.42}
            max={0.98}
            step={0.02}
            value={uiPrefs.glass_alpha}
            onChange={(e) =>
              updateUiPrefs({ glass_alpha: parseFloat(e.target.value) })
            }
            className="w-16 accent-[var(--primary)] cursor-pointer h-1"
          />
          <span className="text-[10.5px] text-[var(--fg-muted)] w-7 text-right font-mono-code">
            {Math.round(uiPrefs.glass_alpha * 100)}%
          </span>
        </div>

        <button
          type="button"
          title={uiPrefs.is_light ? "切换暗色模式" : "切换亮色模式"}
          onClick={() => updateUiPrefs({ is_light: !uiPrefs.is_light })}
          className="btn-ghost p-1.5 cursor-pointer"
        >
          {uiPrefs.is_light ? (
            <Moon className="w-3.5 h-3.5" />
          ) : (
            <Sun className="w-3.5 h-3.5 text-[#ffd60a]" />
          )}
        </button>

        <button
          type="button"
          onClick={() => openModal({ kind: "alertSettings" })}
          className="btn-ghost px-2.5 py-1 text-[12px] flex items-center gap-1.5 cursor-pointer relative"
          title="告警阈值与通知通道设置"
        >
          <Bell className="w-3.5 h-3.5" />
          <span className="hidden sm:inline">告警</span>
          {abnormalCount > 0 && (
            <span className="px-1.5 py-0 text-[10px] rounded-full bg-[var(--destructive)] text-white font-semibold">
              {abnormalCount}
            </span>
          )}
        </button>

        <button
          type="button"
          onClick={() => openModal({ kind: "vendorCenter" })}
          className="btn-ghost px-2.5 py-1 text-[12px] flex items-center gap-1.5 cursor-pointer"
          title="服务商绑定 / 运维模式 / 内网中继管理"
        >
          <Building2 className="w-3.5 h-3.5" />
          <span className="hidden md:inline">服务商</span>
        </button>

        {showAgentBtn && (
          <button
            type="button"
            onClick={() => setAgentOpen(!agentOpen)}
            className={`px-2.5 py-1 text-[12px] rounded-lg flex items-center gap-1.5 font-medium transition cursor-pointer ${
              agentOpen
                ? "bg-[var(--primary)] text-white shadow-sm"
                : "btn-ghost text-[var(--primary)]"
            }`}
          >
            <Sparkles className={`w-3.5 h-3.5 ${agentBusy ? "animate-spin" : ""}`} />
            <span>运维助手</span>
          </button>
        )}
      </div>
    </header>
  );
};
