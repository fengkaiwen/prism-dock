import React, { useState } from "react";
import {
  CheckCircle2,
  Copy,
  LifeBuoy,
  Loader2,
  Wrench,
  X,
  XCircle,
} from "lucide-react";
import { useAppStore } from "../stores/appStore";
import { api, copyText } from "../lib/ipc";

export const QuickFixModal: React.FC = () => {
  const activeModal = useAppStore((s) => s.activeModal);
  const closeModal = useAppStore((s) => s.closeModal);
  const openModal = useAppStore((s) => s.openModal);
  const running = useAppStore((s) => s.quickFixRunning);
  const setRunning = useAppStore((s) => s.setQuickFixRunning);
  const result = useAppStore((s) => s.quickFixResult);

  const [showRaw, setShowRaw] = useState(false);

  if (activeModal?.kind !== "quickFix") return null;
  const { plan } = activeModal;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-[var(--scrim)] backdrop-blur-xs">
      <div className="glass-modal w-full max-w-lg max-h-[85vh] flex flex-col overflow-hidden">
        <div className="px-4 py-3 border-b border-[var(--border)] flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Wrench className="w-4 h-4 text-[var(--primary)]" />
            <span className="font-semibold text-[14px]">{plan.title}</span>
          </div>
          <button type="button" onClick={closeModal} className="btn-ghost p-1 cursor-pointer">
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-4 space-y-3 text-[12.5px]">
          <div className="glass-subtle p-3 space-y-1.5 text-[12px]">
            <div>
              <span className="text-[var(--fg-muted)]">目标服务器：</span>
              <span className="font-mono-code font-medium">{plan.alias}</span>
            </div>
            <div>
              <span className="text-[var(--fg-muted)]">具体会做什么：</span>
              <span>{plan.what_it_does}</span>
            </div>
            <div>
              <span className="text-[var(--fg-muted)]">对业务的影响：</span>
              <span>{plan.service_impact}</span>
            </div>
            <div>
              <span className="text-[var(--fg-muted)]">是否可以撤销：</span>
              <span>{plan.reversible}</span>
            </div>
          </div>

          <div>
            <button
              type="button"
              onClick={() => setShowRaw(!showRaw)}
              className="text-[11.5px] text-[var(--primary)] hover:underline cursor-pointer"
            >
              {showRaw ? "隐藏底层技术命令" : "展开查看底层技术命令"}
            </button>
            {showRaw && (
              <pre className="mt-1.5 p-2.5 rounded-lg bg-[rgba(var(--code-rgb),0.95)] border border-[var(--border)] font-mono-code text-[11px] whitespace-pre-wrap break-all selectable">
                {plan.command_preview}
              </pre>
            )}
          </div>

          {running && (
            <div className="glass-subtle p-3 flex items-center gap-2 text-[12px]">
              <Loader2 className="w-4 h-4 animate-spin text-[var(--primary)]" />
              <span>正在安全执行并复核结果，请稍候...</span>
            </div>
          )}

          {result && (
            <div
              className="rounded-xl p-3 border space-y-2"
              style={{
                borderColor: result.ok
                  ? "color-mix(in srgb, var(--success) 40%, transparent)"
                  : "color-mix(in srgb, var(--destructive) 40%, transparent)",
                background: result.ok
                  ? "color-mix(in srgb, var(--success) 10%, transparent)"
                  : "color-mix(in srgb, var(--destructive) 10%, transparent)",
              }}
            >
              <div className="flex items-center gap-2 font-semibold">
                {result.ok ? (
                  <CheckCircle2 className="w-4 h-4 text-[var(--success)]" />
                ) : (
                  <XCircle className="w-4 h-4 text-[var(--destructive)]" />
                )}
                <span>{result.verified_summary}</span>
              </div>
              {result.detail_output && (
                <pre className="p-2 rounded bg-[rgba(var(--code-rgb),0.9)] font-mono-code text-[11px] max-h-48 overflow-y-auto whitespace-pre-wrap break-all selectable">
                  {result.detail_output}
                </pre>
              )}
              {result.suggest_help && (
                <button
                  type="button"
                  onClick={() =>
                    openModal({
                      kind: "help",
                      alias: result.alias,
                      focusContainer: result.target_container ?? undefined,
                      extraLogExcerpt: result.detail_output,
                    })
                  }
                  className="btn-primary px-3 py-1.5 text-[12px] flex items-center gap-1.5 cursor-pointer"
                >
                  <LifeBuoy className="w-3.5 h-3.5" />
                  <span>带着这段诊断日志一键求助</span>
                </button>
              )}
            </div>
          )}
        </div>

        <div className="px-4 py-3 border-t border-[var(--border)] flex justify-end gap-2">
          <button type="button" onClick={closeModal} className="btn-ghost px-3.5 py-1.5 text-[12.5px] cursor-pointer">
            {result ? "关闭" : "取消"}
          </button>
          {!result && (
            <button
              type="button"
              disabled={running}
              onClick={() => {
                setRunning(true);
                api
                  .sendBackend({ type: "ExecuteQuickFix", data: plan })
                  .catch(() => setRunning(false));
              }}
              className="btn-primary px-4 py-1.5 text-[12.5px] cursor-pointer"
            >
              {running ? "执行中..." : "确认执行"}
            </button>
          )}
        </div>
      </div>
    </div>
  );
};

