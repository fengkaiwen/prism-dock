use crate::model::{
    DiskMountInfo, GpuProcess, GpuSample, HostMetricsSample, NetIfSample, RawHostListeningSocket,
    SystemInfo,
};
use chrono::Local;
use std::collections::HashMap;

pub const FRAME_END_MARKER: &str = "<<<RSMON_FRAME_END>>>";

/// Read-only POSIX shell streaming script executed over a single persistent SSH channel.
/// Writes zero files on the remote server and minimizes forks/bandwidth:
/// - Sends static `META` only once (frame 0).
/// - Reads all `/proc/*` files in a single `awk` process per 2s tick, filtering only needed fields.
/// - Throttles `ss -tulnp` to every 12s (6 ticks) with a PID cgroup cache (reset every 60s).
/// - Throttles `df` to every 20s and `failed_units`/`ssh_fail`/`reboot` to every 30s.
pub const REMOTE_STREAM_SCRIPT: &str = r#"export LC_ALL=C PATH=/usr/sbin:/usr/bin:/sbin:/bin:$PATH
tick=0
seen_cg_pids=" "
host_name=$(hostname 2>/dev/null || cat /proc/sys/kernel/hostname 2>/dev/null || echo unknown)
os_pretty=$( (. /etc/os-release 2>/dev/null && printf '%s' "$PRETTY_NAME") || uname -sr 2>/dev/null || echo Linux )
kern=$(uname -r 2>/dev/null || echo unknown)
arch=$(uname -m 2>/dev/null || echo unknown)
cpu_mod=$(grep -m1 -E 'model name|Model|Hardware' /proc/cpuinfo 2>/dev/null | cut -d: -f2- | sed 's/^[[:space:]]*//')
cores=$(nproc 2>/dev/null || grep -c '^processor' /proc/cpuinfo 2>/dev/null || echo 1)
to=
command -v timeout >/dev/null 2>&1 && to="timeout 3"
gpu_mode=none
if command -v nvidia-smi >/dev/null 2>&1; then
  gpu_mode=nvidia
else
  for d in /sys/class/drm/card[0-9]*/device; do
    if [ -r "$d/gpu_busy_percent" ]; then gpu_mode=amd; break; fi
  done
fi

while :; do
  if [ "$tick" -eq 0 ]; then
    printf '===META===\nhostname=%s\nos=%s\nkernel=%s\narch=%s\ncpu_model=%s\ncores=%s\n' "$host_name" "$os_pretty" "$kern" "$arch" "$cpu_mod" "$cores"
  fi
  awk '
    FNR==1 { f++ }
    f==1 { print "===UPTIME==="; print; next }
    f==2 { print "===LOAD==="; print; next }
    f==3 { if (FNR==1) print "===CPU==="; if ($1 ~ /^cpu/) print; next }
    f==4 { if (FNR==1) print "===MEM==="; if ($1 ~ /^(MemTotal|MemFree|MemAvailable|Buffers|Cached|SReclaimable|SwapTotal|SwapFree):$/) print; next }
    f==5 { if (FNR==1) print "===NET==="; if (FNR>2 && $1 !~ /^(lo|veth|br-|docker|virbr|flannel|cni|cali|weave|kube)/) print; next }
    f==6 { if (FNR==1) print "===DISKIO==="; if ($3 ~ /^(sd|vd|xvd|hd)[a-z]+$/ || $3 ~ /^(nvme[0-9]+n[0-9]+|mmcblk[0-9]+)$/) print; next }
    f==7 { if ($1 == "oom_kill") { print "===OOM==="; print } }
  ' /proc/uptime /proc/loadavg /proc/stat /proc/meminfo /proc/net/dev /proc/diskstats /proc/vmstat 2>/dev/null
  if [ $((tick % 10)) -eq 0 ]; then
    printf '===DF===\n'
    $to df -PT -B1 -x nfs -x nfs4 -x cifs 2>/dev/null || $to df -PT -B1 2>/dev/null
    printf '===DFI===\n'
    $to df -Pi -x tmpfs -x devtmpfs -x overlay -x squashfs -x nfs -x nfs4 -x cifs 2>/dev/null
  fi
  if [ $((tick % 15)) -eq 0 ]; then
    printf '===REBOOT===\n'
    [ -f /var/run/reboot-required ] && echo 1 || echo 0
    printf '===FAILED_UNITS===\n'
    if command -v systemctl >/dev/null 2>&1; then
      $to systemctl --failed --no-legend --plain --no-pager 2>/dev/null | awk '{print $1}' | head -n 10
    fi
    printf '===SSH_FAIL===\n'
    if command -v journalctl >/dev/null 2>&1; then
      $to journalctl -u ssh -u sshd --since "10 minutes ago" --no-pager -q 2>/dev/null | grep -cE 'Failed password|Invalid user|authentication failure' || true
    fi
  fi
  if [ $((tick % 6)) -eq 0 ]; then
    if [ $((tick % 30)) -eq 0 ]; then
      seen_cg_pids=" "
    fi
    printf '===SS===\n'
    ss_out=$($to ss -H -tulnp 2>/dev/null)
    printf '%s\n' "$ss_out"
    printf '===CGROUP===\n'
    pids=$(printf '%s\n' "$ss_out" | grep -o 'pid=[0-9]*' | cut -d= -f2 | sort -u)
    for p in $pids; do
      case "$seen_cg_pids" in
        *" $p "*) continue ;;
      esac
      if [ -r "/proc/$p/cgroup" ]; then
        cg=$(tr '\n' ';' < "/proc/$p/cgroup" 2>/dev/null)
        printf '%s|%s\n' "$p" "$cg"
        seen_cg_pids="${seen_cg_pids}${p} "
      fi
    done
  fi
  case $gpu_mode in
  nvidia)
    printf '===GPU_NV===\n'
    timeout 3 nvidia-smi --query-gpu=index,uuid,utilization.gpu,utilization.memory,memory.used,memory.total,temperature.gpu,power.draw,power.limit,fan.speed,name --format=csv,noheader,nounits 2>/dev/null
    if [ $((tick % 5)) -eq 0 ]; then
      printf '===GPU_PROC===\n'
      gp=$(timeout 3 nvidia-smi --query-compute-apps=gpu_uuid,pid,process_name,used_memory --format=csv,noheader,nounits 2>/dev/null)
      printf '%s\n' "$gp"
      printf '===GPU_PROC_CG===\n'
      for p in $(printf '%s\n' "$gp" | cut -d, -f2 | tr -d ' ' | sort -u); do
        case $p in ''|*[!0-9]*) continue ;; esac
        if [ -r "/proc/$p/cgroup" ]; then
          printf '%s|%s\n' "$p" "$(tr '\n' ';' < "/proc/$p/cgroup" 2>/dev/null)"
        fi
      done
    fi
    ;;
  amd)
    printf '===GPU_AMD===\n'
    for d in /sys/class/drm/card[0-9]*/device; do
      [ -r "$d/gpu_busy_percent" ] || continue
      c=${d%/device}; c=${c##*/}
      case $c in *-*) continue ;; esac
      hw=$(ls -d "$d"/hwmon/hwmon* 2>/dev/null | head -n1)
      t=; pw=; pc=
      if [ -n "$hw" ]; then
        t=$(cat "$hw/temp1_input" 2>/dev/null)
        pw=$(cat "$hw/power1_average" 2>/dev/null || cat "$hw/power1_input" 2>/dev/null)
        pc=$(cat "$hw/power1_cap" 2>/dev/null)
      fi
      printf '%s|%s|%s|%s|%s|%s|%s|%s\n' "$c" "$(cat "$d/gpu_busy_percent" 2>/dev/null)" "$(cat "$d/mem_info_vram_used" 2>/dev/null)" "$(cat "$d/mem_info_vram_total" 2>/dev/null)" "$t" "$pw" "$pc" "$(cat "$d/product_name" 2>/dev/null)"
    done
    ;;
  esac
  printf '<<<RSMON_FRAME_END>>>\n'
  tick=$((tick + 1))
  sleep 2 || exit 0
