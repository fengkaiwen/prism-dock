use crate::correlator::{infer_service_role, is_loopback_addr};
use crate::model::{
    BackendEvent, ContainerServiceInfo, DockerSnapshot, LogEntry, PortBindingInfo, PortExposureKind,
};
use bollard::container::LogOutput;
use bollard::models::{
    ContainerStatsResponse, ContainerSummaryStateEnum, HealthStatusEnum, PortSummary,
    PortSummaryTypeEnum, RestartPolicyNameEnum,
};
use bollard::query_parameters::{
    ListContainersOptionsBuilder, LogsOptionsBuilder, StatsOptionsBuilder,
};
use bollard::{Docker, API_DEFAULT_VERSION};
use futures::channel::mpsc as futures_mpsc;
use futures::{SinkExt, StreamExt};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default)]
struct CachedContainerInspect {
    state_key: String,
    last_tick: u64,
    root_pid: Option<u32>,
    health: Option<String>,
    restart_count: u32,
    exit_code: Option<i64>,
    oom_killed: bool,
    finished_at: Option<i64>,
    restart_policy: Option<String>,
    network_mode: Option<String>,
}

type CachedStatsTuple = (f32, u64, u64, f32, u64, u64, u64, u64);

#[derive(Debug, Default)]
pub struct DockerCollectorState {
    /// container_id -> (prev_container_cpu_ns, prev_system_cpu_ns)
    prev_cpu: HashMap<String, (u64, u64)>,
    /// container_id -> last computed (cpu_pct, mem_used, mem_limit, mem_pct, rx, tx, blk_r, blk_w)
    cached_stats: HashMap<String, CachedStatsTuple>,
    /// container_id -> (cached main process string, cached PID set)
    cached_top: HashMap<String, (String, HashSet<u32>)>,
    /// container_id -> cached inspect fields for BOTH running and stopped containers keyed by `(id, state_key)`
    cached_inspect: HashMap<String, CachedContainerInspect>,
    pub tick_count: u64,
    docker_version: Option<String>,
}

/// Stable cache key from container summary state + health/exit tags, ignoring volatile uptime strings
/// like `"Up 5 minutes"` so running containers are NOT re-inspected every tick.
fn container_inspect_cache_key(
    state: &Option<ContainerSummaryStateEnum>,
    status: Option<&str>,
) -> String {
    let st = status.unwrap_or("");
    let health_tag = if st.contains("(unhealthy)") {
        "unhealthy"
    } else if st.contains("(health: starting)") {
        "starting"
    } else if st.contains("(healthy)") {
        "healthy"
    } else {
        "none"
    };
    let exited_code = if matches!(
        state,
        Some(ContainerSummaryStateEnum::EXITED) | Some(ContainerSummaryStateEnum::DEAD)
    ) {
        st.split('(')
            .nth(1)
            .and_then(|s| s.split(')').next())
            .unwrap_or("")
    } else {
        ""
    };
    format!("{:?}|{}|{}", state, health_tag, exited_code)
}

#[cfg(unix)]
pub async fn connect_docker_over_unix(socket_path: &str) -> Result<Docker, String> {
    let raw = Docker::connect_with_unix(socket_path, 20, API_DEFAULT_VERSION)
        .map_err(|e| format!("初始化 Docker 客户端失败: {}", e))?;
    let negotiated = tokio::time::timeout(std::time::Duration::from_secs(12), raw.negotiate_version())
        .await
        .map_err(|_| "连接远端 docker.sock 超时".to_string())?
        .map_err(|e| format!("协商远端 Docker API 版本失败: {}", e))?;
    Ok(negotiated)
}

#[cfg(windows)]
pub async fn connect_docker_over_http(http_url: &str) -> Result<Docker, String> {
    let raw = Docker::connect_with_http(http_url, 20, API_DEFAULT_VERSION)
        .map_err(|e| format!("初始化 Docker 客户端失败: {}", e))?;
    let negotiated = tokio::time::timeout(std::time::Duration::from_secs(12), raw.negotiate_version())
        .await
        .map_err(|_| "连接远端 docker.sock 隧道超时".to_string())?
        .map_err(|e| format!("协商远端 Docker API 版本失败: {}", e))?;
    Ok(negotiated)
}

