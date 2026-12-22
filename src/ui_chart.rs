use crate::model::{format_rate_bps, HostMetricsSample};
use crate::theme::{with_alpha, GlassPalette};
use iced::mouse;
use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke, Text};
use iced::{Color, Font, Pixels, Point, Rectangle, Renderer, Size, Theme};

/// Z0 Canvas: renders Wayland translucent base sheet + Apple Liquid Glass ambient radial light orbs
/// + GPUI Kit's signature faded 56px architectural micro-grid.
pub struct LiquidGlassBackdrop {
    pub palette: GlassPalette,
}

impl<Message> canvas::Program<Message> for LiquidGlassBackdrop {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;
        if w < 10.0 || h < 10.0 {
            return vec![frame.into_geometry()];
        }

        // On Windows DirectComposition transparent surfaces, alpha == 0 pixels at the
        // outermost 1px rim and rounded-corner exterior can pass mouse hit-testing through
        // to the desktop instead of delivering WM_NCHITTEST to our HWND. Painting a
        // nearly-imperceptible non-zero alpha base ensures reliable perimeter resize grabs
        // while preserving the clean rounded Liquid Glass visual silhouette.
        #[cfg(target_os = "windows")]
        frame.fill_rectangle(
            Point::ORIGIN,
            bounds.size(),
            Color::from_rgba(0.0, 0.0, 0.0, 0.006),
        );

        // 1. Translucent frosted rounded window base over true transparent Wayland surface
        let outer_rect = Path::rounded_rectangle(
            Point::new(1.0, 1.0),
            Size::new((w - 2.0).max(2.0), (h - 2.0).max(2.0)),
            18.0.into(),
        );
        frame.fill(&outer_rect, self.palette.window_base);

        // 2. Soft concentric ambient glow orbs (Apple Liquid Glass light refraction under cards)
        let orb_alpha_base = if self.palette.is_light { 0.014 } else { 0.018 };
        draw_soft_orb(
            &mut frame,
            Point::new(w * 0.16, h * 0.14),
            w.max(h) * 0.34,
            self.palette.primary,
            orb_alpha_base,
        );
        draw_soft_orb(
            &mut frame,
            Point::new(w * 0.84, h * 0.18),
            w.max(h) * 0.28,
            self.palette.data_1,
            orb_alpha_base * 0.85,
        );
        draw_soft_orb(
            &mut frame,
            Point::new(w * 0.58, h * 0.86),
            w.max(h) * 0.32,
            self.palette.data_5,
            orb_alpha_base * 0.75,
        );

        // 3. GPUI Kit architectural 56px micro-grid inset inside rounded border
        let step = 56.0_f32;
        let grid_stroke = Stroke::default()
            .with_color(self.palette.grid_line)
            .with_width(1.0);
        let mut x = step;
        while x < w - 16.0 {
            let line = Path::line(Point::new(x, 12.0), Point::new(x, h * 0.72));
            frame.stroke(&line, grid_stroke);
            x += step;
        }
        let mut y = step;
        while y < h * 0.72 {
            let line = Path::line(Point::new(12.0, y), Point::new(w - 12.0, y));
            frame.stroke(&line, grid_stroke);
            y += step;
        }

        // 4. Outer 1px specular Liquid Glass window rim border
        frame.stroke(
            &outer_rect,
            Stroke::default()
                .with_color(self.palette.border_specular)
                .with_width(1.2),
        );

        vec![frame.into_geometry()]
    }
}