done
"#;

/// Lightweight 60-second patrol script for unselected servers in Operator Mode (100-200 servers)
/// and when the PrismDock window is hidden to tray.
pub const REMOTE_LOWFREQ_SCRIPT: &str = r#"export LC_ALL=C PATH=/usr/sbin:/usr/bin:/sbin:/bin:$PATH
tick=0
host_name=$(hostname 2>/dev/null || cat /proc/sys/kernel/hostname 2>/dev/null || echo unknown)
os_pretty=$( (. /etc/os-release 2>/dev/null && printf '%s' "$PRETTY_NAME") || uname -sr 2>/dev/null || echo Linux )
kern=$(uname -r 2>/dev/null || echo unknown)
arch=$(uname -m 2>/dev/null || echo unknown)
cpu_mod=$(grep -m1 -E 'model name|Model|Hardware' /proc/cpuinfo 2>/dev/null | cut -d: -f2- | sed 's/^[[:space:]]*//')
cores=$(nproc 2>/dev/null || grep -c '^processor' /proc/cpuinfo 2>/dev/null || echo 1)
to=
command -v timeout >/dev/null 2>&1 && to="timeout 3"

while :; do
  if [ "$tick" -eq 0 ]; then
    printf '===META===\nhostname=%s\nos=%s\nkernel=%s\narch=%s\ncpu_model=%s\ncores=%s\n' "$host_name" "$os_pretty" "$kern" "$arch" "$cpu_mod" "$cores"
  fi
  awk '
    FNR==1 { f++ }
    f==1 { print "===UPTIME==="; print; next }
    f==2 { print "===LOAD==="; print; next }
    f==3 { if (FNR==1) print "===CPU==="; if ($1 == "cpu") print; next }
    f==4 { if (FNR==1) print "===MEM==="; if ($1 ~ /^(MemTotal|MemFree|MemAvailable|Buffers|Cached|SReclaimable|SwapTotal|SwapFree):$/) print; next }
    f==5 { if (FNR==1) print "===NET==="; if (FNR>2 && $1 !~ /^(lo|veth|br-|docker|virbr|flannel|cni|cali|weave|kube)/) print; next }
    f==6 { if (FNR==1) print "===DISKIO==="; if ($3 ~ /^(sd|vd|xvd|hd)[a-z]+$/ || $3 ~ /^(nvme[0-9]+n[0-9]+|mmcblk[0-9]+)$/) print; next }
    f==7 { if ($1 == "oom_kill") { print "===OOM==="; print } }
  ' /proc/uptime /proc/loadavg /proc/stat /proc/meminfo /proc/net/dev /proc/diskstats /proc/vmstat 2>/dev/null
  printf '===DF===\n'
  $to df -PT -B1 -x nfs -x nfs4 -x cifs 2>/dev/null || $to df -PT -B1 2>/dev/null
  printf '===DFI===\n'
  $to df -Pi -x tmpfs -x devtmpfs -x overlay -x squashfs -x nfs -x nfs4 -x cifs 2>/dev/null
  printf '===REBOOT===\n'
  [ -f /var/run/reboot-required ] && echo 1 || echo 0
  printf '===FAILED_UNITS===\n'
  if command -v systemctl >/dev/null 2>&1; then
    $to systemctl --failed --no-legend --plain --no-pager 2>/dev/null | awk '{print $1}' | head -n 10
  fi
  printf '===SSH_FAIL===\n'
  if command -v journalctl >/dev/null 2>&1; then
    $to journalctl -u ssh -u sshd --since "10 minutes ago" --no-pager -q 2>/dev/null | grep -cE 'Failed password|Invalid user|authentication failure' || true
  fi
  printf '<<<RSMON_FRAME_END>>>\n'
  tick=$((tick + 1))
  sleep 60 || exit 0