pub async fn poll_docker_snapshot(
    docker: &Docker,
    state: &mut DockerCollectorState,
) -> (DockerSnapshot, HashMap<String, HashSet<u32>>) {
    poll_docker_snapshot_inner(docker, state, false).await
}

/// Lightweight patrol poll for unselected servers in Operator Mode: lists containers and lazily
/// inspects stopped/unhealthy ones, skipping per-container `stats` and `top` calls.
pub async fn poll_docker_lowfreq(
    docker: &Docker,
    state: &mut DockerCollectorState,
) -> (DockerSnapshot, HashMap<String, HashSet<u32>>) {
    poll_docker_snapshot_inner(docker, state, true).await
}

async fn poll_docker_snapshot_inner(
    docker: &Docker,
    state: &mut DockerCollectorState,
    lightweight: bool,
) -> (DockerSnapshot, HashMap<String, HashSet<u32>>) {
    if state.docker_version.is_none() {
        if let Ok(ver) = docker.version().await {
            state.docker_version = ver.version;
        }
    }

    let list_opts = ListContainersOptionsBuilder::new().all(true).build();
    let summaries = match tokio::time::timeout(
        std::time::Duration::from_secs(12),
        docker.list_containers(Some(list_opts)),
    )
    .await
    {
        Ok(Ok(list)) => list,
        Ok(Err(e)) => {
            return (
                DockerSnapshot {
                    available: false,
                    version: state.docker_version.clone(),
                    error: Some(format!("读取容器列表失败: {}", e)),
                    containers: Vec::new(),
                },
                HashMap::new(),
            );
        }
        Err(_) => {
            return (
                DockerSnapshot {
                    available: false,
                    version: state.docker_version.clone(),
                    error: Some("读取容器列表超时".to_string()),
                    containers: Vec::new(),
                },
                HashMap::new(),
            );
        }
    };

    let curr_tick = state.tick_count;
    // Stats every 2 ticks (~5s), Top processes every 12 ticks (~30s), Inspect cached by (id, state) with 60s refresh!
    let refresh_stats = curr_tick % 2 == 0;
    let refresh_top = curr_tick % 12 == 0;
    state.tick_count = curr_tick.wrapping_add(1);

    let cached_inspect_ref = &state.cached_inspect;
    let cached_stats_ref = &state.cached_stats;
    let cached_top_ref = &state.cached_top;
    let futs = summaries.iter().map(|sum| {
        let id = sum.id.clone().unwrap_or_default();
        let is_running = matches!(sum.state, Some(ContainerSummaryStateEnum::RUNNING));
        let state_key = container_inspect_cache_key(&sum.state, sum.status.as_deref());
        let need_inspect = !id.is_empty()
            && match cached_inspect_ref.get(&id) {
                None => true,
                Some(c) => c.state_key != state_key || curr_tick.saturating_sub(c.last_tick) >= 24,
            };
        let need_stats = is_running
            && !lightweight
            && (refresh_stats || !cached_stats_ref.contains_key(&id));
        let need_top = is_running
            && !lightweight
            && (refresh_top || !cached_top_ref.contains_key(&id));
        async move {
            if id.is_empty() {
                return (id, None, None, None);
            }
            if !is_running {
                if !need_inspect {
                    return (id, None, None, None);
                }
                let ins = tokio::time::timeout(
                    std::time::Duration::from_secs(4),
                    docker.inspect_container(&id, None),
                )
                .await
                .ok()
                .and_then(|r| r.ok());
                return (id, ins, None, None);
            }
            if lightweight {
                if !need_inspect {
                    return (id, None, None, None);
                }
                let ins = tokio::time::timeout(
                    std::time::Duration::from_secs(4),
                    docker.inspect_container(&id, None),
                )
                .await
                .ok()
                .and_then(|r| r.ok());
                return (id, ins, None, None);
            }

            let inspect_fut = async {
                if need_inspect {
                    tokio::time::timeout(
                        std::time::Duration::from_secs(4),
                        docker.inspect_container(&id, None),
                    )
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                } else {
                    None
                }
            };
            let stats_fut = async {
                if need_stats {
                    let stats_opts = StatsOptionsBuilder::new()
                        .stream(false)
                        .one_shot(true)
                        .build();
                    let mut stats_stream = docker.stats(&id, Some(stats_opts));
                    tokio::time::timeout(std::time::Duration::from_secs(4), stats_stream.next())
                        .await
                        .ok()
                        .flatten()
                        .and_then(|r| r.ok())
                } else {
                    None
                }
            };
            let top_fut = async {
                if need_top {
                    tokio::time::timeout(
                        std::time::Duration::from_secs(4),
                        docker.top_processes(&id, None),
                    )
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                } else {
                    None
                }
            };

            let (inspect, stats, top_res) = tokio::join!(inspect_fut, stats_fut, top_fut);
            (id, inspect, stats, top_res)
        }
    });

    let detail_results = futures::future::join_all(futs).await;
    let mut detail_map = HashMap::new();
    for (id, ins, st, top) in detail_results {
        if !id.is_empty() {
            detail_map.insert(id, (ins, st, top));
        }
    }

    let mut containers = Vec::with_capacity(summaries.len());
    let mut all_container_pids: HashMap<String, HashSet<u32>> = HashMap::new();

    for sum in summaries {
        let id = sum.id.unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let short_id = id.chars().take(12).collect::<String>();
        let name = sum
            .names
            .as_ref()
            .and_then(|v| v.first())
            .map(|n| n.trim_start_matches('/').to_string())
            .unwrap_or_else(|| short_id.clone());
        let image = sum.image.unwrap_or_else(|| "-".to_string());
        let fallback_cmd = sum.command.unwrap_or_default();
        let labels = sum.labels.unwrap_or_default();
        let compose_project = labels.get("com.docker.compose.project").cloned();
        let compose_service = labels.get("com.docker.compose.service").cloned();

        let state_str = match sum.state {
            Some(ContainerSummaryStateEnum::RUNNING) => "running",
            Some(ContainerSummaryStateEnum::PAUSED) => "paused",
            Some(ContainerSummaryStateEnum::RESTARTING) => "restarting",
            Some(ContainerSummaryStateEnum::EXITED) => "exited",
            Some(ContainerSummaryStateEnum::DEAD) => "dead",
            Some(ContainerSummaryStateEnum::CREATED) => "created",
            Some(ContainerSummaryStateEnum::REMOVING) => "removing",
            _ => "unknown",
        }
        .to_string();
        let status_text = sum.status.unwrap_or_else(|| state_str.clone());
        let mut network_mode = sum
            .host_config
            .and_then(|hc| hc.network_mode)
            .unwrap_or_else(|| "default".to_string());

        let state_key = container_inspect_cache_key(&sum.state, Some(status_text.as_str()));
        let is_running = matches!(sum.state, Some(ContainerSummaryStateEnum::RUNNING));
        let (inspect_opt, stats_opt, top_opt) = detail_map.remove(&id).unwrap_or((None, None, None));

        let mut root_pid: Option<u32> = None;
        let mut health: Option<String> = None;
        let mut restart_count: u32 = 0;
        let mut exit_code: Option<i64> = None;
        let mut oom_killed = false;
        let mut finished_at: Option<i64> = None;
        let mut restart_policy: Option<String> = None;

        if let Some(ins) = inspect_opt {
            if let Some(rc) = ins.restart_count {
                if rc > 0 {
                    restart_count = rc as u32;
                }
            }
            if let Some(hc) = ins.host_config {
                if let Some(nm) = hc.network_mode {
                    if !nm.is_empty() {
                        network_mode = nm;
                    }
                }
                if let Some(rp) = hc.restart_policy {
                    restart_policy = rp.name.map(|n| match n {
                        RestartPolicyNameEnum::ALWAYS => "always".to_string(),
                        RestartPolicyNameEnum::UNLESS_STOPPED => "unless-stopped".to_string(),
                        RestartPolicyNameEnum::ON_FAILURE => "on-failure".to_string(),
                        RestartPolicyNameEnum::NO => "no".to_string(),
                        RestartPolicyNameEnum::EMPTY => "no".to_string(),
                    });
                }
            }
            if let Some(st) = ins.state {
                if let Some(p) = st.pid {
                    if p > 0 {
                        root_pid = Some(p as u32);
                    }
                }
                exit_code = st.exit_code;
                oom_killed = st.oom_killed.unwrap_or(false);
                finished_at = st.finished_at.as_deref().and_then(parse_docker_rfc3339);
                if let Some(h) = st.health {
                    health = match h.status {
                        Some(HealthStatusEnum::HEALTHY) => Some("healthy".to_string()),
                        Some(HealthStatusEnum::UNHEALTHY) => Some("unhealthy".to_string()),
                        Some(HealthStatusEnum::STARTING) => Some("starting".to_string()),
                        _ => None,
                    };
                }
            }
            state.cached_inspect.insert(
                id.clone(),
                CachedContainerInspect {
                    state_key,
                    last_tick: curr_tick,
                    root_pid,
                    health: health.clone(),
                    restart_count,
                    exit_code,
                    oom_killed,
                    finished_at,
                    restart_policy: restart_policy.clone(),
                    network_mode: Some(network_mode.clone()),
                },
            );
        } else if let Some(cached) = state.cached_inspect.get(&id) {
            root_pid = cached.root_pid;
            health = cached.health.clone();
            restart_count = cached.restart_count;
            exit_code = cached.exit_code;
            oom_killed = cached.oom_killed;
            finished_at = cached.finished_at;
            restart_policy = cached.restart_policy.clone();
            if let Some(ref nm) = cached.network_mode {
                network_mode = nm.clone();
            }
        }

        // Process tree & PIDs inside container
        if let Some(top) = top_opt {
            let parsed_top = extract_top_info(&top.titles, &top.processes);
            state.cached_top.insert(id.clone(), parsed_top);
        }
        let (mut main_process, mut pid_set) = state
            .cached_top
            .get(&id)
            .cloned()
            .unwrap_or_else(|| (String::new(), HashSet::new()));
        if let Some(rp) = root_pid {
            pid_set.insert(rp);
        }
        if main_process.is_empty() {
            main_process = fallback_cmd.trim_matches('"').to_string();
        }
        all_container_pids.insert(id.clone(), pid_set);

        // Compute CPU / Mem / Net / BlkIO from one-shot cgroup counters (cached on intermediate ticks)
        let (cpu_pct, mem_usage_bytes, mem_limit_bytes, mem_pct, net_rx_bytes, net_tx_bytes, blk_read_bytes, blk_write_bytes) =
            if !is_running {
                state.prev_cpu.remove(&id);
                state.cached_stats.remove(&id);
                (0.0, 0, 0, 0.0, 0, 0, 0, 0)
            } else if let Some(ref st) = stats_opt {
                let metrics = compute_container_metrics(&id, st, &mut state.prev_cpu);
                state.cached_stats.insert(id.clone(), metrics);
                metrics
            } else if let Some(&cached) = state.cached_stats.get(&id) {
                cached
            } else {
                (0.0, 0, 0, 0.0, 0, 0, 0, 0)
            };

        let ports = convert_docker_port_summaries(sum.ports.as_deref().unwrap_or(&[]), &id, &name);
        let first_port = ports
            .first()
            .and_then(|p| p.container_port.or(p.host_port));
        let service_role = infer_service_role(
            &image,
            compose_service.as_deref(),
            &name,
            &main_process,
            first_port,
        );

        containers.push(ContainerServiceInfo {
            id,
            short_id,
            name,
            image,
            compose_project,
            compose_service,
            state: state_str,
            status_text,
            health,
            network_mode,
            root_pid,
            service_role,
            main_process,
            cpu_pct,
            mem_usage_bytes,
            mem_limit_bytes,
            mem_pct,
            net_rx_bytes,
            net_tx_bytes,
            blk_read_bytes,
            blk_write_bytes,
            ports,
            restart_count,
            exit_code,
            oom_killed,
            finished_at,
            restart_policy,
        });
    }

    let active_ids: HashSet<&str> = containers.iter().map(|c| c.id.as_str()).collect();
    state.cached_inspect.retain(|k, _| active_ids.contains(k.as_str()));
    state.cached_stats.retain(|k, _| active_ids.contains(k.as_str()));
    state.cached_top.retain(|k, _| active_ids.contains(k.as_str()));
    state.prev_cpu.retain(|k, _| active_ids.contains(k.as_str()));

    (
        DockerSnapshot {
            available: true,
            version: state.docker_version.clone(),
            error: None,
            containers,
        },
        all_container_pids,
    )
}

