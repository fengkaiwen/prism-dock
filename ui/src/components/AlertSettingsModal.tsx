import React, { useEffect, useState } from "react";
import { Bell, Send, X } from "lucide-react";
import { useAppStore } from "../stores/appStore";
import { api } from "../lib/ipc";
import type { AlertChannelKind, AlertSettings } from "../types/prism";

export const AlertSettingsModal: React.FC = () => {
  const activeModal = useAppStore((s) => s.activeModal);
  const closeModal = useAppStore((s) => s.closeModal);
  const current = useAppStore((s) => s.alertSettings);
  const feedback = useAppStore((s) => s.alertTestFeedback);
  const pushToast = useAppStore((s) => s.pushToast);

  const [draft, setDraft] = useState<AlertSettings>(current);

  useEffect(() => {
    setDraft(current);
  }, [current, activeModal]);

  if (activeModal?.kind !== "alertSettings") return null;

  const updateThreshold = (k: keyof AlertSettings["thresholds"], v: number) => {
    setDraft((d) => ({
      ...d,
      thresholds: { ...d.thresholds, [k]: Number.isFinite(v) ? v : d.thresholds[k] },
    }));
  };

  const testChannel = (channel: AlertChannelKind) => {
    api
      .sendBackend({ type: "TestAlertChannel", data: { channel, settings: draft } })
      .catch(() => {});
  };

  const handleSave = () => {
    api.sendBackend({ type: "UpdateAlertSettings", data: draft }).catch(() => {});
    pushToast("告警阈值与通知设置已保存");
    closeModal();
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-[var(--scrim)] backdrop-blur-xs">
      <div className="glass-modal w-full max-w-xl max-h-[88vh] flex flex-col overflow-hidden">
        <div className="px-4 py-3 border-b border-[var(--border)] flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Bell className="w-4 h-4 text-[var(--primary)]" />
            <span className="font-semibold text-[14px]">健康告警阈值与通知通道</span>
          </div>
          <button type="button" onClick={closeModal} className="btn-ghost p-1 cursor-pointer">
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-4 space-y-4 text-[12.5px]">
          <div className="glass-subtle p-3 space-y-2">
            <div className="font-semibold text-[12px]">通用告警策略</div>
            <label className="flex items-center gap-2 cursor-pointer">
              <input
                type="checkbox"
                checked={draft.notify_warning}
                onChange={(e) => setDraft({ ...draft, notify_warning: e.target.checked })}
              />
              <span>预警 (Warning) 级别也推送群机器人通知（关闭则仅推送异常 Critical）</span>
            </label>
            <div className="text-[11px] text-[var(--fg-muted)]">
              提示：异常状态会在应用内顶栏、节点红黄绿灯及系统托盘徽标实时展示，不再弹出占用桌面资源的系统通知窗。
            </div>
          </div>

          <div className="grid grid-cols-2 sm:grid-cols-3 gap-2.5">
            <div className="space-y-1">
              <label className="text-[11px] text-[var(--fg-muted)]">同故障静默冷却 (分钟)</label>
              <input
                type="number"
                min={0}
                max={1440}
                value={draft.cooldown_mins}
                onChange={(e) => setDraft({ ...draft, cooldown_mins: Number(e.target.value) })}
                className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11px] text-[var(--fg-muted)]">磁盘预警阈值 (%)</label>
              <input
                type="number"
                value={draft.thresholds.disk_warn_pct}
                onChange={(e) => updateThreshold("disk_warn_pct", Number(e.target.value))}
                className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11px] text-[var(--fg-muted)]">磁盘异常阈值 (%)</label>
              <input
                type="number"
                value={draft.thresholds.disk_crit_pct}
                onChange={(e) => updateThreshold("disk_crit_pct", Number(e.target.value))}
                className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11px] text-[var(--fg-muted)]">可用内存预警 (%)</label>
              <input
                type="number"
                value={draft.thresholds.mem_avail_warn_pct}
                onChange={(e) => updateThreshold("mem_avail_warn_pct", Number(e.target.value))}
                className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11px] text-[var(--fg-muted)]">离线宽限时间 (秒)</label>
              <input
                type="number"
                value={draft.thresholds.offline_grace_secs}
                onChange={(e) => updateThreshold("offline_grace_secs", Number(e.target.value))}
                className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
              />
            </div>
          </div>

          <div className="space-y-3 pt-1 border-t border-[var(--border)]">
            <div className="font-semibold text-[12px]">群机器人 Webhook 告警通道</div>

            <div className="space-y-1">
              <div className="flex items-center justify-between">
                <label className="text-[11.5px] text-[var(--fg-secondary)]">企业微信 Webhook URL</label>
                <button
                  type="button"
                  onClick={() => testChannel("WeCom")}
                  className="text-[11px] text-[var(--primary)] hover:underline cursor-pointer"
                >
                  发送测试
                </button>
              </div>
              <input
                type="text"
                value={draft.wecom_webhook}
                onChange={(e) => setDraft({ ...draft, wecom_webhook: e.target.value })}
                placeholder="https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=..."
                className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[11.5px]"
              />
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
              <div className="sm:col-span-2 space-y-1">
                <div className="flex items-center justify-between">
                  <label className="text-[11.5px] text-[var(--fg-secondary)]">钉钉 Webhook URL</label>
                  <button
                    type="button"
                    onClick={() => testChannel("DingTalk")}
                    className="text-[11px] text-[var(--primary)] hover:underline cursor-pointer"
                  >
                    发送测试
                  </button>
                </div>
                <input
                  type="text"
                  value={draft.dingtalk_webhook}
                  onChange={(e) => setDraft({ ...draft, dingtalk_webhook: e.target.value })}
                  placeholder="https://oapi.dingtalk.com/robot/send?access_token=..."
                  className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[11.5px]"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11.5px] text-[var(--fg-secondary)]">加签 Secret (可选)</label>
                <input
                  type="password"
                  value={draft.dingtalk_secret}
                  onChange={(e) => setDraft({ ...draft, dingtalk_secret: e.target.value })}
                  placeholder="SEC..."
                  className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[11.5px]"
                />
              </div>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
              <div className="sm:col-span-2 space-y-1">
                <div className="flex items-center justify-between">
                  <label className="text-[11.5px] text-[var(--fg-secondary)]">飞书 Webhook URL</label>
                  <button
                    type="button"
                    onClick={() => testChannel("Feishu")}
                    className="text-[11px] text-[var(--primary)] hover:underline cursor-pointer"
                  >
                    发送测试
                  </button>
                </div>
                <input
                  type="text"
                  value={draft.feishu_webhook}
                  onChange={(e) => setDraft({ ...draft, feishu_webhook: e.target.value })}
                  placeholder="https://open.feishu.cn/open-apis/bot/v2/hook/..."
                  className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[11.5px]"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11.5px] text-[var(--fg-secondary)]">加签 Secret (可选)</label>
                <input
                  type="password"
                  value={draft.feishu_secret}
                  onChange={(e) => setDraft({ ...draft, feishu_secret: e.target.value })}
                  placeholder="可选"
                  className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[11.5px]"
                />
              </div>
            </div>
          </div>

          {feedback && (
            <div
              className="p-2.5 rounded-lg text-[12px]"
              style={{
                background: feedback.ok
                  ? "color-mix(in srgb, var(--success) 12%, transparent)"
                  : "color-mix(in srgb, var(--destructive) 12%, transparent)",
                color: feedback.ok ? "var(--success)" : "var(--destructive)",
              }}
            >
              {feedback.message}
            </div>
          )}
        </div>

        <div className="px-4 py-3 border-t border-[var(--border)] flex justify-end gap-2">
          <button type="button" onClick={closeModal} className="btn-ghost px-3.5 py-1.5 cursor-pointer">
            取消
          </button>
          <button type="button" onClick={handleSave} className="btn-primary px-4 py-1.5 cursor-pointer">
            保存告警配置
          </button>
        </div>
      </div>
    </div>
  );
};
