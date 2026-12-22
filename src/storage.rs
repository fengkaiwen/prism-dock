//! Pure-Rust persistent tiered time-series & event store under `~/.config/prism-dock/history/`.
//!
//! Retention tiers:
//! - Raw (2s): 1 hour (`<alias>.raw.tsv`, flushed periodically & on shutdown)
//! - 1-minute rollup: 7 days (`<alias>.1m.tsv`)
//! - 10-minute rollup: 90 days (`<alias>.10m.tsv`)
//! - Timeline events: 90 days (`events.jsonl`, append-only)

use crate::agent::config::config_dir;
use crate::model::{DiskMountInfo, HistoryRange, HostMetricsSample, TimelineEvent};
use chrono::{Local, TimeZone};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const RAW_RETENTION_SECS: i64 = 3600; // 1 hour
const MIN1_RETENTION_SECS: i64 = 7 * 86_400; // 7 days
const MIN10_RETENTION_SECS: i64 = 90 * 86_400; // 90 days
const EVENT_RETENTION_SECS: i64 = 90 * 86_400; // 90 days
const MAX_CHART_POINTS: usize = 360;

#[derive(Debug, Clone)]
struct CompactPoint {
    ts: i64,
    cpu_pct: f32,
    mem_pct: f32,
    mem_used: u64,
    mem_total: u64,
    load_1: f32,
    net_rx: f64,
    net_tx: f64,
    disk_r: f64,
    disk_w: f64,
    root_used: u64,
    root_total: u64,
}

impl CompactPoint {
    fn from_sample(s: &HostMetricsSample) -> Self {
        let root = s
            .disks
            .iter()
            .find(|d| d.mount_point == "/")
            .or_else(|| s.disks.first());
        Self {
            ts: s.timestamp_secs,
            cpu_pct: s.cpu_total_pct,
            mem_pct: s.mem_pct(),
            mem_used: s.mem_used_bytes,
            mem_total: s.mem_total_bytes,
            load_1: s.load_1,
            net_rx: s.net_rx_bps,
            net_tx: s.net_tx_bps,
            disk_r: s.disk_read_bps,
            disk_w: s.disk_write_bps,
            root_used: root.map(|d| d.used_bytes).unwrap_or(0),
            root_total: root.map(|d| d.total_bytes).unwrap_or(0),
        }
    }

    fn to_tsv_line(&self) -> String {
        format!(
            "{}\t{:.2}\t{:.2}\t{}\t{}\t{:.2}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{}\t{}\n",
            self.ts,
            self.cpu_pct,
            self.mem_pct,
            self.mem_used,
            self.mem_total,
            self.load_1,
            self.net_rx,
            self.net_tx,
            self.disk_r,
            self.disk_w,
            self.root_used,
            self.root_total
        )
    }

    fn parse_tsv_line(line: &str) -> Option<Self> {
        let c: Vec<&str> = line.trim().split('\t').collect();
        if c.len() < 12 {
            return None;
        }
        Some(Self {
            ts: c[0].parse().ok()?,
            cpu_pct: c[1].parse().ok()?,
            mem_pct: c[2].parse().ok()?,
            mem_used: c[3].parse().ok()?,
            mem_total: c[4].parse().ok()?,
            load_1: c[5].parse().ok()?,
            net_rx: c[6].parse().ok()?,
            net_tx: c[7].parse().ok()?,
            disk_r: c[8].parse().ok()?,
            disk_w: c[9].parse().ok()?,
            root_used: c[10].parse().ok()?,
            root_total: c[11].parse().ok()?,
        })
    }