fn parse_docker_rfc3339(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() || s.starts_with("0001-01-01") {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.timestamp())
        .filter(|&ts| ts > 0)
}

fn extract_top_info(
    titles: &Option<Vec<String>>,
    processes: &Option<Vec<Vec<String>>>,
) -> (String, HashSet<u32>) {
    let mut pids = HashSet::new();
    let mut best_cmd = String::new();

    let Some(titles) = titles else {
        return (best_cmd, pids);
    };
    let Some(rows) = processes else {
        return (best_cmd, pids);
    };

    let pid_col = titles
        .iter()
        .position(|t| t.eq_ignore_ascii_case("PID"))
        .unwrap_or(1);
    let cmd_col = titles
        .iter()
        .position(|t| {
            t.eq_ignore_ascii_case("CMD")
                || t.eq_ignore_ascii_case("COMMAND")
                || t.eq_ignore_ascii_case("ARGS")
        })
        .unwrap_or_else(|| titles.len().saturating_sub(1));

    for row in rows {
        if let Some(pid_str) = row.get(pid_col) {
            if let Ok(p) = pid_str.trim().parse::<u32>() {
                pids.insert(p);
            }
        }
        if let Some(cmd) = row.get(cmd_col) {
            let trimmed = cmd.trim();
            if trimmed.is_empty() {
                continue;
            }
            // Prefer real worker/daemon binary over shell wrappers (`sh -c`, `bash /entrypoint.sh`, `tini`, `dumb-init`)
            let is_wrapper = trimmed.starts_with("/bin/sh")
                || trimmed.starts_with("sh ")
                || trimmed.starts_with("/bin/bash")
                || trimmed.starts_with("bash ")
                || trimmed.contains("entrypoint")
                || trimmed.contains("tini")
                || trimmed.contains("dumb-init");
            if best_cmd.is_empty() || (!is_wrapper && is_shell_wrapper(&best_cmd)) {
                best_cmd = trimmed.to_string();
            }
        }
    }

    (best_cmd, pids)
}

