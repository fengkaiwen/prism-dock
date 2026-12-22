use crate::model::{
    ContainerServiceInfo, PortBindingInfo, PortExposureKind, RawHostListeningSocket,
};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default, Serialize)]
pub struct CorrelatedTopology {
    pub containers: Vec<ContainerServiceInfo>,
    pub host_ports: Vec<PortBindingInfo>,
    pub native_services: Vec<PortBindingInfo>,
}

/// Merge Docker container metadata/top PIDs with host `ss -H -tulnp` + `/proc/<pid>/cgroup` sockets.
pub fn correlate_topology(
    raw_containers: &[ContainerServiceInfo],
    container_pids: &HashMap<String, HashSet<u32>>,
    raw_sockets: &[RawHostListeningSocket],
) -> CorrelatedTopology {
    let mut containers = raw_containers.to_vec();

    // Map full container ID -> index in `containers`
    let mut id_to_idx: HashMap<String, usize> = HashMap::new();
    // Map PID -> container index (from `State.Pid` and `docker top`)
    let mut pid_to_idx: HashMap<u32, usize> = HashMap::new();
    // Map (PROTO_UPPER, host_port) -> container index (from Docker published ports, for matching `docker-proxy`)
    let mut published_port_to_idx: HashMap<(String, u16), (usize, Option<u16>)> = HashMap::new();

    for (idx, c) in containers.iter().enumerate() {
        id_to_idx.insert(c.id.to_ascii_lowercase(), idx);
        if let Some(root_pid) = c.root_pid {
            if root_pid > 0 {
                pid_to_idx.insert(root_pid, idx);
            }
        }
        if let Some(pids) = container_pids.get(&c.id) {
            for &p in pids {
                pid_to_idx.insert(p, idx);
            }
        }
        for p in &c.ports {
            if let Some(hp) = p.host_port {
                published_port_to_idx
                    .insert((norm_proto(&p.protocol), hp), (idx, p.container_port));
            }
        }
    }

    let mut host_ports: Vec<PortBindingInfo> = Vec::with_capacity(raw_sockets.len());
    let mut seen_host_sockets: HashSet<(String, bool, u16, String)> = HashSet::new();

    for sock in raw_sockets {
        let proto = norm_proto(&sock.protocol);
        let is_loopback = is_loopback_addr(&sock.bind_addr);
        // Merge dual-stack IPv4+IPv6 (`0.0.0.0:80` + `:::80` or `127.0.0.1:323` + `::1:323`) for the same process
        let dedup_key = (
            proto.clone(),
            is_loopback,
            sock.port,
            sock.process_name.clone(),
        );
        if !seen_host_sockets.insert(dedup_key) {
            continue;
        }
        let display_bind = if sock.bind_addr == "::" {
            "0.0.0.0".to_string()
        } else if sock.bind_addr == "::1" {
            "127.0.0.1".to_string()
        } else {
            sock.bind_addr.clone()
        };

        // 1. Try matching by cgroup 64-char container ID
        let mut matched_c_idx = sock
            .cgroup_container_id
            .as_ref()
            .and_then(|cid| {
                let lc = cid.to_ascii_lowercase();
                id_to_idx.get(&lc).copied().or_else(|| {
                    containers
                        .iter()
                        .position(|c| c.id.starts_with(&lc) || lc.starts_with(&c.id))
                })
            });

        // 2. Fallback: match by PID from `docker inspect State.Pid` / `docker top`
        if matched_c_idx.is_none() {
            if let Some(pid) = sock.pid {
                matched_c_idx = pid_to_idx.get(&pid).copied();
            }
        }

        // 3. Fallback: `docker-proxy` / rootlesskit / container port forwarder matching published (proto, host_port)
        let mut mapped_container_port: Option<u16> = None;
        let mut via_port_mapping = false;
        if matched_c_idx.is_none() {
            if let Some(&(idx, cport)) = published_port_to_idx.get(&(proto.clone(), sock.port)) {
                matched_c_idx = Some(idx);
                mapped_container_port = cport;
                via_port_mapping = true;
            }
        }

        if let Some(c_idx) = matched_c_idx {
            let c = &mut containers[c_idx];
            let exposure = if is_loopback {
                PortExposureKind::Loopback
            } else if via_port_mapping {
                PortExposureKind::Public
            } else {
                // Direct host socket owned by container process -> `network_mode: host`!
                PortExposureKind::HostNetworkPublic
            };

            let service_hint = infer_service_role(
                &c.image,
                c.compose_service.as_deref(),
                &c.name,
                &sock.process_name,
                Some(mapped_container_port.unwrap_or(sock.port)),
            );

            // Refine container service role if generic
            if (c.service_role.is_empty() || c.service_role == "容器服务") && !service_hint.is_empty()
            {
                c.service_role = service_hint.clone();
            }
            if (c.main_process.is_empty() || c.main_process == "-")
                && sock.process_name != "docker-proxy"
                && sock.process_name != "kernel/unknown"
            {
                c.main_process = sock.process_name.clone();
            }

            let binding = PortBindingInfo {
                protocol: proto.clone(),
                bind_addr: display_bind,
                host_port: Some(sock.port),
                container_port: Some(mapped_container_port.unwrap_or(sock.port)),
                exposure,
                process_name: sock.process_name.clone(),
                pid: sock.pid,
                owner_container_id: Some(c.id.clone()),
                owner_container_name: Some(c.name.clone()),
                cgroup_hint: sock.cgroup_container_id.clone(),
                service_hint,
            };

            // Attach direct `network_mode: host` port to container card if not already present
            let already_on_container = c.ports.iter().any(|existing| {
                existing.host_port == Some(sock.port)
                    && norm_proto(&existing.protocol) == proto
                    && is_loopback_addr(&existing.bind_addr) == is_loopback
            });
            if !already_on_container {
                c.ports.push(binding.clone());
            }

            host_ports.push(binding);
        } else {
            // Native non-container host listening service (e.g. sshd, systemd-resolved, nginx on host)
            let exposure = if is_loopback {
                PortExposureKind::Loopback
            } else {
                PortExposureKind::Public
            };
            let service_hint =
                infer_native_service_hint(&sock.process_name, sock.systemd_unit.as_deref(), sock.port);

            host_ports.push(PortBindingInfo {
                protocol: proto,
                bind_addr: display_bind,
                host_port: Some(sock.port),
                container_port: None,
                exposure,
                process_name: sock.process_name.clone(),
                pid: sock.pid,
                owner_container_id: None,
                owner_container_name: None,
                cgroup_hint: sock.systemd_unit.clone(),
                service_hint,
            });
        }
    }

    // Sort ports inside each container: Public/HostNetwork first, then Loopback, then Internal, by port number
    for c in &mut containers {
        if c.service_role.is_empty() {
            let first_port = c
                .ports
                .first()
                .and_then(|p| p.container_port.or(p.host_port));
            c.service_role = infer_service_role(
                &c.image,
                c.compose_service.as_deref(),
                &c.name,
                &c.main_process,
                first_port,
            );
        }
        c.ports.sort_by(|a, b| {
            a.exposure
                .cmp(&b.exposure)
                .then_with(|| a.host_port.unwrap_or(u16::MAX).cmp(&b.host_port.unwrap_or(u16::MAX)))
                .then_with(|| a.container_port.cmp(&b.container_port))
        });
    }

    // Sort containers: running first, then by compose_project, then by name
    containers.sort_by(|a, b| {
        b.is_running()
            .cmp(&a.is_running())
            .then_with(|| a.compose_project.cmp(&b.compose_project))
            .then_with(|| a.name.cmp(&b.name))
    });

    // Sort host ports: Public/HostNetwork first, then by port ascending
    host_ports.sort_by(|a, b| {
        a.exposure
            .cmp(&b.exposure)
            .then_with(|| a.host_port.cmp(&b.host_port))
            .then_with(|| a.protocol.cmp(&b.protocol))
    });

    let native_services = host_ports
        .iter()
        .filter(|p| p.owner_container_id.is_none())
        .cloned()
        .collect();

    CorrelatedTopology {
        containers,
        host_ports,
        native_services,
    }
}

