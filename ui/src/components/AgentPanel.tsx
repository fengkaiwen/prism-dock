import React, { useEffect, useMemo, useRef, useState } from "react";
import { marked } from "marked";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Loader2,
  Send,
  Settings,
  ShieldAlert,
  Sparkles,
  Square,
  Trash2,
  Wrench,
  X,
} from "lucide-react";
import { useAppStore } from "../stores/appStore";
import { api, copyText } from "../lib/ipc";
import type { AgentSettings } from "../types/prism";

function escapeHtml(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function renderSafeMarkdown(md: string): string {
  // Escape raw HTML blocks before Markdown parsing so untrusted output cannot inject scripts
  const safeInput = md.replace(/<\/?[a-zA-Z][^>]*>/g, (m) => escapeHtml(m));
  return marked.parse(safeInput, { async: false, breaks: true, gfm: true }) as string;
}

const STARTER_PROMPTS = [
  "检查所有服务器当前健康状态并总结异常",
  "查看当前选中服务器占用磁盘最大的目录",
  "列出所有正在运行的 Docker 容器及端口",
];

export const AgentPanel: React.FC = () => {
  const open = useAppStore((s) => s.agentOpen);
  const setOpen = useAppStore((s) => s.setAgentOpen);
  const settingsOpen = useAppStore((s) => s.agentSettingsOpen);
  const setSettingsOpen = useAppStore((s) => s.setAgentSettingsOpen);
  const settings = useAppStore((s) => s.agentSettings);
  const keyConfigured = useAppStore((s) => s.agentKeyConfigured);
  const presets = useAppStore((s) => s.providerPresets);
  const busy = useAppStore((s) => s.agentBusy);
  const items = useAppStore((s) => s.agentItems);
  const sendPrompt = useAppStore((s) => s.sendAgentPrompt);
  const decideConfirm = useAppStore((s) => s.decideAgentConfirm);
  const toggleTool = useAppStore((s) => s.toggleAgentToolExpand);
  const toggleConfirmRaw = useAppStore((s) => s.toggleAgentConfirmRaw);
  const resetChat = useAppStore((s) => s.resetAgentChat);
  const pushToast = useAppStore((s) => s.pushToast);

  const [input, setInput] = useState("");
  const [draft, setDraft] = useState<AgentSettings>(settings);
  const [keyDraft, setKeyDraft] = useState("");
  const endRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setDraft(settings);
  }, [settings]);

  useEffect(() => {
    if (open && !settingsOpen) {
      endRef.current?.scrollIntoView({ behavior: "smooth" });
    }
  }, [open, settingsOpen, items.length]);

  const modelLabel = useMemo(() => {
    const m = settings.model.trim();
    if (!m) return "未配置模型";
    return m.length > 22 ? `${m.slice(0, 21)}…` : m;
  }, [settings.model]);

  if (!open) return null;

  const handleSend = () => {
    if (!input.trim() || busy) return;
    sendPrompt(input);
    setInput("");
  };

  const handleSaveSettings = () => {
    api
      .sendAgent({
        type: "SaveSettings",
        data: {
          settings: draft,
          api_key: keyDraft.trim() ? keyDraft.trim() : null,
        },
      })
      .catch(() => {});
    setKeyDraft("");
  };

  return (
    <aside className="w-[390px] xl:w-[430px] shrink-0 h-full border-l border-[var(--border)] bg-[rgba(var(--side-rgb),calc(var(--glass-alpha)*0.94))] flex flex-col">
      {/* Header */}
      <div className="px-3.5 py-2.5 border-b border-[var(--border)] flex items-center justify-between gap-2">
        <div className="flex items-center gap-2 min-w-0">
          <Sparkles className="w-4 h-4 text-[var(--primary)] shrink-0" />
          <div className="min-w-0">
            <div className="text-[13px] font-semibold leading-tight">运维助手</div>
            <div className="text-[10.5px] text-[var(--fg-muted)] font-mono-code truncate">
              {modelLabel} · {keyConfigured ? "Key 已配置" : "未填 Key"}
            </div>
          </div>
        </div>
        <div className="flex items-center gap-1 shrink-0">
          <button
            type="button"
            title="模型与 API Key 设置"
            onClick={() => setSettingsOpen(!settingsOpen)}
            className={`p-1.5 rounded-lg cursor-pointer ${
              settingsOpen ? "bg-[var(--primary)] text-white" : "btn-ghost"
            }`}
          >
            <Settings className="w-3.5 h-3.5" />
          </button>
          <button
            type="button"
            title="清空对话上下文"
            onClick={resetChat}
            className="btn-ghost p-1.5 cursor-pointer"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
          <button
            type="button"
            title="关闭助手面板"
            onClick={() => setOpen(false)}
            className="btn-ghost p-1.5 cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      {/* Settings View */}
      {settingsOpen ? (
        <div className="flex-1 overflow-y-auto p-3.5 space-y-3 text-[12px]">
          <div className="space-y-1.5">
            <label className="text-[11.5px] font-medium text-[var(--fg-secondary)]">
              厂商预设 (OpenAI 兼容协议)
            </label>
            <div className="flex flex-wrap gap-1.5">
              {presets.map((p) => (
                <button
                  key={p.id}
                  type="button"
                  onClick={() =>
                    setDraft((d) => ({
                      ...d,
                      preset: p.id,
                      base_url: p.id === "custom" ? d.base_url : p.base_url,
                      model: p.id === "custom" ? d.model : p.model,
                    }))
                  }
                  className={`px-2.5 py-1 rounded-lg text-[11.5px] cursor-pointer transition ${
                    draft.preset === p.id
                      ? "bg-[var(--primary)] text-white font-medium"
                      : "btn-ghost"
                  }`}
                >
                  {p.label}
                </button>
              ))}
            </div>
          </div>

          <div className="space-y-1">
            <label className="text-[11.5px] text-[var(--fg-secondary)]">Base URL</label>
            <input
              type="text"
              value={draft.base_url}
              onChange={(e) => setDraft({ ...draft, base_url: e.target.value })}
              placeholder="https://api.deepseek.com/v1"
              className="glass-input w-full px-2.5 py-1.5 text-[12px] font-mono-code"
            />
          </div>

          <div className="space-y-1">
            <label className="text-[11.5px] text-[var(--fg-secondary)]">
              模型名 (需支持 Function Calling)
            </label>
            <input
              type="text"
              value={draft.model}
              onChange={(e) => setDraft({ ...draft, model: e.target.value })}
              placeholder="deepseek-chat"
              className="glass-input w-full px-2.5 py-1.5 text-[12px] font-mono-code"
            />
          </div>

          <div className="space-y-1">
            <label className="text-[11.5px] text-[var(--fg-secondary)]">
              API Key{" "}
              {keyConfigured && (
                <span className="text-[var(--success)] ml-1">(已保存，留空保持不变)</span>
              )}
            </label>
            <input
              type="password"
              value={keyDraft}
              onChange={(e) => setKeyDraft(e.target.value)}
              placeholder={keyConfigured ? "••••••••（如需更换请重新输入）" : "sk-..."}
              className="glass-input w-full px-2.5 py-1.5 text-[12px] font-mono-code"
            />
            <p className="text-[10.5px] text-[var(--fg-muted)]">
              优先加密存入系统凭据库（Windows Credential Manager / macOS Keychain）。
            </p>
          </div>

          <div className="space-y-1">
            <label className="text-[11.5px] text-[var(--fg-secondary)]">
              HTTP 代理 (可选；国内直连接口留空自动直连)
            </label>
            <input
              type="text"
              value={draft.proxy}
              onChange={(e) => setDraft({ ...draft, proxy: e.target.value })}
              placeholder="如 http://127.0.0.1:7897 或填 direct 强制直连"
              className="glass-input w-full px-2.5 py-1.5 text-[12px] font-mono-code"
            />
          </div>

          <div className="flex items-center gap-2 pt-2">
            <button
              type="button"
              onClick={handleSaveSettings}
              className="btn-primary px-3.5 py-1.5 text-[12px] flex-1 cursor-pointer"
            >
              保存设置
            </button>
            <button
              type="button"
              onClick={() => {
                handleSaveSettings();
                setTimeout(() => {
                  api.sendAgent({ type: "TestConnection" }).catch(() => {});
                  setSettingsOpen(false);
                }, 120);
              }}
              className="btn-ghost px-3 py-1.5 text-[12px] cursor-pointer"
            >
              测试连通性
            </button>
          </div>
        </div>
      ) : (
        <>
          {/* Chat Messages */}
          <div className="flex-1 overflow-y-auto p-3 space-y-2.5 selectable">
            {items.length === 0 && (
              <div className="py-6 px-2 space-y-3 text-center">
                <Sparkles className="w-7 h-7 text-[var(--primary)] mx-auto opacity-80" />
                <div className="text-[13px] font-semibold">自然语言服务器运维助手</div>
                <p className="text-[11.5px] text-[var(--fg-muted)] leading-relaxed">
                  只读查询自动执行；任何容器重启、服务变更、shell 命令均会弹出白话确认卡；敏感凭据自动脱敏。
                </p>
                {!keyConfigured && (
                  <button
                    type="button"
                    onClick={() => setSettingsOpen(true)}
                    className="btn-primary px-3 py-1.5 text-[12px] cursor-pointer"
                  >
                    先配置 API Key
                  </button>
                )}
                <div className="space-y-1.5 pt-2 text-left">
                  {STARTER_PROMPTS.map((p) => (
                    <button
                      key={p}
                      type="button"
                      onClick={() => sendPrompt(p)}
                      className="w-full text-left text-[11.5px] px-2.5 py-2 rounded-lg btn-ghost cursor-pointer"
                    >
                      {p}
                    </button>
                  ))}
                </div>
              </div>
            )}

            {items.map((it) => {
              if (it.kind === "user") {
                return (
                  <div key={it.id} className="flex justify-end">
                    <div className="max-w-[85%] rounded-2xl rounded-br-sm px-3 py-2 text-[12.5px] bg-[var(--primary)] text-white whitespace-pre-wrap">
                      {it.text}
                    </div>
                  </div>
                );
              }

              if (it.kind === "assistant") {
                return (
                  <div
                    key={it.id}
                    className="glass-card px-3 py-2.5 agent-markdown"
                    dangerouslySetInnerHTML={{ __html: renderSafeMarkdown(it.text) }}
                  />
                );
              }

              if (it.kind === "notice") {
                return (
                  <div
                    key={it.id}
                    className="text-[11.5px] px-3 py-2 rounded-lg border"
                    style={{
                      borderColor: it.isError
                        ? "color-mix(in srgb, var(--destructive) 40%, transparent)"
                        : "color-mix(in srgb, var(--primary) 35%, transparent)",
                      background: it.isError
                        ? "color-mix(in srgb, var(--destructive) 10%, transparent)"
                        : "color-mix(in srgb, var(--primary) 8%, transparent)",
                      color: it.isError ? "var(--destructive)" : "var(--fg-secondary)",
                    }}
                  >
                    {it.text}
                  </div>
                );
              }

              if (it.kind === "tool") {
                const done = it.output !== null;
                return (
                  <div
                    key={it.id}
                    className="rounded-xl border border-[var(--border)] bg-[rgba(var(--sec-rgb),0.28)] overflow-hidden text-[11.5px]"
                  >
                    <button
                      type="button"
                      onClick={() => toggleTool(it.call_id)}
                      className="w-full px-2.5 py-2 flex items-center justify-between gap-2 text-left hover:bg-[rgba(var(--sec-rgb),0.45)] cursor-pointer"
                    >
                      <div className="flex items-center gap-1.5 min-w-0">
                        {done ? (
                          it.expanded ? (
                            <ChevronDown className="w-3.5 h-3.5 shrink-0 text-[var(--fg-muted)]" />
                          ) : (
                            <ChevronRight className="w-3.5 h-3.5 shrink-0 text-[var(--fg-muted)]" />
                          )
                        ) : (
                          <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin text-[var(--primary)]" />
                        )}
                        <Wrench className="w-3 h-3 shrink-0 text-[var(--fg-muted)]" />
                        <span className="font-medium truncate">{it.title}</span>
                      </div>
                      <span
                        className="text-[10.5px] shrink-0"
                        style={{
                          color: !done
                            ? "var(--primary)"
                            : it.ok
                              ? "var(--success)"
                              : "var(--destructive)",
                        }}
                      >
                        {!done ? "执行中..." : it.ok ? "完成" : "失败"}
                      </span>
                    </button>
                    {it.detail && (
                      <div className="px-3 pb-1.5 text-[10.5px] text-[var(--fg-muted)] font-mono-code truncate">
                        {it.detail}
                      </div>
                    )}
                    {it.expanded && it.output !== null && (
                      <div className="border-t border-[var(--border)] p-2.5 bg-[rgba(var(--code-rgb),0.9)] space-y-1.5">
                        <div className="flex justify-end">
                          <button
                            type="button"
                            onClick={async () => {
                              const ok = await copyText(it.output ?? "");
                              pushToast(ok ? "已复制工具完整输出" : "复制失败", !ok);
                            }}
                            className="btn-ghost px-2 py-0.5 text-[10.5px] flex items-center gap-1 cursor-pointer"
                          >
                            <Copy className="w-3 h-3" />
                            <span>复制全文</span>
                          </button>
                        </div>
                        <pre className="text-[11px] font-mono-code whitespace-pre-wrap break-all max-h-60 overflow-y-auto">
                          {it.output.length > 18000
                            ? `${it.output.slice(0, 9000)}\n...（已折叠中间部分，请点击复制全文）...\n${it.output.slice(-8000)}`
                            : it.output}
                        </pre>
                      </div>
                    )}
                  </div>
                );
              }

              // Confirm card
              const { req, decided, armed, showRawCmd } = it;
              const isHigh = req.risk === "High";
              return (
                <div
                  key={it.id}
                  className="glass-card p-3 space-y-2 text-[12px]"
                  style={{
                    borderColor: isHigh
                      ? "color-mix(in srgb, var(--destructive) 55%, var(--border))"
                      : "color-mix(in srgb, var(--warning) 50%, var(--border))",
                    background: isHigh
                      ? "color-mix(in srgb, var(--destructive) 8%, rgba(var(--card-rgb), 0.94))"
                      : "color-mix(in srgb, var(--warning) 6%, rgba(var(--card-rgb), 0.94))",
                  }}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 font-semibold">
                      {isHigh ? (
                        <ShieldAlert className="w-4 h-4 text-[var(--destructive)] shrink-0" />
                      ) : (
                        <AlertTriangle className="w-4 h-4 text-[var(--warning)] shrink-0" />
                      )}
                      <span>{req.title}</span>
                    </div>
                    <span className="text-[10.5px] font-mono-code px-1.5 py-0.5 rounded bg-[rgba(var(--sec-rgb),0.6)]">
                      {req.alias}
                    </span>
                  </div>

                  {req.reason && (
                    <div className="text-[11.5px] text-[var(--fg-secondary)]">
                      <span className="font-medium">原因：</span>
                      {req.reason}
                    </div>
                  )}

                  <div className="space-y-1 text-[11.5px] bg-[rgba(var(--sec-rgb),0.3)] rounded-lg p-2">
                    <div>
                      <span className="text-[var(--fg-muted)]">会做什么：</span>
                      {req.effect}
                    </div>
                    <div>
                      <span className="text-[var(--fg-muted)]">业务影响：</span>
                      {req.impact}
                    </div>
                    <div>
                      <span className="text-[var(--fg-muted)]">能否撤销：</span>
                      {req.reversible}
                    </div>
                  </div>

                  {req.risk_reasons.length > 0 && (
                    <div className="text-[11px] text-[var(--destructive)] font-medium">
                      ⚠ 高危风险：{req.risk_reasons.join("；")}
                    </div>
                  )}

                  <button
                    type="button"
                    onClick={() => toggleConfirmRaw(req.request_id)}
                    className="text-[11px] text-[var(--primary)] hover:underline cursor-pointer"
                  >
                    {showRawCmd ? "收起技术命令" : "查看底层技术命令"}
                  </button>
                  {showRawCmd && (
                    <pre className="p-2 rounded bg-[rgba(var(--code-rgb),0.95)] font-mono-code text-[11px] whitespace-pre-wrap break-all">
                      {req.command}
                    </pre>
                  )}

                  {decided === null ? (
                    <div className="flex items-center gap-2 pt-1">
                      <button
                        type="button"
                        onClick={() => decideConfirm(req.request_id, true)}
                        className={`${
                          isHigh ? "btn-danger" : "btn-primary"
                        } flex-1 py-1.5 px-3 text-[12px] cursor-pointer`}
                      >
                        {isHigh
                          ? armed
                            ? "再次点击确认执行高危操作"
                            : "我已了解风险，准备执行"
                          : "同意并执行"}
                      </button>
                      <button
                        type="button"
                        onClick={() => decideConfirm(req.request_id, false)}
                        className="btn-ghost py-1.5 px-3 text-[12px] cursor-pointer"
                      >
                        拒绝
                      </button>
                    </div>
                  ) : (
                    <div
                      className="text-[11.5px] font-medium flex items-center gap-1"
                      style={{
                        color: decided ? "var(--success)" : "var(--fg-muted)",
                      }}
                    >
                      <Check className="w-3.5 h-3.5" />
                      <span>{decided ? "已同意执行" : "已拒绝 / 取消"}</span>
                    </div>
                  )}
                </div>
              );
            })}
            <div ref={endRef} />
          </div>

          {/* Prompt Composer */}
          <div className="p-3 border-t border-[var(--border)] space-y-2">
            <div className="flex items-end gap-2">
              <textarea
                rows={2}
                value={input}
                onChange={(e) => setInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    handleSend();
                  }
                }}
                placeholder="用中文描述你想查询或执行的运维任务... (Enter 发送)"
                className="glass-input flex-1 px-2.5 py-2 text-[12.5px] resize-none"
              />
              {busy ? (
                <button
                  type="button"
                  onClick={() => api.sendAgent({ type: "Cancel" }).catch(() => {})}
                  className="btn-danger p-2.5 cursor-pointer shrink-0"
                  title="停止当前任务并终止远端进程组"
                >
                  <Square className="w-4 h-4" />
                </button>
              ) : (
                <button
                  type="button"
                  disabled={!input.trim()}
                  onClick={handleSend}
                  className="btn-primary p-2.5 cursor-pointer shrink-0"
                  title="发送"
                >
                  <Send className="w-4 h-4" />
                </button>
              )}
            </div>
          </div>
        </>
      )}
    </aside>
  );
};