    fn to_host_sample(&self, long_label: bool) -> HostMetricsSample {
        let time_label = Local
            .timestamp_opt(self.ts, 0)
            .single()
            .map(|dt| {
                if long_label {
                    dt.format("%m-%d %H:%M").to_string()
                } else {
                    dt.format("%H:%M:%S").to_string()
                }
            })
            .unwrap_or_else(|| self.ts.to_string());

        let disks = if self.root_total > 0 {
            vec![DiskMountInfo {
                device: String::new(),
                mount_point: "/".into(),
                total_bytes: self.root_total,
                used_bytes: self.root_used,
                avail_bytes: self.root_total.saturating_sub(self.root_used),
            }]
        } else {
            Vec::new()
        };

        HostMetricsSample {
            timestamp_secs: self.ts,
            time_label,
            cpu_total_pct: self.cpu_pct,
            load_1: self.load_1,
            mem_total_bytes: self.mem_total,
            mem_used_bytes: self.mem_used,
            mem_available_bytes: self.mem_total.saturating_sub(self.mem_used),
            net_rx_bps: self.net_rx,
            net_tx_bps: self.net_tx,
            disk_read_bps: self.disk_r,
            disk_write_bps: self.disk_w,
            disks,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone)]
struct BucketAcc {
    bucket_ts: i64,
    count: u32,
    cpu_sum: f64,
    mem_pct_sum: f64,
    mem_used_sum: u128,
    mem_total: u64,
    load_sum: f64,
    net_rx_sum: f64,
    net_tx_sum: f64,
    disk_r_sum: f64,
    disk_w_sum: f64,
    root_used: u64,
    root_total: u64,
}

impl BucketAcc {
    fn new(bucket_ts: i64, p: &CompactPoint) -> Self {
        Self {
            bucket_ts,
            count: 1,
            cpu_sum: p.cpu_pct as f64,
            mem_pct_sum: p.mem_pct as f64,
            mem_used_sum: p.mem_used as u128,
            mem_total: p.mem_total,
            load_sum: p.load_1 as f64,
            net_rx_sum: p.net_rx,
            net_tx_sum: p.net_tx,
            disk_r_sum: p.disk_r,
            disk_w_sum: p.disk_w,
            root_used: p.root_used,
            root_total: p.root_total,
        }
    }

    fn add(&mut self, p: &CompactPoint) {
        self.count = self.count.saturating_add(1);
        self.cpu_sum += p.cpu_pct as f64;
        self.mem_pct_sum += p.mem_pct as f64;
        self.mem_used_sum += p.mem_used as u128;
        if p.mem_total > 0 {
            self.mem_total = p.mem_total;
        }
        self.load_sum += p.load_1 as f64;
        self.net_rx_sum += p.net_rx;
        self.net_tx_sum += p.net_tx;
        self.disk_r_sum += p.disk_r;
        self.disk_w_sum += p.disk_w;
        if p.root_total > 0 {
            self.root_used = p.root_used;
            self.root_total = p.root_total;
        }
    }

    fn finish(&self) -> CompactPoint {
        let n = self.count.max(1) as f64;
        CompactPoint {
            ts: self.bucket_ts,
            cpu_pct: (self.cpu_sum / n) as f32,
            mem_pct: (self.mem_pct_sum / n) as f32,
            mem_used: (self.mem_used_sum / self.count.max(1) as u128) as u64,
            mem_total: self.mem_total,
            load_1: (self.load_sum / n) as f32,
            net_rx: self.net_rx_sum / n,
            net_tx: self.net_tx_sum / n,
            disk_r: self.disk_r_sum / n,
            disk_w: self.disk_w_sum / n,
            root_used: self.root_used,
            root_total: self.root_total,
        }
    }
}

#[derive(Default)]
struct NodeBuffer {
    raw_dirty: Vec<CompactPoint>,
    acc_1m: Option<BucketAcc>,
    acc_10m: Option<BucketAcc>,
    last_prune_ts: i64,
}

pub struct HistoryStore {
    root_dir: PathBuf,
    nodes_dir: PathBuf,
    events_path: PathBuf,
    buffers: HashMap<String, NodeBuffer>,
    recent_events: VecDeque<TimelineEvent>,
    next_event_id: u64,
}

impl HistoryStore {
    pub fn open_default() -> Self {
        let base = config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("history");
        Self::open_at(base)
    }

    pub fn open_at(root_dir: PathBuf) -> Self {
        let nodes_dir = root_dir.join("nodes");
        let _ = fs::create_dir_all(&nodes_dir);
        let events_path = root_dir.join("events.jsonl");

        let mut store = Self {
            root_dir,
            nodes_dir,
            events_path,
            buffers: HashMap::new(),
            recent_events: VecDeque::with_capacity(512),
            next_event_id: 1,
        };
        store.load_initial_events();
        store
    }

    fn load_initial_events(&mut self) {
        let Ok(content) = fs::read_to_string(&self.events_path) else {
            return;
        };
        let cutoff = Local::now().timestamp() - EVENT_RETENTION_SECS;
        let mut kept = Vec::new();
        let mut dropped_any = false;

        for line in content.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(ev) = serde_json::from_str::<TimelineEvent>(line) {
                if ev.ts >= cutoff {
                    self.next_event_id = self.next_event_id.max(ev.id.saturating_add(1));
                    kept.push(ev);
                } else {
                    dropped_any = true;
                }
            }
        }

