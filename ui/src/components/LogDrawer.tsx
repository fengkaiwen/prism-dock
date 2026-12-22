import React, { useEffect, useRef } from "react";
import { Copy, Pause, Play, Search, Trash2, X } from "lucide-react";
import { useAppStore } from "../stores/appStore";
import { copyText } from "../lib/ipc";

export const LogDrawer: React.FC = () => {
  const drawer = useAppStore((s) => s.logDrawer);
  const closeLogDrawer = useAppStore((s) => s.closeLogDrawer);
  const setLogFilter = useAppStore((s) => s.setLogFilter);
  const toggleLogPaused = useAppStore((s) => s.toggleLogPaused);
  const clearLogs = useAppStore((s) => s.clearLogs);
  const pushToast = useAppStore((s) => s.pushToast);

  const bottomRef = useRef<HTMLDivElement>(null);

  const visibleLines = drawer.lines.filter((l) => {
    if (!drawer.filter.trim()) return true;
    return l.text.toLowerCase().includes(drawer.filter.trim().toLowerCase());
  });

  useEffect(() => {
    if (drawer.open && !drawer.paused) {
      bottomRef.current?.scrollIntoView({ behavior: "auto" });
    }
  }, [drawer.open, drawer.paused, visibleLines.length]);

  if (!drawer.open) return null;

  return (
    <div className="h-72 shrink-0 border-t border-[var(--border)] bg-[rgba(var(--code-rgb),0.96)] flex flex-col">
      <div className="px-3.5 py-2 border-b border-[var(--border)] flex items-center justify-between gap-2 flex-wrap">
        <div className="flex items-center gap-2 min-w-0">
          <span className="font-semibold text-[12.5px] truncate">
            实时日志 · {drawer.alias} / {drawer.containerName}
          </span>
          <span className="text-[11px] text-[var(--fg-muted)] font-mono-code">
            ({visibleLines.length} 行)
          </span>
          {drawer.paused && (
            <span className="text-[10.5px] px-1.5 py-0.5 rounded bg-[color-mix(in_srgb,var(--warning)_20%,transparent)] text-[var(--warning)]">
              已暂停滚动
            </span>
          )}
        </div>

        <div className="flex items-center gap-1.5">
          <div className="relative">
            <Search className="w-3 h-3 text-[var(--fg-muted)] absolute left-2 top-1/2 -translate-y-1/2" />
            <input
              type="text"
              value={drawer.filter}
              onChange={(e) => setLogFilter(e.target.value)}
              placeholder="关键字过滤..."
              className="glass-input pl-6 pr-2 py-1 text-[11.5px] w-40"
            />
          </div>
          <button
            type="button"
            onClick={toggleLogPaused}
            className="btn-ghost px-2 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer"
          >
            {drawer.paused ? <Play className="w-3 h-3" /> : <Pause className="w-3 h-3" />}
            <span>{drawer.paused ? "继续" : "暂停"}</span>
          </button>
          <button
            type="button"
            onClick={async () => {
              const text = visibleLines
                .map((l) => `${l.timestamp ? `[${l.timestamp}] ` : ""}${l.text}`)
                .join("\n");
              const ok = await copyText(text);
              pushToast(ok ? "已复制日志内容" : "复制失败", !ok);
            }}
            className="btn-ghost px-2 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer"
          >
            <Copy className="w-3 h-3" />
            <span>复制</span>
          </button>
          <button
            type="button"
            onClick={clearLogs}
            className="btn-ghost p-1 cursor-pointer"
            title="清屏"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
          <button
            type="button"
            onClick={closeLogDrawer}
            className="btn-ghost p-1 cursor-pointer"
            title="关闭并释放日志流"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-3 font-mono-code text-[11.5px] leading-relaxed selectable">
        {drawer.error && (
          <div className="text-[var(--destructive)] mb-2">
            日志流错误：{drawer.error}
          </div>
        )}
        {visibleLines.length === 0 ? (
          <div className="text-[var(--fg-muted)]">正在等待容器输出日志...</div>
        ) : (
          visibleLines.map((line, i) => (
            <div
              key={i}
              className={`whitespace-pre-wrap break-all ${
                line.is_stderr ? "text-[var(--data-4)]" : "text-[var(--fg)]"
              }`}
            >
              {line.timestamp && (
                <span className="text-[var(--fg-muted)] mr-2">{line.timestamp}</span>
              )}
              <span>{line.text}</span>
            </div>
          ))
        )}
        <div ref={bottomRef} />
      </div>
    </div>
  );
};