done
"#;

#[derive(Debug, Clone, Default)]
struct CpuTimes {
    idle_all: u64,
    total: u64,
}

/// Stateful stateful parser computing differential CPU%, Net B/s, and Disk IO B/s across frames.
#[derive(Debug, Default)]
pub struct HostStreamStatefulParser {
    cached_sys_info: SystemInfo,
    prev_uptime_secs: Option<f64>,
    prev_cpu_total: Option<CpuTimes>,
    prev_cpu_cores: Vec<CpuTimes>,
    prev_net_totals: HashMap<String, (u64, u64)>,
    prev_disk_sectors: HashMap<String, (u64, u64)>,
    cached_disks: Vec<DiskMountInfo>,
    cached_gpu_procs: Vec<GpuProcess>,
    cached_pid_cgroups: HashMap<u32, (Option<String>, Option<String>)>,
    cached_raw_sockets: Vec<RawHostListeningSocket>,
    prev_oom_kill: Option<u64>,
    cached_max_inode: Option<(String, f32)>,
    cached_failed_units: Vec<String>,
    cached_reboot_required: bool,
    cached_ssh_failed_10m: Option<u32>,
}

impl HostStreamStatefulParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn parse_frame(
        &mut self,
        raw_frame: &str,
    ) -> (SystemInfo, HostMetricsSample, Vec<RawHostListeningSocket>) {
        let sections = split_sections(raw_frame);

        if let Some(meta) = sections.get("META") {
            for line in meta.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    match k.trim() {
                        "hostname" => self.cached_sys_info.hostname = v.trim().to_string(),
                        "os" => self.cached_sys_info.os_name = v.trim().to_string(),
                        "kernel" => self.cached_sys_info.kernel = v.trim().to_string(),
                        "arch" => self.cached_sys_info.arch = v.trim().to_string(),
                        "cpu_model" => self.cached_sys_info.cpu_model = v.trim().to_string(),
                        "cores" => self.cached_sys_info.cpu_cores = v.trim().parse().unwrap_or(1),
                        _ => {}
                    }
                }
            }
        }
        let mut sys_info = self.cached_sys_info.clone();

        // Parse monotonic remote uptime
        let mut remote_uptime_f = 0.0_f64;
        if let Some(up) = sections.get("UPTIME") {
            if let Some(first) = up.split_whitespace().next() {
                remote_uptime_f = first.parse::<f64>().unwrap_or(0.0);
                sys_info.uptime_secs = remote_uptime_f as u64;
            }
        }

        let dt = match self.prev_uptime_secs {
            Some(prev) if remote_uptime_f > prev => (remote_uptime_f - prev).max(0.2),
            _ => 2.0,
        };
        if remote_uptime_f > 0.0 {
            self.prev_uptime_secs = Some(remote_uptime_f);
        }

        let now = Local::now();
        let mut sample = HostMetricsSample {
            timestamp_secs: now.timestamp(),
            time_label: now.format("%H:%M:%S").to_string(),
            ..Default::default()
        };

        // Load average
        if let Some(load) = sections.get("LOAD") {
            let mut parts = load.split_whitespace();
            sample.load_1 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
            sample.load_5 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
            sample.load_15 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
        }

        // CPU usage (total & per-core)
        if let Some(cpu_sec) = sections.get("CPU") {
            let mut curr_cores = Vec::new();
            for line in cpu_sec.lines() {
                let mut parts = line.split_whitespace();
                let Some(tag) = parts.next() else { continue };
                if !tag.starts_with("cpu") {
                    continue;
                }
                let nums: Vec<u64> = parts.filter_map(|v| v.parse::<u64>().ok()).collect();
                if nums.len() < 4 {
                    continue;
                }
                let user = nums[0];
                let nice = nums[1];
                let system = nums[2];
                let idle = nums[3];
                let iowait = nums.get(4).copied().unwrap_or(0);
                let irq = nums.get(5).copied().unwrap_or(0);
                let softirq = nums.get(6).copied().unwrap_or(0);
                let steal = nums.get(7).copied().unwrap_or(0);

                let idle_all = idle.saturating_add(iowait);
                let non_idle = user
                    .saturating_add(nice)
                    .saturating_add(system)
                    .saturating_add(irq)
                    .saturating_add(softirq)
                    .saturating_add(steal);
                let total = idle_all.saturating_add(non_idle);
                let ct = CpuTimes { idle_all, total };

                if tag == "cpu" {
                    if let Some(ref prev) = self.prev_cpu_total {
                        sample.cpu_total_pct = calc_cpu_pct(prev, &ct);
                    }
                    self.prev_cpu_total = Some(ct);
                } else {
                    curr_cores.push(ct);
                }
            }

            if !curr_cores.is_empty() {
                if self.prev_cpu_cores.len() == curr_cores.len() {
                    sample.cpu_per_core_pct = self
                        .prev_cpu_cores
                        .iter()
                        .zip(curr_cores.iter())
                        .map(|(p, c)| calc_cpu_pct(p, c))
                        .collect();
                } else {
                    sample.cpu_per_core_pct = vec![0.0; curr_cores.len()];
                }
                if sys_info.cpu_cores == 0 {
                    sys_info.cpu_cores = curr_cores.len();
                }
                self.prev_cpu_cores = curr_cores;
            }
        }

        // Memory & Swap
        if let Some(mem_sec) = sections.get("MEM") {
            let mut mem_map: HashMap<&str, u64> = HashMap::new();
            for line in mem_sec.lines() {
                if let Some((k, rest)) = line.split_once(':') {
                    if let Some(num_str) = rest.split_whitespace().next() {
                        if let Ok(kb) = num_str.parse::<u64>() {
                            mem_map.insert(k.trim(), kb.saturating_mul(1024));
                        }
                    }
                }
            }
            let total = mem_map.get("MemTotal").copied().unwrap_or(0);
            let free = mem_map.get("MemFree").copied().unwrap_or(0);
            let buffers = mem_map.get("Buffers").copied().unwrap_or(0);
            let cached = mem_map.get("Cached").copied().unwrap_or(0);
            let sreclaim = mem_map.get("SReclaimable").copied().unwrap_or(0);
            let avail = mem_map
                .get("MemAvailable")
                .copied()
                .unwrap_or_else(|| free.saturating_add(buffers).saturating_add(cached));

            sample.mem_total_bytes = total;
            sample.mem_available_bytes = avail.min(total);
            sample.mem_used_bytes = total.saturating_sub(sample.mem_available_bytes);
            sample.mem_cached_bytes = buffers.saturating_add(cached).saturating_add(sreclaim);
            sample.swap_total_bytes = mem_map.get("SwapTotal").copied().unwrap_or(0);
            let swap_free = mem_map.get("SwapFree").copied().unwrap_or(0);
            sample.swap_used_bytes = sample.swap_total_bytes.saturating_sub(swap_free);
        }

        // Network interfaces & rates
        if let Some(net_sec) = sections.get("NET") {
            let mut curr_net = HashMap::new();
            let mut if_samples = Vec::new();
            let mut agg_rx_bps = 0.0;
            let mut agg_tx_bps = 0.0;

            for line in net_sec.lines() {
                let Some((iface_raw, stats_raw)) = line.split_once(':') else {
                    continue;
                };
                let iface = iface_raw.trim();
                if iface.is_empty() || iface == "lo" {
                    continue;
                }
                let cols: Vec<u64> = stats_raw
                    .split_whitespace()
                    .filter_map(|s| s.parse::<u64>().ok())
                    .collect();
                if cols.len() < 10 {
                    continue;
                }
                let rx_bytes = cols[0];
                let tx_bytes = cols[8];
                curr_net.insert(iface.to_string(), (rx_bytes, tx_bytes));

                let (rx_bps, tx_bps) = match self.prev_net_totals.get(iface) {
                    Some(&(prev_rx, prev_tx)) => (
                        rx_bytes.saturating_sub(prev_rx) as f64 / dt,
                        tx_bytes.saturating_sub(prev_tx) as f64 / dt,
                    ),
                    None => (0.0, 0.0),
                };

                if !is_virtual_container_iface(iface) {
                    agg_rx_bps += rx_bps;
                    agg_tx_bps += tx_bps;
                    if_samples.push(NetIfSample {
                        name: iface.to_string(),
                        rx_bps,
                        tx_bps,
                        total_rx_bytes: rx_bytes,
                        total_tx_bytes: tx_bytes,
                    });
                }
            }
            self.prev_net_totals = curr_net;
            sample.net_rx_bps = agg_rx_bps;
            sample.net_tx_bps = agg_tx_bps;
            sample.net_interfaces = if_samples;
        }

        // Disk block IO rates (/proc/diskstats)
        if let Some(disk_sec) = sections.get("DISKIO") {
            let mut curr_disk = HashMap::new();
            let mut agg_rd_bps = 0.0;
            let mut agg_wr_bps = 0.0;

            for line in disk_sec.lines() {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() < 10 {
                    continue;
                }
                let dev = cols[2];
                if !is_whole_physical_disk(dev) {
                    continue;
                }
                let rd_sectors = cols[5].parse::<u64>().unwrap_or(0);
                let wr_sectors = cols[9].parse::<u64>().unwrap_or(0);
                curr_disk.insert(dev.to_string(), (rd_sectors, wr_sectors));

                if let Some(&(prev_rd, prev_wr)) = self.prev_disk_sectors.get(dev) {
                    agg_rd_bps += (rd_sectors.saturating_sub(prev_rd) * 512) as f64 / dt;
                    agg_wr_bps += (wr_sectors.saturating_sub(prev_wr) * 512) as f64 / dt;
                }
            }
            self.prev_disk_sectors = curr_disk;
            sample.disk_read_bps = agg_rd_bps;
            sample.disk_write_bps = agg_wr_bps;
        }

        // Disk mount capacities (`df -PT -B1`)
        if let Some(df_sec) = sections.get("DF") {
            let parsed_df = parse_df_mounts(df_sec);
            if !parsed_df.is_empty() {
                self.cached_disks = parsed_df;
            }
        }
        sample.disks = self.cached_disks.clone();

        // OOM kill counter (`/proc/vmstat oom_kill`)
        if let Some(oom_sec) = sections.get("OOM") {
            if let Some(val) = oom_sec
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u64>().ok())
            {
                if let Some(prev) = self.prev_oom_kill {
                    sample.oom_kill_delta = val.saturating_sub(prev);
                }
                self.prev_oom_kill = Some(val);
                sample.oom_kill_count = Some(val);
            }
        }

        // Highest inode usage (`df -Pi`)
        if let Some(dfi_sec) = sections.get("DFI") {
            self.cached_max_inode = parse_max_inode_usage(dfi_sec);
        }
        sample.max_inode_pct = self.cached_max_inode.clone();

        // Reboot-required flag, failed systemd units, recent failed SSH logins (cached every ~30s)
        if let Some(rb) = sections.get("REBOOT") {
            self.cached_reboot_required = rb.trim() == "1";
        }
        sample.reboot_required = self.cached_reboot_required;

        if let Some(fu) = sections.get("FAILED_UNITS") {
            self.cached_failed_units = fu
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with("UNIT") && !l.starts_with('●'))
                .map(|l| l.to_string())
                .collect();
        }
        sample.failed_units = self.cached_failed_units.clone();

        if let Some(sf) = sections.get("SSH_FAIL") {
            if let Some(n) = sf.trim().lines().last().and_then(|l| l.trim().parse::<u32>().ok()) {
                self.cached_ssh_failed_10m = Some(n);
            }
        }
        sample.ssh_failed_logins_10m = self.cached_ssh_failed_10m;

        // GPU (NVIDIA via nvidia-smi CSV, AMD via amdgpu sysfs)
        if let Some(nv) = sections.get("GPU_NV") {
            sample.gpus = parse_nvidia_gpus(nv);
        } else if let Some(amd) = sections.get("GPU_AMD") {
            sample.gpus = parse_amd_gpus(amd);
        }
        if let Some(procs) = sections.get("GPU_PROC") {
            let cg = sections
                .get("GPU_PROC_CG")
                .map(|s| s.as_str())
                .unwrap_or_default();
            self.cached_gpu_procs = parse_nvidia_gpu_procs(procs, cg);
        }
        if !sample.gpus.is_empty() {
            let mut procs = self.cached_gpu_procs.clone();
            for p in &mut procs {
                p.gpu_index = sample
                    .gpus
                    .iter()
                    .find(|g| g.uuid == p.gpu_uuid)
                    .map(|g| g.index);
            }
            sample.gpu_processes = procs;
        }

        // Incremental PID -> cgroup cache (remote script only sends newly seen PIDs every 12s)
        if let Some(cg_sec) = sections.get("CGROUP") {
            for line in cg_sec.lines() {
                if let Some((pid_str, cg_raw)) = line.split_once('|') {
                    if let Ok(pid) = pid_str.trim().parse::<u32>() {
                        let cid = extract_container_id_from_cgroup(cg_raw);
                        let unit = extract_systemd_unit_from_cgroup(cg_raw);
                        self.cached_pid_cgroups.insert(pid, (cid, unit));
                    }
                }
            }
        }

        // Parse `ss -H -tulnp` when present (every 12s); reuse cached sockets on intermediate ticks
        let raw_sockets = if let Some(ss) = sections.get("SS") {
            let parsed = parse_ss_listening(ss, &self.cached_pid_cgroups);
            // Retain only PIDs still active in current `ss` snapshot to keep cache bounded
            let live_pids: std::collections::HashSet<u32> =
                parsed.iter().filter_map(|s| s.pid).collect();
            self.cached_pid_cgroups.retain(|p, _| live_pids.contains(p));
            self.cached_raw_sockets = parsed.clone();
            parsed
        } else {
            self.cached_raw_sockets.clone()
        };

        (sys_info, sample, raw_sockets)
    }
}