        if dropped_any {
            let mut out = String::new();
            for ev in &kept {
                if let Ok(line) = serde_json::to_string(ev) {
                    out.push_str(&line);
                    out.push('\n');
                }
            }
            let _ = atomic_write(&self.events_path, &out);
        }

        let start = kept.len().saturating_sub(500);
        for ev in kept.into_iter().skip(start) {
            self.recent_events.push_back(ev);
        }
    }

    pub fn next_event_id(&mut self) -> u64 {
        let id = self.next_event_id;
        self.next_event_id = self.next_event_id.saturating_add(1);
        id
    }

    pub fn record_sample(&mut self, alias: &str, sample: &HostMetricsSample) {
        if sample.timestamp_secs <= 0 {
            return;
        }
        let p = CompactPoint::from_sample(sample);
        let b1 = (p.ts / 60) * 60;
        let b10 = (p.ts / 600) * 600;

        let path_raw = self.node_file(alias, "raw");
        let path_1m = self.node_file(alias, "1m");
        let path_10m = self.node_file(alias, "10m");

        let buf = self.buffers.entry(alias.to_string()).or_default();
        buf.raw_dirty.push(p.clone());

        // Roll 1-minute bucket
        let finished_1m = match buf.acc_1m {
            Some(ref mut acc) if acc.bucket_ts == b1 => {
                acc.add(&p);
                None
            }
            Some(ref acc) => {
                let done = acc.finish();
                buf.acc_1m = Some(BucketAcc::new(b1, &p));
                Some(done)
            }
            None => {
                buf.acc_1m = Some(BucketAcc::new(b1, &p));
                None
            }
        };
        if let Some(pt) = finished_1m {
            let _ = append_points(&path_1m, &[pt]);
        }

        // Roll 10-minute bucket
        let finished_10m = match buf.acc_10m {
            Some(ref mut acc) if acc.bucket_ts == b10 => {
                acc.add(&p);
                None
            }
            Some(ref acc) => {
                let done = acc.finish();
                buf.acc_10m = Some(BucketAcc::new(b10, &p));
                Some(done)
            }
            None => {
                buf.acc_10m = Some(BucketAcc::new(b10, &p));
                None
            }
        };
        if let Some(pt) = finished_10m {
            let _ = append_points(&path_10m, &[pt]);
        }

        // Flush raw buffer on first sample and every 5 samples (~10s) so restarts lose almost nothing.
        if buf.raw_dirty.len() >= 5 || !path_raw.exists() {
            let _ = append_points(&path_raw, &buf.raw_dirty);
            buf.raw_dirty.clear();
        }

        // Periodic retention pruning (~every 30 min per node)
        if p.ts.saturating_sub(buf.last_prune_ts) >= 1800 {
            buf.last_prune_ts = p.ts;
            prune_tsv_file(&path_raw, p.ts - RAW_RETENTION_SECS);
            prune_tsv_file(&path_1m, p.ts - MIN1_RETENTION_SECS);
            prune_tsv_file(&path_10m, p.ts - MIN10_RETENTION_SECS);
        }
    }

    pub fn flush_all(&mut self) {
        let now = Local::now().timestamp();
        let keys: Vec<String> = self.buffers.keys().cloned().collect();
        for alias in keys {
            let path_raw = self.node_file(&alias, "raw");
            let path_1m = self.node_file(&alias, "1m");
            let path_10m = self.node_file(&alias, "10m");
            if let Some(buf) = self.buffers.get_mut(&alias) {
                if !buf.raw_dirty.is_empty() {
                    let _ = append_points(&path_raw, &buf.raw_dirty);
                    buf.raw_dirty.clear();
                }
                if let Some(acc) = buf.acc_1m.take() {
                    let _ = append_points(&path_1m, &[acc.finish()]);
                }
                if let Some(acc) = buf.acc_10m.take() {
                    let _ = append_points(&path_10m, &[acc.finish()]);
                }
            }
            prune_tsv_file(&path_raw, now - RAW_RETENTION_SECS);
            prune_tsv_file(&path_1m, now - MIN1_RETENTION_SECS);
            prune_tsv_file(&path_10m, now - MIN10_RETENTION_SECS);
        }
    }

