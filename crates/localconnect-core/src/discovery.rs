use crate::network::{is_same_lan_subnet, list_local_ipv4_interfaces};
use crate::protocol::{OsKind, DISCOVERY_PORT};
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{RwLock, watch};

const DISCOVERY_MAGIC: &str = "LOCALCONNECT_BEACON_V1";
const PEER_TTL_SECS: u64 = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanBeaconPayload {
    pub magic: String,
    pub peer_id: String,
    pub hostname: String,
    pub os: OsKind,
    pub listen_port: u16,
    pub display_width: u32,
    pub display_height: u32,
    pub max_refresh_hz: u32,
    pub gpu_summary: String,
    pub total_vram_mb: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    pub peer_id: String,
    pub hostname: String,
    pub os: OsKind,
    pub ip: String,
    pub listen_port: u16,
    pub display_width: u32,
    pub display_height: u32,
    pub max_refresh_hz: u32,
    pub gpu_summary: String,
    pub total_vram_mb: u64,
    pub same_subnet: bool,
    pub last_seen_ms_ago: u64,
}

struct CachedPeer {
    peer: DiscoveredPeer,
    seen_at: Instant,
}

/// Zero-configuration LAN UDP broadcast discovery service.
pub struct LanDiscoveryService {
    peers: Arc<RwLock<HashMap<String, CachedPeer>>>,
    shutdown_tx: watch::Sender<bool>,
}

impl LanDiscoveryService {
    pub async fn start(local_beacon: LanBeaconPayload) -> std::io::Result<Self> {
        let peers: Arc<RwLock<HashMap<String, CachedPeer>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let socket = create_broadcast_udp_socket(DISCOVERY_PORT)?;
        let socket = Arc::new(UdpSocket::from_std(socket)?);

        // Task 1: Periodic broadcast to all local IPv4 subnets + 255.255.255.255
        let send_sock = Arc::clone(&socket);
        let mut send_shutdown = shutdown_rx.clone();
        let beacon_json = serde_json::to_vec(&local_beacon).unwrap_or_default();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            loop {
                tokio::select! {
                    _ = send_shutdown.changed() => {
                        if *send_shutdown.borrow() { break; }
                    }
                    _ = interval.tick() => {
                        let mut targets: Vec<SocketAddr> = vec![
                            SocketAddr::from(([255, 255, 255, 255], DISCOVERY_PORT)),
                        ];
                        for iface in list_local_ipv4_interfaces() {
                            if !iface.is_loopback {
                                if let Some(bcast) = iface.broadcast {
                                    if let Ok(ip) = bcast.parse::<IpAddr>() {
                                        let addr = SocketAddr::new(ip, DISCOVERY_PORT);
                                        if !targets.contains(&addr) {
                                            targets.push(addr);
                                        }
                                    }
                                }
                            }
                        }
                        for target in targets {
                            let _ = send_sock.send_to(&beacon_json, target).await;
                        }
                    }
                }
            }
        });

        // Task 2: Listen for beacons from other peers on the same LAN
        let recv_sock = Arc::clone(&socket);
        let peers_store = Arc::clone(&peers);
        let my_peer_id = local_beacon.peer_id.clone();
        let mut recv_shutdown = shutdown_rx;
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = recv_shutdown.changed() => {
                        if *recv_shutdown.borrow() { break; }
                    }
                    res = recv_sock.recv_from(&mut buf) => {
                        if let Ok((n, src)) = res {
                            if let Ok(payload) = serde_json::from_slice::<LanBeaconPayload>(&buf[..n]) {
                                if payload.magic != DISCOVERY_MAGIC || payload.peer_id == my_peer_id {
                                    continue;
                                }
                                let same_subnet = is_same_lan_subnet(src.ip());
                                let discovered = DiscoveredPeer {
                                    peer_id: payload.peer_id.clone(),
                                    hostname: payload.hostname,
                                    os: payload.os,
                                    ip: src.ip().to_string(),
                                    listen_port: payload.listen_port,
                                    display_width: payload.display_width,
                                    display_height: payload.display_height,
                                    max_refresh_hz: payload.max_refresh_hz,
                                    gpu_summary: payload.gpu_summary,
                                    total_vram_mb: payload.total_vram_mb,
                                    same_subnet,
                                    last_seen_ms_ago: 0,
                                };
                                let mut map = peers_store.write().await;
                                map.insert(payload.peer_id, CachedPeer {
                                    peer: discovered,
                                    seen_at: Instant::now(),
                                });
                            }
                        }
                    }
                }
            }
        });

        Ok(Self { peers, shutdown_tx })
    }

    pub fn make_beacon(
        peer_id: String,
        hostname: String,
        listen_port: u16,
        display_width: u32,
        display_height: u32,
        max_refresh_hz: u32,
        gpu_summary: String,
        total_vram_mb: u64,
    ) -> LanBeaconPayload {
        LanBeaconPayload {
            magic: DISCOVERY_MAGIC.into(),
            peer_id,
            hostname,
            os: OsKind::current(),
            listen_port,
            display_width,
            display_height,
            max_refresh_hz,
            gpu_summary,
            total_vram_mb,
        }
    }

    pub async fn list_peers(&self) -> Vec<DiscoveredPeer> {
        let now = Instant::now();
        let mut map = self.peers.write().await;
        map.retain(|_, v| now.duration_since(v.seen_at) <= Duration::from_secs(PEER_TTL_SECS));

        let mut list: Vec<DiscoveredPeer> = map
            .values()
            .map(|entry| {
                let mut p = entry.peer.clone();
                p.last_seen_ms_ago = now.duration_since(entry.seen_at).as_millis() as u64;
                p
            })
            .collect();
        // Sort same-subnet LAN peers first for optimal local connection UX.
        list.sort_by(|a, b| b.same_subnet.cmp(&a.same_subnet).then(a.hostname.cmp(&b.hostname)));
        list
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for LanDiscoveryService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn create_broadcast_udp_socket(port: u16) -> std::io::Result<std::net::UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_broadcast(true)?;
    socket.set_nonblocking(true)?;
    let bind_addr = SocketAddr::from(([0, 0, 0, 0], port));
    if let Err(_) = socket.bind(&bind_addr.into()) {
        // If another LocalConnect instance on the same machine already bound 47820, fall back to ephemeral port
        // so two local instances can still coexist cleanly.
        let fallback = SocketAddr::from(([0, 0, 0, 0], 0));
        socket.bind(&fallback.into())?;
    }
    Ok(socket.into())
}
