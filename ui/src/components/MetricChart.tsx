import React, { useEffect, useMemo, useRef, useState } from "react";
import uPlot from "uplot";
import "uplot/dist/uPlot.min.css";
import type { HistoryRange, HostMetricsSample } from "../types/prism";
import { formatRateBps } from "../lib/ipc";

export type ChartType = "cpu" | "memory" | "network" | "disk" | "gpu";

interface Props {
  title: string;
  samples: HostMetricsSample[];
  kind: ChartType;
  gpuIndex?: number;
  range: HistoryRange;
  isLight: boolean;
}

function gapThreshold(range: HistoryRange): number {
  switch (range) {
    case "Min5":
    case "Min30":
      return 15;
    case "Hours24":
      return 300;
    case "Days7":
      return 2400;
  }
}

export const MetricChart: React.FC<Props> = ({
  title,
  samples,
  kind,
  gpuIndex = 0,
  range,
  isLight,
}) => {
  const containerRef = useRef<HTMLDivElement>(null);
  const plotRef = useRef<uPlot | null>(null);
  const [hoverText, setHoverText] = useState<string>("");

  const seriesMeta = useMemo(() => {
    switch (kind) {
      case "cpu":
        return {
          s1: { label: "CPU", color: isLight ? "#0060de" : "#0a84ff", unit: "%" },
          s2: { label: "Load1", color: isLight ? "#d97706" : "#ff9f0a", unit: "" },
          isPct: true,
        };
      case "memory":
        return {
          s1: { label: "内存", color: isLight ? "#16a34a" : "#30d158", unit: "%" },
          s2: { label: "Swap", color: isLight ? "#9333ea" : "#bf5af2", unit: "%" },
          isPct: true,
        };
      case "network":
        return {
          s1: { label: "下行 ↓", color: isLight ? "#0284c7" : "#32ade6", unit: "bps" },
          s2: { label: "上行 ↑", color: isLight ? "#16a34a" : "#30d158", unit: "bps" },
          isPct: false,
        };
      case "disk":
        return {
          s1: { label: "读取", color: isLight ? "#0060de" : "#0a84ff", unit: "bps" },
          s2: { label: "写入", color: isLight ? "#d97706" : "#ff9f0a", unit: "bps" },
          isPct: false,
        };
      case "gpu":
        return {
          s1: { label: "算力", color: isLight ? "#9333ea" : "#bf5af2", unit: "%" },
          s2: { label: "显存", color: isLight ? "#0284c7" : "#32ade6", unit: "%" },
          isPct: true,
        };
    }
  }, [kind, isLight]);

  const data = useMemo<uPlot.AlignedData>(() => {
    const xs: number[] = [];
    const y1: (number | null)[] = [];
    const y2: (number | null)[] = [];
    const gap = gapThreshold(range);

    for (let i = 0; i < samples.length; i++) {
      const s = samples[i];
      if (i > 0 && s.timestamp_secs - samples[i - 1].timestamp_secs > gap) {
        xs.push(samples[i - 1].timestamp_secs + 1);
        y1.push(null);
        y2.push(null);
      }
      xs.push(s.timestamp_secs);
      if (kind === "cpu") {
        y1.push(s.cpu_total_pct);
        y2.push(Math.min(100, s.load_1 * 10));
      } else if (kind === "memory") {
        const memPct = s.mem_total_bytes > 0 ? (s.mem_used_bytes / s.mem_total_bytes) * 100 : 0;
        const swapPct =
          s.swap_total_bytes > 0 ? (s.swap_used_bytes / s.swap_total_bytes) * 100 : 0;
        y1.push(memPct);
        y2.push(swapPct);
      } else if (kind === "network") {
        y1.push(s.net_rx_bps);
        y2.push(s.net_tx_bps);
      } else if (kind === "disk") {
        y1.push(s.disk_read_bps);
        y2.push(s.disk_write_bps);
      } else {
        const g = s.gpus[gpuIndex];
        y1.push(g?.util_pct ?? 0);
        const vramPct =
          g && g.mem_total_bytes > 0 ? (g.mem_used_bytes / g.mem_total_bytes) * 100 : 0;
        y2.push(vramPct);
      }
    }
    return [xs, y1, y2];
  }, [samples, kind, gpuIndex, range]);

  const latestReadout = useMemo(() => {
    if (samples.length === 0) return "暂无数据";
    const s = samples[samples.length - 1];
    if (kind === "cpu") {
      return `CPU ${s.cpu_total_pct.toFixed(1)}% · Load ${s.load_1.toFixed(2)}`;
    }
    if (kind === "memory") {
      const pct = s.mem_total_bytes > 0 ? (s.mem_used_bytes / s.mem_total_bytes) * 100 : 0;
      return `RAM ${pct.toFixed(1)}%`;
    }
    if (kind === "network") {
      return `↓ ${formatRateBps(s.net_rx_bps)} · ↑ ${formatRateBps(s.net_tx_bps)}`;
    }
    if (kind === "disk") {
      return `读 ${formatRateBps(s.disk_read_bps)} · 写 ${formatRateBps(s.disk_write_bps)}`;
    }
    const g = s.gpus[gpuIndex];
    if (!g) return "-";
    const vram = g.mem_total_bytes > 0 ? (g.mem_used_bytes / g.mem_total_bytes) * 100 : 0;
    return `GPU ${(g.util_pct ?? 0).toFixed(0)}% · VRAM ${vram.toFixed(0)}%`;
  }, [samples, kind, gpuIndex]);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;

    const axisStroke = isLight ? "#64748b" : "#9d9da3";
    const gridStroke = isLight ? "rgba(15,23,42,0.06)" : "rgba(255,255,255,0.06)";

    const opts: uPlot.Options = {
      width: Math.max(220, el.clientWidth),
      height: 150,
      legend: { show: false },
      padding: [10, 8, 0, 0],
      cursor: {
        drag: { x: false, y: false },
        points: { size: 6 },
      },
      scales: {
        x: { time: true },
        y: seriesMeta.isPct
          ? { auto: false, range: [0, 100] }
          : { auto: true, range: (_u, _min, max) => [0, Math.max(max * 1.15, 1024)] },
      },
      axes: [
        {
          stroke: axisStroke,
          grid: { stroke: gridStroke, width: 1 },
          ticks: { stroke: gridStroke, width: 1 },
          font: "10px Consolas, monospace",
          values: (_u, vals) =>
            vals.map((v) => {
              const d = new Date(v * 1000);
              const pad = (n: number) => String(n).padStart(2, "0");
              return range === "Days7"
                ? `${pad(d.getMonth() + 1)}-${pad(d.getDate())}`
                : `${pad(d.getHours())}:${pad(d.getMinutes())}`;
            }),
        },
        {
          stroke: axisStroke,
          grid: { stroke: gridStroke, width: 1 },
          ticks: { show: false },
          size: 48,
          font: "10px Consolas, monospace",
          values: (_u, vals) =>
            vals.map((v) =>
              seriesMeta.isPct ? `${Math.round(v)}%` : formatRateBps(v)
            ),
        },
      ],
      series: [
        {},
        {
          label: seriesMeta.s1.label,
          stroke: seriesMeta.s1.color,
          fill: `${seriesMeta.s1.color}26`,
          width: 2,
          spanGaps: false,
        },
        {
          label: seriesMeta.s2.label,
          stroke: seriesMeta.s2.color,
          fill: `${seriesMeta.s2.color}14`,
          width: 1.5,
          dash: kind === "cpu" || kind === "memory" ? [4, 3] : undefined,
          spanGaps: false,
        },
      ],
      hooks: {
        setCursor: [
          (u) => {
            const idx = u.cursor.idx;
            if (idx == null || idx < 0) {
              setHoverText("");
              return;
            }
            const ts = u.data[0][idx];
            const v1 = u.data[1][idx];
            const v2 = u.data[2][idx];
            if (ts == null || v1 == null) {
              setHoverText("");
              return;
            }
            const d = new Date(ts * 1000);
            const pad = (n: number) => String(n).padStart(2, "0");
            const tStr = `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
            if (seriesMeta.isPct) {
              const s2Text =
                kind === "cpu"
                  ? `Load ${(Number(v2 ?? 0) / 10).toFixed(2)}`
                  : `${seriesMeta.s2.label} ${Number(v2 ?? 0).toFixed(1)}%`;
              setHoverText(`${tStr} · ${seriesMeta.s1.label} ${Number(v1).toFixed(1)}% · ${s2Text}`);
            } else {
              setHoverText(
                `${tStr} · ${seriesMeta.s1.label} ${formatRateBps(Number(v1))} · ${seriesMeta.s2.label} ${formatRateBps(Number(v2 ?? 0))}`
              );
            }
          },
        ],
      },
    };

    const plot = new uPlot(opts, data, el);
    plotRef.current = plot;

    const ro = new ResizeObserver(() => {
      if (containerRef.current && plotRef.current) {
        plotRef.current.setSize({
          width: Math.max(220, containerRef.current.clientWidth),
          height: 150,
        });
      }
    });
    ro.observe(el);

    return () => {
      ro.disconnect();
      plot.destroy();
      plotRef.current = null;
    };
  }, [seriesMeta, isLight, range, kind]);

  useEffect(() => {
    if (plotRef.current) {
      plotRef.current.setData(data);
    }
  }, [data]);

  return (
    <div className="glass-card p-3">
      <div className="flex items-center justify-between gap-2 mb-1.5">
        <div className="flex items-center gap-2 min-w-0">
          <span className="text-[12.5px] font-semibold truncate">{title}</span>
          <span className="flex items-center gap-2 text-[10.5px] text-[var(--fg-muted)] shrink-0">
            <span className="flex items-center gap-1">
              <span
                className="w-2 h-2 rounded-full inline-block"
                style={{ background: seriesMeta.s1.color }}
              />
              {seriesMeta.s1.label}
            </span>
            <span className="flex items-center gap-1">
              <span
                className="w-2 h-2 rounded-full inline-block"
                style={{ background: seriesMeta.s2.color }}
              />
              {seriesMeta.s2.label}
            </span>
          </span>
        </div>
        <span className="text-[11px] font-mono-code text-[var(--fg-secondary)] truncate">
          {hoverText || latestReadout}
        </span>
      </div>
      <div ref={containerRef} className="w-full min-h-[150px]" />
    </div>
  );
};