fn calc_cpu_pct(prev: &CpuTimes, curr: &CpuTimes) -> f32 {
    let total_d = curr.total.saturating_sub(prev.total);
    let idle_d = curr.idle_all.saturating_sub(prev.idle_all);
    if total_d == 0 {
        0.0
    } else {
        ((total_d.saturating_sub(idle_d) as f64 / total_d as f64) * 100.0).clamp(0.0, 100.0) as f32
    }
}

/// Parse a numeric nvidia-smi / sysfs field; `[N/A]`, `[Not Supported]`, empty -> None.
fn parse_opt_f32(raw: &str) -> Option<f32> {
    let v = raw.trim().parse::<f32>().ok()?;
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

/// Parse `nvidia-smi --query-gpu=index,uuid,utilization.gpu,utilization.memory,memory.used,
/// memory.total,temperature.gpu,power.draw,power.limit,fan.speed,name --format=csv,noheader,nounits`.
/// `name` is last so that any comma inside a product name is preserved.
pub fn parse_nvidia_gpus(raw: &str) -> Vec<GpuSample> {
    const MIB: u64 = 1024 * 1024;
    let mut gpus = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.splitn(11, ',').map(|s| s.trim()).collect();
        if cols.len() < 11 {
            continue;
        }
        let Ok(index) = cols[0].parse::<u32>() else {
            continue;
        };
        let mem_used = parse_opt_f32(cols[4]).unwrap_or(0.0).max(0.0) as u64;
        let mem_total = parse_opt_f32(cols[5]).unwrap_or(0.0).max(0.0) as u64;
        gpus.push(GpuSample {
            index,
            vendor: "NVIDIA",
            name: cols[10].to_string(),
            uuid: cols[1].to_string(),
            util_pct: parse_opt_f32(cols[2]),
            mem_util_pct: parse_opt_f32(cols[3]),
            mem_used_bytes: mem_used.saturating_mul(MIB),
            mem_total_bytes: mem_total.saturating_mul(MIB),
            temp_c: parse_opt_f32(cols[6]),
            power_w: parse_opt_f32(cols[7]),
            power_limit_w: parse_opt_f32(cols[8]),
            fan_pct: parse_opt_f32(cols[9]),
        });
    }
    gpus
}