pub fn is_loopback_addr(addr: &str) -> bool {
    addr.starts_with("127.") || addr == "::1" || addr.eq_ignore_ascii_case("localhost")
}

fn norm_proto(p: &str) -> String {
    if p.to_ascii_uppercase().starts_with("UDP") {
        "UDP".to_string()
    } else {
        "TCP".to_string()
    }
}

pub fn infer_service_role(
    image: &str,
    compose_service: Option<&str>,
    container_name: &str,
    process: &str,
    port: Option<u16>,
) -> String {
    let combined = format!(
        "{} {} {} {}",
        image.to_ascii_lowercase(),
        compose_service.unwrap_or("").to_ascii_lowercase(),
        container_name.to_ascii_lowercase(),
        process.to_ascii_lowercase()
    );

    if combined.contains("hbbs") {
        return "RustDesk ID/注册服务".to_string();
    }
    if combined.contains("hbbr") {
        return "RustDesk 中继服务".to_string();
    }
    if combined.contains("rustdesk") {
        return "RustDesk 远程桌面服务".to_string();
    }
    if combined.contains("nginx") || combined.contains("openresty") {
        return "Nginx Web / 反向代理".to_string();
    }
    if combined.contains("traefik") || combined.contains("caddy") || combined.contains("envoy") {
        return "API 网关 / 反向代理".to_string();
    }
    if combined.contains("mysql") || combined.contains("mariadb") {
        return "MySQL 关系型数据库".to_string();
    }
    if combined.contains("postgres") || combined.contains("pgvector") {
        return "PostgreSQL 数据库".to_string();
    }
    if combined.contains("redis") || combined.contains("valkey") {
        return "Redis 内存缓存".to_string();
    }
    if combined.contains("minio") {
        return "MinIO 对象存储".to_string();
    }
    if combined.contains("mongo") {
        return "MongoDB 文档数据库".to_string();
    }
    if combined.contains("elastic") || combined.contains("opensearch") || combined.contains("qdrant") || combined.contains("milvus") {
        return "搜索 / 向量引擎".to_string();
    }
    if combined.contains("rabbit") || combined.contains("kafka") || combined.contains("nats") {
        return "消息队列中间件".to_string();
    }
    if combined.contains("prometheus") || combined.contains("grafana") || combined.contains("zabbix") {
        return "监控可观测服务".to_string();
    }
    if combined.contains("admin-web") || combined.contains("frontend") || combined.contains("web") {
        return "前端 Web 站点服务".to_string();
    }
    if combined.contains("server") || combined.contains("api") || combined.contains("backend") {
        return "后端业务 API 服务".to_string();
    }

    match port {
        Some(80) | Some(443) | Some(8080) => "HTTP Web 服务".to_string(),
        Some(3306) => "MySQL 协议服务".to_string(),
        Some(5432) => "PostgreSQL 协议服务".to_string(),
        Some(6379) => "Redis 协议服务".to_string(),
        Some(9000) | Some(9001) => "对象存储 / API 服务".to_string(),
        _ => "容器应用服务".to_string(),
    }
}