export const HelpModal: React.FC = () => {
  const activeModal = useAppStore((s) => s.activeModal);
  const closeModal = useAppStore((s) => s.closeModal);
  const sending = useAppStore((s) => s.helpSending);
  const setSending = useAppStore((s) => s.setHelpSending);
  const result = useAppStore((s) => s.helpResult);
  const pushToast = useAppStore((s) => s.pushToast);

  const [note, setNote] = useState("");

  if (activeModal?.kind !== "help") return null;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-[var(--scrim)] backdrop-blur-xs">
      <div className="glass-modal w-full max-w-lg max-h-[85vh] flex flex-col overflow-hidden">
        <div className="px-4 py-3 border-b border-[var(--border)] flex items-center justify-between">
          <div className="flex items-center gap-2">
            <LifeBuoy className="w-4 h-4 text-[var(--primary)]" />
            <span className="font-semibold text-[14px]">
              一键生成脱敏诊断包 / 求助（{activeModal.alias}）
            </span>
          </div>
          <button type="button" onClick={closeModal} className="btn-ghost p-1 cursor-pointer">
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-4 space-y-3 text-[12.5px]">
          <p className="text-[12px] text-[var(--fg-secondary)]">
            系统会自动收集当前节点的健康结论、硬件指标、异常容器与最近事件，并**自动打码所有密码、私钥与 Token**。如已配置服务商群机器人 Webhook 将自动发送，同时始终生成可复制文本。
          </p>

          <div className="space-y-1">
            <label className="text-[11.5px] text-[var(--fg-secondary)]">
              补充现象描述（可选，例如“后台页面打不开”）
            </label>
            <textarea
              rows={3}
              value={note}
              onChange={(e) => setNote(e.target.value)}
              placeholder="简短描述遇到的问题..."
              className="glass-input w-full p-2.5 text-[12px]"
            />
          </div>

          {sending && (
            <div className="glass-subtle p-3 flex items-center gap-2 text-[12px]">
              <Loader2 className="w-4 h-4 animate-spin text-[var(--primary)]" />
              <span>正在收集脱敏诊断信息并推送...</span>
            </div>
          )}

          {result && (
            <div className="space-y-2">
              {result.sent_channels.length > 0 && (
                <div className="text-[12px] text-[var(--success)]">
                  ✅ 已推送至：{result.sent_channels.join("、")}
                </div>
              )}
              {result.failed_channels.length > 0 && (
                <div className="text-[12px] text-[var(--destructive)]">
                  ⚠ 发送失败：{result.failed_channels.join("；")}
                </div>
              )}
              {!result.has_any_webhook && (
                <div className="text-[11.5px] text-[var(--fg-muted)]">
                  未配置求助群机器人 Webhook，请直接复制下方脱敏诊断包发给技术支持：
                </div>
              )}
              <div className="relative">
                <pre className="p-3 rounded-xl bg-[rgba(var(--code-rgb),0.95)] border border-[var(--border)] font-mono-code text-[11px] max-h-56 overflow-y-auto whitespace-pre-wrap break-words selectable">
                  {result.packet_text}
                </pre>
                <button
                  type="button"
                  onClick={async () => {
                    const ok = await copyText(result.packet_text);
                    pushToast(ok ? "已复制脱敏诊断包" : "复制失败", !ok);
                  }}
                  className="btn-primary px-2.5 py-1 text-[11px] flex items-center gap-1 absolute top-2 right-2 cursor-pointer"
                >
                  <Copy className="w-3 h-3" />
                  <span>复制诊断包</span>
                </button>
              </div>
            </div>
          )}
        </div>

        <div className="px-4 py-3 border-t border-[var(--border)] flex justify-end gap-2">
          <button type="button" onClick={closeModal} className="btn-ghost px-3.5 py-1.5 text-[12.5px] cursor-pointer">
            关闭
          </button>
          <button
            type="button"
            disabled={sending}
            onClick={() => {
              setSending(true);
              api
                .sendBackend({
                  type: "SendHelpRequest",
                  data: {
                    alias: activeModal.alias,
                    user_note: note.trim(),
                    focus_container: activeModal.focusContainer ?? null,
                    extra_log_excerpt: activeModal.extraLogExcerpt ?? null,
                  },
                })
                .catch(() => setSending(false));
            }}
            className="btn-primary px-4 py-1.5 text-[12.5px] cursor-pointer"
          >
            {sending ? "生成中..." : "生成并发送求助"}
          </button>
        </div>
      </div>
    </div>
  );
};