/// Parse AMD sysfs lines: `card|busy%|vram_used_B|vram_total_B|temp_milliC|power_uW|cap_uW|name`.
pub fn parse_amd_gpus(raw: &str) -> Vec<GpuSample> {
    let mut gpus = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.splitn(8, '|').map(|s| s.trim()).collect();
        if cols.len() < 4 || !cols[0].starts_with("card") {
            continue;
        }
        let index = cols[0]
            .trim_start_matches("card")
            .parse::<u32>()
            .unwrap_or(gpus.len() as u32);
        let get = |i: usize| cols.get(i).copied().unwrap_or("");
        let name = if get(7).is_empty() {
            format!("AMD GPU ({})", cols[0])
        } else {
            get(7).to_string()
        };
        gpus.push(GpuSample {
            index,
            vendor: "AMD",
            name,
            uuid: cols[0].to_string(),
            util_pct: parse_opt_f32(get(1)),
            mem_util_pct: None,
            mem_used_bytes: get(2).parse().unwrap_or(0),
            mem_total_bytes: get(3).parse().unwrap_or(0),
            temp_c: parse_opt_f32(get(4)).map(|v| v / 1000.0),
            power_w: parse_opt_f32(get(5)).map(|v| v / 1_000_000.0),
            power_limit_w: parse_opt_f32(get(6)).map(|v| v / 1_000_000.0),
            fan_pct: None,
        });
    }
    gpus
}

