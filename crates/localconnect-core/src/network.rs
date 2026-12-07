use if_addrs::{get_if_addrs, IfAddr};
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, TcpKeepalive, Type};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};

/// 4 MiB socket buffers tuned for high-bitrate 2K/4K 120Hz+ LAN bursts without kernel drops.
pub const LAN_SOCKET_BUFFER_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalInterfaceInfo {
    pub name: String,
    pub ip: String,
    pub netmask: String,
    pub broadcast: Option<String>,
    pub is_loopback: bool,
}

/// Enumerate active IPv4 interfaces on this host for LAN discovery and same-subnet optimization.
pub fn list_local_ipv4_interfaces() -> Vec<LocalInterfaceInfo> {
    let Ok(ifaces) = get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in ifaces {
        if let IfAddr::V4(v4) = iface.addr {
            let ip = v4.ip;
            let mask = v4.netmask;
            let broadcast = v4
                .broadcast
                .or_else(|| Some(compute_broadcast(ip, mask)))
                .map(|b| b.to_string());
            out.push(LocalInterfaceInfo {
                name: iface.name,
                ip: ip.to_string(),
                netmask: mask.to_string(),
                broadcast,
                is_loopback: ip.is_loopback(),
            });
        }
    }
    out
}

pub fn compute_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Ipv4Addr {
    let ip_u = u32::from(ip);
    let mask_u = u32::from(mask);
    Ipv4Addr::from(ip_u | !mask_u)
}

/// Return the best non-loopback LAN IPv4 address for display/sharing.
pub fn primary_lan_ip() -> String {
    let ifaces = list_local_ipv4_interfaces();
    // Prefer RFC1918 private LAN addresses (192.168.x.x, 10.x.x.x, 172.16-31.x.x).
    for iface in &ifaces {
        if !iface.is_loopback {
            if let Ok(ip) = iface.ip.parse::<Ipv4Addr>() {
                if ip.is_private() {
                    return iface.ip.clone();
                }
            }
        }
    }
    ifaces
        .into_iter()
        .find(|i| !i.is_loopback)
        .map(|i| i.ip)
        .unwrap_or_else(|| "127.0.0.1".into())
}

/// Check whether `remote_ip` shares the exact same L2 IPv4 subnet (or loopback) as one of our NICs.
pub fn is_same_lan_subnet(remote_ip: IpAddr) -> bool {
    let IpAddr::V4(target) = remote_ip else {
        return remote_ip.is_loopback();
    };
    if target.is_loopback() {
        return true;
    }
    let target_u = u32::from(target);
    let Ok(ifaces) = get_if_addrs() else {
        return target.is_private();
    };
    for iface in ifaces {
        if let IfAddr::V4(v4) = iface.addr {
            if v4.ip.is_loopback() {
                continue;
            }
            let local_u = u32::from(v4.ip);
            let mask_u = u32::from(v4.netmask);
            if mask_u != 0 && (local_u & mask_u) == (target_u & mask_u) {
                return true;
            }
        }
    }
    false
}

/// Apply LAN-optimized low-latency socket options (TCP_NODELAY, large send/recv buffers, keepalive).
pub fn tune_lan_tcp_stream(stream: &TcpStream) -> std::io::Result<()> {
    stream.set_nodelay(true)?;
    let sock_ref = socket2::SockRef::from(stream);
    let _ = sock_ref.set_send_buffer_size(LAN_SOCKET_BUFFER_BYTES);
    let _ = sock_ref.set_recv_buffer_size(LAN_SOCKET_BUFFER_BYTES);
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(10))
        .with_interval(Duration::from_secs(3));
    let _ = sock_ref.set_tcp_keepalive(&keepalive);
    Ok(())
}

/// Bind a LAN-optimized TCP listener with SO_REUSEADDR and enlarged socket buffers.
pub async fn bind_lan_tcp_listener(port: u16) -> std::io::Result<TcpListener> {
    let addr: SocketAddr = SocketAddr::from(([0, 0, 0, 0], port));
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_reuse_address(true)?;
    let _ = socket.set_recv_buffer_size(LAN_SOCKET_BUFFER_BYTES);
    let _ = socket.set_send_buffer_size(LAN_SOCKET_BUFFER_BYTES);
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(64)?;
    let std_listener: std::net::TcpListener = socket.into();
    TcpListener::from_std(std_listener)
}

/// Connect to a remote LAN peer with low-latency socket tuning.
pub async fn connect_lan_tcp(addr: SocketAddr) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect(addr).await?;
    tune_lan_tcp_stream(&stream)?;
    Ok(stream)
}

/// Tracks LAN RTT and jitter using EWMA so frame pacing reacts immediately to Wi-Fi congestion.
#[derive(Debug, Clone)]
pub struct LanQualityMonitor {
    pub ewma_rtt_ms: f32,
    pub jitter_ms: f32,
    pub same_subnet: bool,
    samples: u64,
}

impl LanQualityMonitor {
    pub fn new(same_subnet: bool) -> Self {
        Self {
            ewma_rtt_ms: if same_subnet { 0.8 } else { 15.0 },
            jitter_ms: 0.1,
            same_subnet,
            samples: 0,
        }
    }

    pub fn record_rtt_us(&mut self, rtt_us: u64) {
        let rtt_ms = (rtt_us as f32) / 1000.0;
        if self.samples == 0 {
            self.ewma_rtt_ms = rtt_ms;
            self.jitter_ms = 0.0;
        } else {
            let diff = (rtt_ms - self.ewma_rtt_ms).abs();
            self.jitter_ms = self.jitter_ms * 0.8 + diff * 0.2;
            self.ewma_rtt_ms = self.ewma_rtt_ms * 0.75 + rtt_ms * 0.25;
        }
        self.samples += 1;
    }

    /// Recommended bitrate multiplier based on LAN link health (same-subnet gets full LAN ceiling).
    pub fn bitrate_multiplier(&self) -> f32 {
        if self.same_subnet && self.ewma_rtt_ms < 5.0 {
            1.0
        } else if self.ewma_rtt_ms < 15.0 {
            0.85
        } else if self.ewma_rtt_ms < 40.0 {
            0.65
        } else {
            0.45
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_subnet_broadcast_and_loopback_locality() {
        let bcast = compute_broadcast(Ipv4Addr::new(192, 168, 1, 42), Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(bcast, Ipv4Addr::new(192, 168, 1, 255));
        assert!(is_same_lan_subnet(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    }

    #[test]
    fn lan_quality_monitor_prefers_sub_5ms_same_subnet() {
        let mut mon = LanQualityMonitor::new(true);
        mon.record_rtt_us(1200);
        mon.record_rtt_us(1500);
        assert!(mon.ewma_rtt_ms < 2.0);
        assert_eq!(mon.bitrate_multiplier(), 1.0);
    }
}