fn infer_native_service_hint(process: &str, unit: Option<&str>, port: u16) -> String {
    let p = process.to_ascii_lowercase();
    let u = unit.unwrap_or("").to_ascii_lowercase();
    if p.contains("sshd") || u.contains("ssh") || port == 22 {
        "OpenSSH 远程登录守护进程".to_string()
    } else if p.contains("systemd-resolve") || port == 53 {
        "本地 DNS 解析服务".to_string()
    } else if p.contains("chronyd") || p.contains("ntpd") || port == 123 || port == 323 {
        "NTP 时钟同步守护进程".to_string()
    } else if p.contains("frps") || p.contains("frpc") {
        format!("FRP 内网穿透服务 ({})", process)
    } else if p.contains("hysteria") || p.contains("xray") || p.contains("v2ray") || p.contains("sing-box") {
        format!("代理传输网关服务 ({})", process)
    } else if p.contains("postgres") || p.contains("postmaster") {
        "宿主机 PostgreSQL 数据库".to_string()
    } else if p.contains("mysqld") || p.contains("mariadbd") {
        "宿主机 MySQL 数据库".to_string()
    } else if p.contains("redis") {
        "宿主机 Redis 服务".to_string()
    } else if p.contains("nginx") {
        "宿主机 Nginx Web / 反向代理".to_string()
    } else if p.contains("node") || p.contains("python") || p.contains("java") || p.contains("go") {
        format!("宿主机业务进程 ({})", process)
    } else if let Some(unit_name) = unit {
        format!("Systemd 服务 ({})", unit_name)
    } else {
        format!("宿主机进程 ({})", process)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_correlate_host_network_and_compose_ports() {
        let hbbs_id =
            "8f4e2b91a0c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9".to_string();
        let nginx_id =
            "11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff".to_string();

        let containers = vec![
            ContainerServiceInfo {
                id: hbbs_id.clone(),
                short_id: hbbs_id[..12].to_string(),
                name: "rustdesk-hbbs".to_string(),
                image: "rustdesk/rustdesk-server:latest".to_string(),
                compose_project: Some("rustdesk".to_string()),
                compose_service: Some("hbbs".to_string()),
                state: "running".to_string(),
                status_text: "Up 2 weeks".to_string(),
                health: None,
                network_mode: "host".to_string(),
                root_pid: Some(4120),
                service_role: String::new(),
                main_process: "hbbs".to_string(),
                cpu_pct: 0.3,
                mem_usage_bytes: 12 * 1024 * 1024,
                mem_limit_bytes: 2048 * 1024 * 1024,
                mem_pct: 0.6,
                net_rx_bytes: 0,
                net_tx_bytes: 0,
                blk_read_bytes: 0,
                blk_write_bytes: 0,
                ports: vec![], // empty in Docker ps for host network!
                restart_count: 0,
                exit_code: None,
                oom_killed: false,
                finished_at: None,
                restart_policy: None,
            },
            ContainerServiceInfo {
                id: nginx_id.clone(),
                short_id: nginx_id[..12].to_string(),
                name: "deploy-nginx-1".to_string(),
                image: "nginx:1.27-alpine".to_string(),
                compose_project: Some("deploy".to_string()),
                compose_service: Some("nginx".to_string()),
                state: "running".to_string(),
                status_text: "Up 14 weeks".to_string(),
                health: None,
                network_mode: "deploy_default".to_string(),
                root_pid: Some(2100),
                service_role: String::new(),
                main_process: "nginx: master process".to_string(),
                cpu_pct: 0.1,
                mem_usage_bytes: 20 * 1024 * 1024,
                mem_limit_bytes: 4096 * 1024 * 1024,
                mem_pct: 0.5,
                net_rx_bytes: 100,
                net_tx_bytes: 200,
                blk_read_bytes: 0,
                blk_write_bytes: 0,
                ports: vec![PortBindingInfo {
                    protocol: "TCP".to_string(),
                    bind_addr: "0.0.0.0".to_string(),
                    host_port: Some(8080),
                    container_port: Some(80),
                    exposure: PortExposureKind::Public,
                    process_name: "docker-proxy".to_string(),
                    pid: None,
                    owner_container_id: Some(nginx_id.clone()),
                    owner_container_name: Some("deploy-nginx-1".to_string()),
                    cgroup_hint: None,
                    service_hint: String::new(),
                }],
                restart_count: 0,
                exit_code: None,
                oom_killed: false,
                finished_at: None,
                restart_policy: None,
            },
        ];

        let sockets = vec![
            RawHostListeningSocket {
                protocol: "TCP".to_string(),
                bind_addr: "0.0.0.0".to_string(),
                port: 21116,
                pid: Some(4120),
                process_name: "hbbs".to_string(),
                cgroup_container_id: Some(hbbs_id.clone()),
                systemd_unit: None,
            },
            RawHostListeningSocket {
                protocol: "TCP".to_string(),
                bind_addr: "0.0.0.0".to_string(),
                port: 8080,
                pid: Some(1999),
                process_name: "docker-proxy".to_string(),
                cgroup_container_id: None,
                systemd_unit: Some("docker.service".to_string()),
            },
            RawHostListeningSocket {
                protocol: "TCP".to_string(),
                bind_addr: "0.0.0.0".to_string(),
                port: 22,
                pid: Some(801),
                process_name: "sshd".to_string(),
                cgroup_container_id: None,
                systemd_unit: Some("ssh.service".to_string()),
            },
        ];

        let topo = correlate_topology(&containers, &HashMap::new(), &sockets);
        let hbbs = topo
            .containers
            .iter()
            .find(|c| c.name == "rustdesk-hbbs")
            .unwrap();
        assert_eq!(hbbs.ports.len(), 1);
        assert_eq!(hbbs.ports[0].host_port, Some(21116));
        assert_eq!(hbbs.ports[0].exposure, PortExposureKind::HostNetworkPublic);
        assert_eq!(hbbs.service_role, "RustDesk ID/注册服务");

        let port_8080 = topo
            .host_ports
            .iter()
            .find(|p| p.host_port == Some(8080))
            .unwrap();
        assert_eq!(
            port_8080.owner_container_name.as_deref(),
            Some("deploy-nginx-1")
        );

        assert_eq!(topo.native_services.len(), 1);
        assert_eq!(topo.native_services[0].host_port, Some(22));
    }
}