/// Parse `nvidia-smi --query-compute-apps=gpu_uuid,pid,process_name,used_memory
/// --format=csv,noheader,nounits` plus `pid|cgroup;...` lines for container attribution.
pub fn parse_nvidia_gpu_procs(raw: &str, cgroup_raw: &str) -> Vec<GpuProcess> {
    let mut pid_cg: HashMap<u32, Option<String>> = HashMap::new();
    for line in cgroup_raw.lines() {
        if let Some((pid_str, cg)) = line.split_once('|') {
            if let Ok(pid) = pid_str.trim().parse::<u32>() {
                pid_cg.insert(pid, extract_container_id_from_cgroup(cg));
            }
        }
    }

    let mut procs = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if cols.len() < 4 {
            continue;
        }
        let Ok(pid) = cols[1].parse::<u32>() else {
            continue;
        };
        // process_name may contain commas; used_memory is always the last column.
        let used_mib = cols[cols.len() - 1].parse::<u64>().ok();
        let process_name = cols[2..cols.len() - 1].join(",");
        procs.push(GpuProcess {
            gpu_uuid: cols[0].to_string(),
            gpu_index: None,
            pid,
            process_name,
            used_mem_bytes: used_mib.map(|m| m.saturating_mul(1024 * 1024)),
            container_id: pid_cg.get(&pid).cloned().flatten(),
        });
    }
    procs.sort_by(|a, b| b.used_mem_bytes.cmp(&a.used_mem_bytes));
    procs
}

fn is_virtual_container_iface(iface: &str) -> bool {
    iface.starts_with("veth")
        || iface.starts_with("docker")
        || iface.starts_with("br-")
        || iface.starts_with("cni")
        || iface.starts_with("flannel")
        || iface.starts_with("virbr")
        || iface.starts_with("cali")
}

fn is_whole_physical_disk(dev: &str) -> bool {
    if dev.starts_with("loop")
        || dev.starts_with("ram")
        || dev.starts_with("dm-")
        || dev.starts_with("sr")
        || dev.starts_with("zram")
    {
        return false;
    }
    if dev.starts_with("nvme") || dev.starts_with("mmcblk") {
        // e.g. `nvme0n1` is whole disk; `nvme0n1p1` is partition
        if let Some(idx) = dev.rfind('p') {
            let after = &dev[idx + 1..];
            let before = &dev[..idx];
            if !after.is_empty()
                && after.chars().all(|c| c.is_ascii_digit())
                && before.ends_with(|c: char| c.is_ascii_digit())
            {
                return false;
            }
        }
        return true;
    }
    if dev.starts_with("sd")
        || dev.starts_with("vd")
        || dev.starts_with("xvd")
        || dev.starts_with("hd")
    {
        // `vda` is whole disk; `vda1` ends with digit
        return !dev.ends_with(|c: char| c.is_ascii_digit());
    }
    false
}

fn parse_max_inode_usage(dfi_sec: &str) -> Option<(String, f32)> {
    let mut best: Option<(String, f32)> = None;
    for line in dfi_sec.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 6 {
            continue;
        }
        let dev = cols[0];
        if !dev.starts_with('/') {
            continue;
        }
        let pct_str = cols[4].trim_end_matches('%');
        let Ok(pct) = pct_str.parse::<f32>() else {
            continue;
        };
        let mount = cols[5..].join(" ");
        if mount.starts_with("/snap") || mount.starts_with("/run") {
            continue;
        }
        if best.as_ref().map(|(_, p)| pct > *p).unwrap_or(true) {
            best = Some((mount, pct));
        }
    }
    best
}

fn parse_df_mounts(df_sec: &str) -> Vec<DiskMountInfo> {
    let mut mounts = Vec::new();
    let ignored_fs = [
        "tmpfs",
        "devtmpfs",
        "overlay",
        "squashfs",
        "proc",
        "sysfs",
        "cgroup",
        "cgroup2",
        "efivarfs",
        "nsfs",
        "tracefs",
        "debugfs",
        "fuse.portal",
    ];

    for (idx, line) in df_sec.lines().enumerate() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 7 {
            continue;
        }
        if idx == 0 && cols[0].eq_ignore_ascii_case("Filesystem") {
            continue;
        }
        let device = cols[0];
        let fs_type = cols[1];
        if ignored_fs.iter().any(|f| fs_type.eq_ignore_ascii_case(f)) {
            continue;
        }
        let mount_point = cols[6];
        if mount_point.starts_with("/snap/")
            || mount_point.starts_with("/var/lib/docker/overlay2")
            || mount_point.starts_with("/run/")
            || mount_point == "/boot/efi"
        {
            continue;
        }
        let Ok(total_bytes) = cols[2].parse::<u64>() else {
            continue;
        };
        if total_bytes == 0 {
            continue;
        }
        let used_bytes = cols[3].parse::<u64>().unwrap_or(0);
        let avail_bytes = cols[4].parse::<u64>().unwrap_or(0);
        mounts.push(DiskMountInfo {
            device: device.to_string(),
            mount_point: mount_point.to_string(),
            total_bytes,
            used_bytes,
            avail_bytes,
        });
    }
    mounts
}

fn split_sections(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut curr_key: Option<String> = None;
    let mut curr_buf = String::new();

    for line in raw.lines() {
        if let Some(inner) = line
            .strip_prefix("===")
            .and_then(|s| s.strip_suffix("==="))
        {
            if let Some(k) = curr_key.take() {
                map.insert(k, std::mem::take(&mut curr_buf));
            }
            curr_key = Some(inner.to_string());
        } else if curr_key.is_some() {
            curr_buf.push_str(line);
            curr_buf.push('\n');
        }
    }
    if let Some(k) = curr_key {
        map.insert(k, curr_buf);
    }
    map
}

