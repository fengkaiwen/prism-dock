import React, { useEffect, useState } from "react";
import { ShieldCheck, Trash2, X } from "lucide-react";
import { useAppStore } from "../stores/appStore";
import { api } from "../lib/ipc";
import type { DeletionPlan } from "../types/prism";

export const DeleteServerModal: React.FC = () => {
  const activeModal = useAppStore((s) => s.activeModal);
  const closeModal = useAppStore((s) => s.closeModal);

  const alias = activeModal?.kind === "deleteServer" ? activeModal.alias : null;
  const [plan, setPlan] = useState<DeletionPlan | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [removeRemoteKey, setRemoveRemoteKey] = useState(true);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!alias) return;
    setPlan(null);
    setErr(null);
    setSubmitting(false);
    api
      .analyzeDeletion(alias)
      .then(setPlan)
      .catch((e) => setErr(String(e)));
  }, [alias]);

  if (!alias) return null;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-[var(--scrim)] backdrop-blur-xs">
      <div className="glass-modal w-full max-w-lg overflow-hidden">
        <div className="px-4 py-3 border-b border-[var(--border)] flex items-center justify-between">
          <div className="flex items-center gap-2 text-[var(--destructive)]">
            <Trash2 className="w-4 h-4" />
            <span className="font-semibold text-[14px]">安全移除服务器「{alias}」</span>
          </div>
          <button type="button" onClick={closeModal} className="btn-ghost p-1 cursor-pointer">
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="p-4 space-y-3 text-[12.5px]">
          {err && (
            <div className="text-[var(--destructive)] bg-[color-mix(in_srgb,var(--destructive)_10%,transparent)] p-3 rounded-lg">
              扫描配置失败：{err}
            </div>
          )}

          {plan && (
            <>
              <div className="glass-subtle p-3 space-y-1 text-[12px]">
                <div>
                  目标地址：<span className="font-mono-code">{plan.hostname}:{plan.port}</span>
                </div>
                <div className="text-[var(--fg-muted)]">
                  被删除的配置段和独占私钥将自动备份至 <code className="font-mono-code">~/.ssh/.rs-monitor-trash/</code>，删除后支持一键撤销恢复。
                </div>
              </div>

              {plan.exclusive_keys_to_remove.length > 0 && (
                <div className="space-y-1">
                  <div className="text-[11.5px] font-medium text-[var(--warning)]">
                    以下独占私钥将被移入回收站：
                  </div>
                  <ul className="space-y-1 font-mono-code text-[11px] bg-[rgba(var(--code-rgb),0.8)] p-2 rounded-lg">
                    {plan.exclusive_keys_to_remove.map((k) => (
                      <li key={k}>{k}</li>
                    ))}
                  </ul>
                </div>
              )}

              {plan.protected_shared_keys.length > 0 && (
                <div className="rounded-lg p-2.5 bg-[color-mix(in_srgb,var(--success)_10%,transparent)] border border-[color-mix(in_srgb,var(--success)_30%,transparent)] space-y-1">
                  <div className="flex items-center gap-1.5 font-medium text-[var(--success)] text-[12px]">
                    <ShieldCheck className="w-4 h-4" />
                    <span>已自动保护以下共用/默认主密钥（不会被删除）：</span>
                  </div>
                  <ul className="space-y-0.5 text-[11px] font-mono-code">
                    {plan.protected_shared_keys.map(([p, reason]) => (
                      <li key={p}>
                        {p} — {reason}
                      </li>
                    ))}
                  </ul>
                </div>
              )}

              <label className="flex items-center gap-2 text-[12px] cursor-pointer pt-1">
                <input
                  type="checkbox"
                  checked={removeRemoteKey}
                  onChange={(e) => setRemoveRemoteKey(e.target.checked)}
                />
                <span>同时从远端服务器 authorized_keys 中清理对应的独占公钥</span>
              </label>
            </>
          )}

          <div className="flex items-center justify-end gap-2 pt-2 border-t border-[var(--border)]">
            <button type="button" onClick={closeModal} className="btn-ghost px-3.5 py-1.5 cursor-pointer">
              取消
            </button>
            <button
              type="button"
              disabled={!plan || submitting}
              onClick={() => {
                setSubmitting(true);
                api
                  .sendBackend({
                    type: "DeleteServer",
                    data: { alias, remove_remote_key: removeRemoteKey },
                  })
                  .catch(() => setSubmitting(false));
              }}
              className="btn-danger px-4 py-1.5 cursor-pointer"
            >
              {submitting ? "正在安全移入回收站..." : "确认删除"}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};