    pub fn load_history(
        &self,
        alias: &str,
        range: HistoryRange,
        now_ts: i64,
    ) -> Vec<HostMetricsSample> {
        let (since, tier, long_label) = match range {
            HistoryRange::Min5 => (now_ts - 300, "raw", false),
            HistoryRange::Min30 => (now_ts - 1800, "raw", false),
            HistoryRange::Hours24 => (now_ts - 86_400, "1m", true),
            HistoryRange::Days7 => (now_ts - 7 * 86_400, "10m", true),
        };

        let mut pts = read_tsv_points(&self.node_file(alias, tier), since);

        // Append unflushed in-memory points so live data is never lagging
        if let Some(buf) = self.buffers.get(alias) {
            match tier {
                "raw" => {
                    for p in &buf.raw_dirty {
                        if p.ts >= since {
                            pts.push(p.clone());
                        }
                    }
                }
                "1m" => {
                    if let Some(ref acc) = buf.acc_1m {
                        let p = acc.finish();
                        if p.ts >= since {
                            pts.push(p);
                        }
                    }
                }
                "10m" => {
                    if let Some(ref acc) = buf.acc_10m {
                        let p = acc.finish();
                        if p.ts >= since {
                            pts.push(p);
                        }
                    }
                }
                _ => {}
            }
        }

        // If 24h/7d tier has very few buckets yet (brand-new install), fall back to lower tier
        if pts.len() < 2 && tier == "10m" {
            pts = read_tsv_points(&self.node_file(alias, "1m"), since);
        }
        if pts.len() < 2 && tier != "raw" {
            pts = read_tsv_points(&self.node_file(alias, "raw"), since);
            if let Some(buf) = self.buffers.get(alias) {
                pts.extend(buf.raw_dirty.iter().filter(|p| p.ts >= since).cloned());
            }
        }

        pts.sort_by_key(|p| p.ts);
        pts.dedup_by_key(|p| p.ts);

        let downsampled = downsample_points(pts, MAX_CHART_POINTS);
        downsampled
            .into_iter()
            .map(|p| p.to_host_sample(long_label))
            .collect()
    }

    /// Estimates how many days until `/` reaches 100% full using persisted 1m/10m disk history.
    /// Requires at least 2 hours of span and positive growth > 1 MB/hour to avoid noisy spikes.
    pub fn estimate_disk_days_to_full(&self, alias: &str, now_ts: i64) -> Option<f32> {
        let mut pts = read_tsv_points(&self.node_file(alias, "10m"), now_ts - 7 * 86_400);
        if pts.len() < 6 {
            pts = read_tsv_points(&self.node_file(alias, "1m"), now_ts - 86_400);
        }
        let valid: Vec<&CompactPoint> = pts.iter().filter(|p| p.root_total > 0).collect();
        let (first, last) = (valid.first()?, valid.last()?);
        let span_secs = last.ts - first.ts;
        if span_secs < 7200 {
            return None;
        }
        if last.root_used <= first.root_used {
            return None;
        }
        let delta_bytes = (last.root_used - first.root_used) as f64;
        let bytes_per_hour = delta_bytes / (span_secs as f64 / 3600.0);
        if bytes_per_hour < 1024.0 * 1024.0 {
            return None; // < 1 MB/h is effectively flat
        }
        let remaining = last.root_total.saturating_sub(last.root_used) as f64;
        let days = (remaining / (bytes_per_hour * 24.0)) as f32;
        if days <= 180.0 {
            Some(days.max(0.1))
        } else {
            None
        }
    }

    pub fn append_event(&mut self, ev: TimelineEvent) {
        if let Ok(line) = serde_json::to_string(&ev) {
            if let Ok(mut f) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.events_path)
            {
                let _ = writeln!(f, "{}", line);
            }
        }
        if self.recent_events.len() >= 500 {
            self.recent_events.pop_front();
        }
        self.recent_events.push_back(ev);
    }

    /// Returns recent events newer than `since_ts`, newest first.
    pub fn recent_events(&self, since_ts: i64, limit: usize) -> Vec<TimelineEvent> {
        self.recent_events
            .iter()
            .rev()
            .filter(|e| e.ts >= since_ts)
            .take(limit)
            .cloned()
            .collect()
    }

    #[allow(dead_code)]
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn node_file(&self, alias: &str, tier: &str) -> PathBuf {
        let safe: String = alias
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.nodes_dir.join(format!("{}.{}.tsv", safe, tier))
    }
}

impl Drop for HistoryStore {
    fn drop(&mut self) {
        self.flush_all();
    }
}