fn draw_soft_orb(frame: &mut Frame, center: Point, max_r: f32, color: Color, step_alpha: f32) {
    let rings = 10;
    for i in 1..=rings {
        let r = max_r * (i as f32 / rings as f32);
        let circle = Path::circle(center, r);
        frame.fill(&circle, with_alpha(color, step_alpha));
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ChartKind {
    Cpu,
    Memory,
    Network,
    DiskIo,
    /// Per-GPU utilization (primary) + VRAM usage % (secondary), by position in `gpus`.
    Gpu(usize),
}

pub struct MetricAreaChart<'a> {
    pub samples: &'a [HostMetricsSample],
    pub kind: ChartKind,
    pub gap_threshold_secs: i64,
    pub ui_font: Font,
    pub palette: GlassPalette,
}

impl<'a, Message> canvas::Program<Message> for MetricAreaChart<'a> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;
        if w < 20.0 || h < 20.0 {
            return vec![frame.into_geometry()];
        }

        let p = &self.palette;
        let inner_tint = if p.is_light {
            Color::from_rgba(0.05, 0.08, 0.14, 0.035)
        } else {
            Color::from_rgba(0.02, 0.03, 0.07, 0.36)
        };
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), inner_tint);

        let pad_top = 18.0_f32;
        let pad_bottom = 12.0_f32;
        let plot_h = (h - pad_top - pad_bottom).max(10.0);

        let grid_col = if p.is_light {
            Color::from_rgba(0.10, 0.14, 0.22, 0.08)
        } else {
            Color::from_rgba(0.75, 0.84, 0.96, 0.09)
        };
        let grid_stroke = Stroke::default().with_color(grid_col).with_width(1.0);
        for frac in [0.25_f32, 0.50, 0.75] {
            let y = pad_top + plot_h * frac;
            let line = Path::line(Point::new(0.0, y), Point::new(w, y));
            frame.stroke(&line, grid_stroke);
        }

        if self.samples.is_empty() {
            frame.fill_text(Text {
                content: "等待实时采样帧...".to_string(),
                position: Point::new(12.0, h * 0.42),
                color: p.fg_muted,
                size: Pixels(11.5),
                font: self.ui_font,
                ..Text::default()
            });
            return vec![frame.into_geometry()];
        }

        let (primary_color, secondary_color, max_val, scale_label) = match self.kind {
            ChartKind::Cpu => (p.data_1, None, 100.0_f64, "100%".to_string()),
            ChartKind::Memory => (p.data_5, None, 100.0_f64, "100%".to_string()),
            ChartKind::Network => {
                let peak = self
                    .samples
                    .iter()
                    .fold(1024.0_f64, |acc, s| acc.max(s.net_rx_bps).max(s.net_tx_bps));
                let nice_max = (peak * 1.2).max(1024.0);
                (
                    p.data_3,
                    Some(p.data_2),
                    nice_max,
                    format!("上限 {}", format_rate_bps(nice_max)),
                )
            }
            ChartKind::DiskIo => {
                let peak = self.samples.iter().fold(1024.0_f64, |acc, s| {
                    acc.max(s.disk_read_bps).max(s.disk_write_bps)
                });
                let nice_max = (peak * 1.2).max(1024.0);
                (
                    p.data_4,
                    Some(p.destructive),
                    nice_max,
                    format!("上限 {}", format_rate_bps(nice_max)),
                )
            }
            ChartKind::Gpu(_) => (
                p.data_2,
                Some(p.data_5),
                100.0_f64,
                "100% · 实线=利用率 浅=显存".to_string(),
            ),
        };

        frame.fill_text(Text {
            content: scale_label,
            position: Point::new(8.0, 3.0),
            color: p.fg_muted,
            size: Pixels(10.0),
            font: self.ui_font,
            ..Text::default()
        });

        let len = self.samples.len();
        let max_draw = 360usize;
        let stride = if len > max_draw {
            (len as f64 / max_draw as f64).ceil() as usize
        } else {
            1
        };
        let mut indices: Vec<usize> = (0..len).step_by(stride).collect();
        if indices.last().copied() != Some(len - 1) {
            indices.push(len - 1);
        }
        let visible_count = indices.len();

        let extract_vals = |s: &HostMetricsSample| -> (f64, Option<f64>) {
            match self.kind {
                ChartKind::Cpu => (s.cpu_total_pct as f64, None),
                ChartKind::Memory => (s.mem_pct() as f64, None),
                ChartKind::Network => (s.net_rx_bps, Some(s.net_tx_bps)),
                ChartKind::DiskIo => (s.disk_read_bps, Some(s.disk_write_bps)),
                ChartKind::Gpu(i) => match s.gpus.get(i) {
                    Some(g) => (g.util_pct.unwrap_or(0.0) as f64, Some(g.mem_pct() as f64)),
                    None => (0.0, Some(0.0)),
                },
            }
        };

        // Use real timestamps for the x-axis whenever samples carry timestamps spanning > 0s,
        // so offline periods appear proportionally as empty gaps instead of compressed lines.
        let t_first = self.samples[indices[0]].timestamp_secs;
        let t_last = self.samples[*indices.last().unwrap()].timestamp_secs;
        let use_time_axis = t_first > 0 && t_last > t_first;
        let t_span = (t_last - t_first).max(1) as f32;
        let gap_thresh = self.gap_threshold_secs.max(10);

        let x_for = |pos_i: usize, sample: &HostMetricsSample| -> f32 {
            if visible_count <= 1 {
                w
            } else if use_time_axis && sample.timestamp_secs >= t_first {
                ((sample.timestamp_secs - t_first) as f32 / t_span).clamp(0.0, 1.0) * w
            } else {
                (pos_i as f32 / (visible_count - 1) as f32) * w
            }
        };
        let y_for = |val: f64| -> f32 {
            let ratio = (val / max_val).clamp(0.0, 1.0) as f32;
            pad_top + plot_h * (1.0 - ratio)
        };

        let fill_alpha_pri = if p.is_light { 0.16 } else { 0.22 };
        let fill_alpha_sec = if p.is_light { 0.10 } else { 0.13 };

        // Split into contiguous segments separated by offline gaps (`dt > gap_thresh`).
        let mut pri_segments: Vec<Vec<Point>> = Vec::new();
        let mut sec_segments: Vec<Vec<Point>> = Vec::new();
        let mut all_pri_pts: Vec<(usize, Point)> = Vec::with_capacity(visible_count);

        let mut prev_ts: Option<i64> = None;
        for (pos_i, &idx) in indices.iter().enumerate() {
            let s = &self.samples[idx];
            let is_gap = use_time_axis
                && prev_ts
                    .map(|pt| s.timestamp_secs.saturating_sub(pt) > gap_thresh)
                    .unwrap_or(false);
            if pri_segments.is_empty() || is_gap {
                pri_segments.push(Vec::new());
                sec_segments.push(Vec::new());
            }
            let x = x_for(pos_i, s);
            let (v1, v2_opt) = extract_vals(s);
            let pt1 = Point::new(x, y_for(v1));
            pri_segments.last_mut().unwrap().push(pt1);
            all_pri_pts.push((idx, pt1));
            if let Some(v2) = v2_opt {
                sec_segments.last_mut().unwrap().push(Point::new(x, y_for(v2)));
            }
            if s.timestamp_secs > 0 {
                prev_ts = Some(s.timestamp_secs);
            }
        }

        if let Some(sec_col) = secondary_color {
            for seg in &sec_segments {
                draw_area_and_line(&mut frame, seg, pad_top + plot_h, sec_col, fill_alpha_sec, 1.5);
            }
        }
        for seg in &pri_segments {
            draw_area_and_line(&mut frame, seg, pad_top + plot_h, primary_color, fill_alpha_pri, 2.0);
        }

        // Hover crosshair & glass tooltip pill (pick sample closest to cursor X)
        if let Some(pos) = cursor.position_in(bounds) {
            if !all_pri_pts.is_empty() {
                let &(sample_idx, pt) = all_pri_pts
                    .iter()
                    .min_by(|a, b| {
                        (a.1.x - pos.x)
                            .abs()
                            .partial_cmp(&(b.1.x - pos.x).abs())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap();

                let sample = &self.samples[sample_idx];
                let hx = pt.x;
                let hy = pt.y;

                let vline = Path::line(Point::new(hx, pad_top), Point::new(hx, pad_top + plot_h));
                frame.stroke(
                    &vline,
                    Stroke::default()
                        .with_color(with_alpha(p.fg, 0.30))
                        .with_width(1.0),
                );

                let halo = Path::circle(Point::new(hx, hy), 5.5);
                frame.fill(&halo, with_alpha(primary_color, 0.28));
                let dot = Path::circle(Point::new(hx, hy), 3.2);
                frame.fill(&dot, primary_color);

                let tip_text = match self.kind {
                    ChartKind::Cpu => format!(
                        "{} · CPU {:.1}% (Load {:.2})",
                        sample.time_label, sample.cpu_total_pct, sample.load_1
                    ),
                    ChartKind::Memory => format!(
                        "{} · RAM {:.1}%",
                        sample.time_label,
                        sample.mem_pct()
                    ),
                    ChartKind::Network => format!(
                        "{} · ↓{} ↑{}",
                        sample.time_label,
                        format_rate_bps(sample.net_rx_bps),
                        format_rate_bps(sample.net_tx_bps)
                    ),
                    ChartKind::DiskIo => format!(
                        "{} · 读{} 写{}",
                        sample.time_label,
                        format_rate_bps(sample.disk_read_bps),
                        format_rate_bps(sample.disk_write_bps)
                    ),
                    ChartKind::Gpu(i) => match sample.gpus.get(i) {
                        Some(g) => format!(
                            "{} · GPU{} {} · 显存 {:.1}%",
                            sample.time_label,
                            g.index,
                            g.util_pct
                                .map(|v| format!("{:.0}%", v))
                                .unwrap_or_else(|| "N/A".to_string()),
                            g.mem_pct()
                        ),
                        None => format!("{} · GPU 无数据", sample.time_label),
                    },
                };

                let pill_w = (tip_text.chars().count() as f32 * 7.1 + 16.0).min(w - 8.0);
                let pill_x = (hx - pill_w * 0.5).clamp(4.0, (w - pill_w - 4.0).max(4.0));
                frame.fill_rectangle(
                    Point::new(pill_x, 2.0),
                    Size::new(pill_w, 16.0),
                    p.popover_bg,
                );
                frame.fill_text(Text {
                    content: tip_text,
                    position: Point::new(pill_x + 6.0, 3.0),
                    color: p.fg,
                    size: Pixels(10.5),
                    font: self.ui_font,
                    ..Text::default()
                });
            }
        }

        vec![frame.into_geometry()]
    }
}

fn draw_area_and_line(
    frame: &mut Frame,
    pts: &[Point],
    baseline_y: f32,
    color: Color,
    fill_alpha: f32,
    line_width: f32,
) {
    if pts.is_empty() {
        return;
    }
    if pts.len() == 1 {
        let p = pts[0];
        let line = Path::line(Point::new(0.0, p.y), Point::new(frame.width(), p.y));
        frame.stroke(
            &line,
            Stroke::default().with_color(color).with_width(line_width),
        );
        return;
    }

    let area = Path::new(|b| {
        b.move_to(Point::new(pts[0].x, baseline_y));
        for p in pts {
            b.line_to(*p);
        }
        if let Some(last) = pts.last() {
            b.line_to(Point::new(last.x, baseline_y));
        }
        b.close();
    });
    frame.fill(&area, with_alpha(color, fill_alpha));

    let stroke_path = Path::new(|b| {
        b.move_to(pts[0]);
        for p in &pts[1..] {
            b.line_to(*p);
        }
    });
    frame.stroke(
        &stroke_path,
        Stroke::default().with_color(color).with_width(line_width),
    );
}