fn is_shell_wrapper(cmd: &str) -> bool {
    cmd.starts_with("/bin/sh")
        || cmd.starts_with("sh ")
        || cmd.starts_with("/bin/bash")
        || cmd.starts_with("bash ")
        || cmd.contains("entrypoint")
        || cmd.contains("tini")
        || cmd.contains("dumb-init")
}

fn compute_container_metrics(
    id: &str,
    st: &ContainerStatsResponse,
    prev_map: &mut HashMap<String, (u64, u64)>,
) -> (f32, u64, u64, f32, u64, u64, u64, u64) {
    // 1. CPU %
    let mut cpu_pct = 0.0_f32;
    if let Some(ref cpu) = st.cpu_stats {
        let curr_total = cpu
            .cpu_usage
            .as_ref()
            .and_then(|u| u.total_usage)
            .unwrap_or(0);
        let curr_sys = cpu.system_cpu_usage.unwrap_or(0);
        let online_cpus = cpu
            .online_cpus
            .or_else(|| {
                cpu.cpu_usage
                    .as_ref()
                    .and_then(|u| u.percpu_usage.as_ref().map(|v| v.len() as u32))
            })
            .unwrap_or(1)
            .max(1);

        if curr_total > 0 && curr_sys > 0 {
            if let Some(&(prev_total, prev_sys)) = prev_map.get(id) {
                let cpu_delta = curr_total.saturating_sub(prev_total);
                let sys_delta = curr_sys.saturating_sub(prev_sys);
                if sys_delta > 0 && cpu_delta <= sys_delta.saturating_mul(online_cpus as u64) {
                    cpu_pct = ((cpu_delta as f64 / sys_delta as f64)
                        * (online_cpus as f64)
                        * 100.0) as f32;
                }
            }
            prev_map.insert(id.to_string(), (curr_total, curr_sys));
        }
    }

    // 2. Memory (aligns with `docker stats`: usage - inactive_file/cache)
    let mut mem_used = 0_u64;
    let mut mem_limit = 0_u64;
    if let Some(ref mem) = st.memory_stats {
        let raw_usage = mem.usage.unwrap_or(0);
        mem_limit = mem.limit.unwrap_or(0);
        let cache_reclaim = mem
            .stats
            .as_ref()
            .and_then(|m| {
                m.get("inactive_file")
                    .or_else(|| m.get("total_inactive_file"))
                    .or_else(|| m.get("cache"))
                    .copied()
            })
            .unwrap_or(0);
        mem_used = raw_usage.saturating_sub(cache_reclaim);
    }
    let mem_pct = if mem_limit > 0 {
        ((mem_used as f64 / mem_limit as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };

    // 3. Network bytes
    let mut net_rx = 0_u64;
    let mut net_tx = 0_u64;
    if let Some(ref nets) = st.networks {
        for (_ifname, ns) in nets {
            net_rx = net_rx.saturating_add(ns.rx_bytes.unwrap_or(0));
            net_tx = net_tx.saturating_add(ns.tx_bytes.unwrap_or(0));
        }
    }

    // 4. Block IO bytes
    let mut blk_rd = 0_u64;
    let mut blk_wr = 0_u64;
    if let Some(ref blk) = st.blkio_stats {
        if let Some(ref entries) = blk.io_service_bytes_recursive {
            for entry in entries {
                if let (Some(op), Some(val)) = (entry.op.as_deref(), entry.value) {
                    if op.eq_ignore_ascii_case("read") {
                        blk_rd = blk_rd.saturating_add(val);
                    } else if op.eq_ignore_ascii_case("write") {
                        blk_wr = blk_wr.saturating_add(val);
                    }
                }
            }
        }
    }

    (
        cpu_pct,
        mem_used,
        mem_limit,
        mem_pct,
        net_rx,
        net_tx,
        blk_rd,
        blk_wr,
    )
}

fn convert_docker_port_summaries(
    ports: &[PortSummary],
    cid: &str,
    cname: &str,
) -> Vec<PortBindingInfo> {
    let mut result = Vec::new();
    // Deduplicate dual-stack IPv4 `0.0.0.0:8080->80` + IPv6 `:::8080->80`
    let mut seen: HashSet<(String, Option<u16>, u16, bool)> = HashSet::new();

    for p in ports {
        let proto = match p.typ {
            Some(PortSummaryTypeEnum::UDP) => "UDP",
            Some(PortSummaryTypeEnum::SCTP) => "SCTP",
            _ => "TCP",
        }
        .to_string();

        if let Some(pub_port) = p.public_port {
            let ip = p.ip.clone().unwrap_or_else(|| "0.0.0.0".to_string());
            let loopback = is_loopback_addr(&ip);
            let norm_ip = if loopback {
                "127.0.0.1".to_string()
            } else if ip == "::" || ip.is_empty() {
                "0.0.0.0".to_string()
            } else {
                ip
            };
            let key = (proto.clone(), Some(pub_port), p.private_port, loopback);
            if !seen.insert(key) {
                continue;
            }
            result.push(PortBindingInfo {
                protocol: proto,
                bind_addr: norm_ip,
                host_port: Some(pub_port),
                container_port: Some(p.private_port),
                exposure: if loopback {
                    PortExposureKind::Loopback
                } else {
                    PortExposureKind::Public
                },
                process_name: "docker-proxy".to_string(),
                pid: None,
                owner_container_id: Some(cid.to_string()),
                owner_container_name: Some(cname.to_string()),
                cgroup_hint: None,
                service_hint: String::new(),
            });
        } else {
            let key = (proto.clone(), None, p.private_port, false);
            if !seen.insert(key) {
                continue;
            }
            result.push(PortBindingInfo {
                protocol: proto,
                bind_addr: "bridge".to_string(),
                host_port: None,
                container_port: Some(p.private_port),
                exposure: PortExposureKind::ContainerInternal,
                process_name: cname.to_string(),
                pid: None,
                owner_container_id: Some(cid.to_string()),
                owner_container_name: Some(cname.to_string()),
                cgroup_hint: None,
                service_hint: String::new(),
            });
        }
    }

    result
}

/// Stream live stdout/stderr logs for a single container on demand until cancelled.
pub async fn stream_container_logs_task(
    docker: Docker,
    alias: String,
    container_id: String,
    mut event_tx: futures_mpsc::Sender<BackendEvent>,
) {
    let opts = LogsOptionsBuilder::new()
        .follow(true)
        .stdout(true)
        .stderr(true)
        .timestamps(true)
        .tail("200")
        .build();

    let mut stream = docker.logs(&container_id, Some(opts));
    let mut batch: Vec<LogEntry> = Vec::with_capacity(64);
    let mut flush_interval = tokio::time::interval(std::time::Duration::from_millis(80));
    flush_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            item = stream.next() => {
                match item {
                    Some(Ok(output)) => {
                        let (is_stderr, bytes) = match output {
                            LogOutput::StdErr { message } => (true, message),
                            LogOutput::StdOut { message }
                            | LogOutput::Console { message }
                            | LogOutput::StdIn { message } => (false, message),
                        };
                        let raw_text = String::from_utf8_lossy(&bytes);
                        for line in raw_text.lines() {
                            let clean = strip_ansi_codes(line);
                            let (ts, body) = split_docker_timestamp(&clean);
                            batch.push(LogEntry {
                                timestamp: ts,
                                is_stderr,
                                text: body,
                            });
                        }
                        if batch.len() >= 80 {
                            let to_send = std::mem::take(&mut batch);
                            if event_tx.send(BackendEvent::ContainerLogBatch {
                                alias: alias.clone(),
                                container_id: container_id.clone(),
                                lines: to_send,
                            }).await.is_err() {
                                return;
                            }
                        }
                    }
                    Some(Err(e)) => {
                        let _ = event_tx.send(BackendEvent::ContainerLogError {
                            alias,
                            container_id,
                            error: format!("日志流中断: {}", e),
                        }).await;
                        return;
                    }
                    None => {
                        if !batch.is_empty() {
                            let _ = event_tx.send(BackendEvent::ContainerLogBatch {
                                alias,
                                container_id,
                                lines: batch,
                            }).await;
                        }
                        return;
                    }
                }
            }
            _ = flush_interval.tick() => {
                if !batch.is_empty() {
                    let to_send = std::mem::take(&mut batch);
                    if event_tx.send(BackendEvent::ContainerLogBatch {
                        alias: alias.clone(),
                        container_id: container_id.clone(),
                        lines: to_send,
                    }).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

fn split_docker_timestamp(line: &str) -> (String, String) {
    // Docker RFC3339Nano timestamp prefix e.g. `2026-12-09T03:15:22.123456789Z message...`
    if line.len() > 20 && line.as_bytes().get(4) == Some(&b'-') && line.as_bytes().get(10) == Some(&b'T') {
        if let Some((ts_part, msg_part)) = line.split_once(' ') {
            // Keep compact HH:MM:SS.mmm
            let short_ts = ts_part
                .get(11..23)
                .or_else(|| ts_part.get(11..19))
                .unwrap_or(ts_part)
                .to_string();
            return (short_ts, msg_part.to_string());
        }
    }
    (String::new(), line.to_string())
}

pub fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(&c) = chars.peek() {
                    chars.next();
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
        } else if ch != '\r' {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_cache_key_ignores_volatile_uptime_but_catches_health_and_exit_changes() {
        let up1 = container_inspect_cache_key(
            &Some(ContainerSummaryStateEnum::RUNNING),
            Some("Up 2 minutes (healthy)"),
        );
        let up2 = container_inspect_cache_key(
            &Some(ContainerSummaryStateEnum::RUNNING),
            Some("Up 3 hours (healthy)"),
        );
        assert_eq!(up1, up2);

        let unhealthy = container_inspect_cache_key(
            &Some(ContainerSummaryStateEnum::RUNNING),
            Some("Up 3 hours (unhealthy)"),
        );
        assert_ne!(up1, unhealthy);

        let exited_0 = container_inspect_cache_key(
            &Some(ContainerSummaryStateEnum::EXITED),
            Some("Exited (0) 2 minutes ago"),
        );
        let exited_137 = container_inspect_cache_key(
            &Some(ContainerSummaryStateEnum::EXITED),
            Some("Exited (137) 10 seconds ago"),
        );
        assert_ne!(exited_0, exited_137);
    }
}