fn append_points(path: &Path, points: &[CompactPoint]) -> std::io::Result<()> {
    if points.is_empty() {
        return Ok(());
    }
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    for p in points {
        f.write_all(p.to_tsv_line().as_bytes())?;
    }
    Ok(())
}

fn read_tsv_points(path: &Path, since_ts: i64) -> Vec<CompactPoint> {
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    content
        .lines()
        .filter_map(CompactPoint::parse_tsv_line)
        .filter(|p| p.ts >= since_ts)
        .collect()
}

fn prune_tsv_file(path: &Path, cutoff_ts: i64) {
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    let mut out = String::with_capacity(content.len());
    let mut dropped = false;
    for line in content.lines() {
        if let Some(p) = CompactPoint::parse_tsv_line(line) {
            if p.ts >= cutoff_ts {
                out.push_str(line);
                out.push('\n');
            } else {
                dropped = true;
            }
        }
    }
    if dropped {
        let _ = atomic_write(path, &out);
    }
}

fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, content)?;
    if fs::rename(&tmp, path).is_err() {
        let res = fs::write(path, content);
        let _ = fs::remove_file(&tmp);
        res
    } else {
        Ok(())
    }
}

fn downsample_points(pts: Vec<CompactPoint>, max_len: usize) -> Vec<CompactPoint> {
    if pts.len() <= max_len || max_len < 2 {
        return pts;
    }
    let step = (pts.len() - 1) as f64 / (max_len - 1) as f64;
    let mut out = Vec::with_capacity(max_len);
    for i in 0..max_len {
        let idx = ((i as f64) * step).round() as usize;
        out.push(pts[idx.min(pts.len() - 1)].clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::HealthLevel;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "prism-dock-hist-{}-{}-{}",
            tag,
            std::process::id(),
            rand::random::<u64>()
        ));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn make_sample(ts: i64, cpu: f32, root_used: u64) -> HostMetricsSample {
        HostMetricsSample {
            timestamp_secs: ts,
            time_label: "12:00:00".into(),
            cpu_total_pct: cpu,
            mem_total_bytes: 2_000_000_000,
            mem_used_bytes: 1_000_000_000,
            mem_available_bytes: 1_000_000_000,
            disks: vec![DiskMountInfo {
                device: "/dev/vda1".into(),
                mount_point: "/".into(),
                total_bytes: 100_000_000_000,
                used_bytes: root_used,
                avail_bytes: 100_000_000_000 - root_used,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn roundtrip_raw_rollup_and_events() {
        let dir = temp_dir("roundtrip");
        let now = Local::now().timestamp();
        {
            let mut store = HistoryStore::open_at(dir.clone());
            for i in 0..40 {
                let ts = now - 600 + i * 15;
                store.record_sample("srv1", &make_sample(ts, 20.0 + (i % 10) as f32, 40_000_000_000));
            }
            let id = store.next_event_id();
            store.append_event(TimelineEvent {
                id,
                ts: now - 10,
                alias: "srv1".into(),
                level: HealthLevel::Critical,
                kind: "alert_open".into(),
                code: "disk:/".into(),
                title: "系统盘空间告警".into(),
                detail: "测试".into(),
                resolved: false,
            });
            store.flush_all();
        }

        // Reopen store from disk (simulates app restart)
        let store2 = HistoryStore::open_at(dir.clone());
        let hist_30m = store2.load_history("srv1", HistoryRange::Min30, now);
        assert_eq!(hist_30m.len(), 40);
        let hist_24h = store2.load_history("srv1", HistoryRange::Hours24, now);
        assert!(hist_24h.len() >= 8, "expected 1m buckets, got {}", hist_24h.len());

        let events = store2.recent_events(now - 3600, 50);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "系统盘空间告警");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_growth_forecast_calculates_days() {
        let dir = temp_dir("forecast");
        let now = Local::now().timestamp();
        let mut store = HistoryStore::open_at(dir.clone());
        // Grow by 10 GB over 10 hours -> 1 GB/h = 24 GB/day; 50 GB remaining -> ~2.08 days
        for h in 0..=10 {
            let ts = now - (10 - h) * 3600;
            let used = 40_000_000_000u64 + (h as u64) * 1_000_000_000u64;
            store.record_sample("srv-disk", &make_sample(ts, 10.0, used));
        }
        store.flush_all();

        let days = store.estimate_disk_days_to_full("srv-disk", now).unwrap();
        assert!(days > 1.8 && days < 2.4, "expected ~2.1 days, got {days}");
        let _ = fs::remove_dir_all(&dir);
    }
}