/// Extract a 64-character lowercase hexadecimal Docker/containerd container ID from cgroup v1 or v2 paths.
pub fn extract_container_id_from_cgroup(cg_raw: &str) -> Option<String> {
    // Check every token split by `/`, `-`, `.`, `:`, `;` for a 64-char hex string
    for token in cg_raw.split(|c: char| !c.is_ascii_hexdigit()) {
        if token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(token.to_ascii_lowercase());
        }
    }
    None
}

pub fn extract_systemd_unit_from_cgroup(cg_raw: &str) -> Option<String> {
    for part in cg_raw.split(|c| c == '/' || c == ';') {
        let trimmed = part.trim();
        if trimmed.ends_with(".service") && !trimmed.starts_with("docker") {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Parse `ss -H -tulnp` output lines into structured listening sockets.
pub fn parse_ss_listening(
    ss_raw: &str,
    pid_cgroups: &HashMap<u32, (Option<String>, Option<String>)>,
) -> Vec<RawHostListeningSocket> {
    let mut sockets = Vec::new();

    for line in ss_raw.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 {
            continue;
        }
        let proto = cols[0].to_ascii_uppercase();
        let state = cols[1];
        // For TCP we want LISTEN; for UDP `ss -ulnp` shows UNCONN
        if proto.starts_with("TCP") && state != "LISTEN" {
            continue;
        }
        let local_addr_port = cols[4];
        let Some((bind_addr, port)) = split_ss_addr_port(local_addr_port) else {
            continue;
        };

        // Process column (e.g. `users:(("nginx",pid=1234,fd=6))`)
        let proc_blob = if cols.len() >= 7 {
            cols[6..].join(" ")
        } else if cols.len() == 6 && cols[5].starts_with("users:") {
            cols[5].to_string()
        } else {
            String::new()
        };

        let (proc_name, pid) = parse_ss_users_field(&proc_blob);
        let (cgroup_container_id, systemd_unit) = pid
            .and_then(|p| pid_cgroups.get(&p).cloned())
            .unwrap_or((None, None));

        sockets.push(RawHostListeningSocket {
            protocol: proto,
            bind_addr,
            port,
            pid,
            process_name: proc_name,
            cgroup_container_id,
            systemd_unit,
        });
    }

    sockets
}

fn split_ss_addr_port(addr_port: &str) -> Option<(String, u16)> {
    let (raw_addr, port_str) = addr_port.rsplit_once(':')?;
    let port = port_str.parse::<u16>().ok()?;
    // Strip interface zone like `0.0.0.0%wlp3s0` or `[::]` brackets
    let cleaned_addr = raw_addr
        .split('%')
        .next()
        .unwrap_or(raw_addr)
        .trim_start_matches('[')
        .trim_end_matches(']');
    let addr = if cleaned_addr == "*" || cleaned_addr.is_empty() {
        "0.0.0.0".to_string()
    } else {
        cleaned_addr.to_string()
    };
    Some((addr, port))
}

fn parse_ss_users_field(blob: &str) -> (String, Option<u32>) {
    // Format: users:(("hbbs",pid=4120,fd=11),...)
    let mut name = String::new();
    if let Some(first_quote) = blob.find('"') {
        let rest = &blob[first_quote + 1..];
        if let Some(end_quote) = rest.find('"') {
            name = rest[..end_quote].to_string();
        }
    }
    let pid = blob.find("pid=").and_then(|idx| {
        let after = &blob[idx + 4..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u32>().ok()
    });
    if name.is_empty() {
        name = "kernel/unknown".to_string();
    }
    (name, pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cgroup_container_id_extraction_v1_and_v2() {
        let v2 = "0::/system.slice/docker-8f4e2b91a0c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9.scope;";
        assert_eq!(
            extract_container_id_from_cgroup(v2).as_deref(),
            Some("8f4e2b91a0c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9")
        );

        let v1 = "12:pids:/docker/11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff;1:name=systemd:/";
        assert_eq!(
            extract_container_id_from_cgroup(v1).as_deref(),
            Some("11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff")
        );

        let native = "0::/system.slice/ssh.service;";
        assert_eq!(extract_container_id_from_cgroup(native), None);
        assert_eq!(
            extract_systemd_unit_from_cgroup(native).as_deref(),
            Some("ssh.service")
        );
    }

    #[test]
    fn test_parse_nvidia_gpus_and_procs() {
        let nv = "0, GPU-aaaa-1111, 87, 41, 20480, 24576, 71, 285.43, 350.00, 64, NVIDIA GeForce RTX 3090\n\
1, GPU-bbbb-2222, [N/A], [N/A], 0, 81920, 35, [N/A], [N/A], [N/A], NVIDIA A100-SXM4-80GB, Rev, X\n\
NVIDIA-SMI has failed because it couldn't communicate with the NVIDIA driver.\n";
        let gpus = parse_nvidia_gpus(nv);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].index, 0);
        assert_eq!(gpus[0].name, "NVIDIA GeForce RTX 3090");
        assert_eq!(gpus[0].util_pct, Some(87.0));
        assert_eq!(gpus[0].mem_used_bytes, 20480 * 1024 * 1024);
        assert_eq!(gpus[0].mem_total_bytes, 24576 * 1024 * 1024);
        assert_eq!(gpus[0].power_w, Some(285.43));
        assert_eq!(gpus[0].fan_pct, Some(64.0));
        assert_eq!(gpus[1].util_pct, None);
        assert_eq!(gpus[1].fan_pct, None);
        assert_eq!(gpus[1].name, "NVIDIA A100-SXM4-80GB, Rev, X");

        let cid = "8f4e2b91a0c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9";
        let procs_raw = "GPU-aaaa-1111, 4321, /usr/bin/python3, 18000\nGPU-aaaa-1111, 999, ollama, 2048\n";
        let cg = format!("4321|0::/system.slice/docker-{}.scope;\n999|0::/system.slice/ollama.service;\n", cid);
        let procs = parse_nvidia_gpu_procs(procs_raw, &cg);
        assert_eq!(procs.len(), 2);
        assert_eq!(procs[0].pid, 4321);
        assert_eq!(procs[0].process_name, "/usr/bin/python3");
        assert_eq!(procs[0].used_mem_bytes, Some(18000 * 1024 * 1024));
        assert_eq!(procs[0].container_id.as_deref(), Some(cid));
        assert_eq!(procs[1].container_id, None);
    }

    #[test]
    fn test_parse_amd_gpus() {
        let amd = "card0|35|4294967296|17163091968|52000|78000000|203000000|AMD Radeon RX 6800 XT\ncard1|||||||\n";
        let gpus = parse_amd_gpus(amd);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].vendor, "AMD");
        assert_eq!(gpus[0].util_pct, Some(35.0));
        assert_eq!(gpus[0].temp_c, Some(52.0));
        assert_eq!(gpus[0].power_w, Some(78.0));
        assert_eq!(gpus[0].power_limit_w, Some(203.0));
        assert_eq!(gpus[0].mem_total_bytes, 17163091968);
        assert_eq!(gpus[1].index, 1);
        assert_eq!(gpus[1].name, "AMD GPU (card1)");
        assert_eq!(gpus[1].util_pct, None);
    }

    #[test]
    fn test_frame_with_gpu_sections_and_proc_cache() {
        let mut parser = HostStreamStatefulParser::new();
        let f1 = "===GPU_NV===\n0, GPU-aaaa-1111, 50, 10, 1024, 8192, 60, 100, 200, 30, Tesla T4\n===GPU_PROC===\nGPU-aaaa-1111, 77, python, 512\n===GPU_PROC_CG===\n";
        let (_, s1, _) = parser.parse_frame(f1);
        assert_eq!(s1.gpus.len(), 1);
        assert_eq!(s1.gpu_processes.len(), 1);
        assert_eq!(s1.gpu_processes[0].gpu_index, Some(0));
        assert_eq!(s1.gpu_avg_util_pct(), Some(50.0));
        assert_eq!(s1.gpu_mem_pct(), Some(12.5));

        // Process list is cached across frames that omit GPU_PROC.
        let f2 = "===GPU_NV===\n0, GPU-aaaa-1111, 70, 10, 1024, 8192, 60, 100, 200, 30, Tesla T4\n";
        let (_, s2, _) = parser.parse_frame(f2);
        assert_eq!(s2.gpu_processes.len(), 1);

        // Empty GPU_PROC clears the cache.
        let f3 = "===GPU_NV===\n0, GPU-aaaa-1111, 0, 0, 0, 8192, 40, 30, 200, 30, Tesla T4\n===GPU_PROC===\n\n===GPU_PROC_CG===\n";
        let (_, s3, _) = parser.parse_frame(f3);
        assert!(s3.gpu_processes.is_empty());

        // Hosts without GPU sections report no GPUs.
        let (_, s4, _) = HostStreamStatefulParser::new().parse_frame("===LOAD===\n0.1 0.2 0.3 1/2 3\n");
        assert!(s4.gpus.is_empty());
        assert_eq!(s4.gpu_avg_util_pct(), None);
    }

    #[test]
    fn test_parse_ss_listening_with_host_network_container() {
        let cid = "8f4e2b91a0c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9".to_string();
        let mut cgroups = HashMap::new();
        cgroups.insert(4120, (Some(cid.clone()), None));
        cgroups.insert(882, (None, Some("sshd.service".to_string())));

        let ss_sample = r#"tcp   LISTEN 0      4096         0.0.0.0:21116      0.0.0.0:*    users:(("hbbs",pid=4120,fd=12))
udp   UNCONN 0      0            0.0.0.0:21116      0.0.0.0:*    users:(("hbbs",pid=4120,fd=11))
tcp   LISTEN 0      128          127.0.0.1:9000     0.0.0.0:*    users:(("docker-proxy",pid=1992,fd=4))
tcp   LISTEN 0      128             [::]:22            [::]:*    users:(("sshd",pid=882,fd=3))"#;

        let parsed = parse_ss_listening(ss_sample, &cgroups);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].port, 21116);
        assert_eq!(parsed[0].process_name, "hbbs");
        assert_eq!(parsed[0].cgroup_container_id, Some(cid));
        assert_eq!(parsed[2].bind_addr, "127.0.0.1");
        assert_eq!(parsed[2].port, 9000);
        assert_eq!(parsed[3].port, 22);
        assert_eq!(parsed[3].systemd_unit.as_deref(), Some("sshd.service"));
    }

    #[test]
    fn test_meta_and_sockets_cached_across_lightweight_frames() {
        let mut parser = HostStreamStatefulParser::new();
        let f0 = "\
===META===
hostname=prod-01
os=Ubuntu 24.04
kernel=6.8.0
arch=x86_64
cpu_model=Xeon
cores=4
===UPTIME===
1000.0 500.0
===SS===
tcp LISTEN 0 128 0.0.0.0:80 0.0.0.0:* users:((\"nginx\",pid=1234,fd=6))
===CGROUP===
1234|0::/system.slice/nginx.service
";
        let (sys0, _m0, socks0) = parser.parse_frame(f0);
        assert_eq!(sys0.hostname, "prod-01");
        assert_eq!(sys0.cpu_cores, 4);
        assert_eq!(socks0.len(), 1);
        assert_eq!(socks0[0].systemd_unit.as_deref(), Some("nginx.service"));

        // Frame 1 omits META, SS, and CGROUP -> parser preserves cached sys_info & sockets!
        let f1 = "\
===UPTIME===
1002.0 502.0
===LOAD===
0.10 0.20 0.30 1/100 999
";
        let (sys1, _m1, socks1) = parser.parse_frame(f1);
        assert_eq!(sys1.hostname, "prod-01");
        assert_eq!(sys1.os_name, "Ubuntu 24.04");
        assert_eq!(sys1.uptime_secs, 1002);
        assert_eq!(socks1.len(), 1);
        assert_eq!(socks1[0].port, 80);
    }
}
