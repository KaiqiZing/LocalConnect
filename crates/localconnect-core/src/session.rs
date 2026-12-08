use crate::capture::{
    build_ffmpeg_hw_pipeline_args, capture_screen_jpeg, check_screen_capture_permission,
};
use crate::discovery::{DiscoveredPeer, LanDiscoveryService};
use crate::display::{detect_displays, negotiate_display};
use crate::hw_accel::{
    detect_gpu_adapters, probe_ffmpeg_encoders, select_hw_profile, GpuAdapterInfo,
    SelectedHwProfile,
};
use crate::input::{check_accessibility_permission, InputInjector};
use crate::network::{
    bind_lan_tcp_listener, connect_lan_tcp, is_same_lan_subnet, list_local_ipv4_interfaces,
    primary_lan_ip, tune_lan_tcp_stream, LanQualityMonitor, LocalInterfaceInfo,
};
use crate::protocol::{
    read_packet, write_packet, ControlDirection, ControlMessage, DisplayInfo, DisplayNegotiation,
    GpuPreference, InputEvent, OsKind, PeerHello, PeerWelcome, ResolutionMode, ResourceTelemetry,
    VideoCodec, VideoFramePacket, WirePacket, DEFAULT_PORT, PROTOCOL_VERSION,
};
use crate::resource_guard::ResourceGuard;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, Mutex, RwLock};
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("network error: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol error: {0}")]
    Protocol(#[from] crate::protocol::ProtocolError),
    #[error("peer rejected connection: {0}")]
    Rejected(String),
    #[error("not connected to any peer")]
    NotConnected,
    #[error("invalid address: {0}")]
    InvalidAddress(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionStatus {
    pub screen_recording_granted: bool,
    pub accessibility_granted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalSystemSnapshot {
    pub peer_id: String,
    pub hostname: String,
    pub os: OsKind,
    pub arch: String,
    pub primary_lan_ip: String,
    pub interfaces: Vec<LocalInterfaceInfo>,
    pub displays: Vec<DisplayInfo>,
    pub gpus: Vec<GpuAdapterInfo>,
    pub available_hw_encoders: Vec<String>,
    pub active_hw_profile: SelectedHwProfile,
    pub ffmpeg_hw_preview_cmd: Option<Vec<String>>,
    pub permissions: PermissionStatus,
    pub telemetry: ResourceTelemetry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStatus {
    pub connected: bool,
    pub is_host: bool,
    pub listening: bool,
    pub listen_port: u16,
    pub pairing_pin: String,
    pub remote_peer_id: Option<String>,
    pub remote_hostname: Option<String>,
    pub remote_os: Option<OsKind>,
    pub remote_addr: Option<String>,
    pub remote_displays: Vec<DisplayInfo>,
    pub direction: ControlDirection,
    pub local_can_control_remote: bool,
    pub local_is_controlled_by_remote: bool,
    pub negotiated_width: u32,
    pub negotiated_height: u32,
    pub negotiated_fps: u32,
    pub resolution_mode: ResolutionMode,
    pub same_subnet: bool,
    pub lan_rtt_ms: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiFrameEvent {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u16,
    pub codec: VideoCodec,
    pub sender_is_host: bool,
    pub jpeg_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SessionEvent {
    StatusChanged(SessionStatus),
    FrameReceived(UiFrameEvent),
    TelemetryUpdated {
        local: ResourceTelemetry,
        remote: Option<ResourceTelemetry>,
    },
    ControlSwitched {
        direction: ControlDirection,
        local_can_control_remote: bool,
    },
    DisplayUpdated {
        width: u32,
        height: u32,
        fps: u32,
        mode: ResolutionMode,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct PeerNodeConfig {
    pub hostname: String,
    pub pairing_pin: String,
    pub gpu_preference: GpuPreference,
    pub synthetic_capture: bool,
    pub dry_run_input: bool,
    pub enable_lan_discovery: bool,
}

impl Default for PeerNodeConfig {
    fn default() -> Self {
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| format!("LocalConnect-{:?}", OsKind::current()));
        Self {
            hostname: host,
            pairing_pin: "248610".into(),
            gpu_preference: GpuPreference::Auto,
            synthetic_capture: false,
            dry_run_input: false,
            enable_lan_discovery: true,
        }
    }
}

struct ActiveConnection {
    control_tx: mpsc::Sender<WirePacket>,
    video_tx: mpsc::Sender<WirePacket>,
    stop: Arc<AtomicBool>,
}

/// Symmetric bidirectional LAN remote-control engine.
pub struct PeerNode {
    pub peer_id: String,
    pub config: RwLock<PeerNodeConfig>,
    displays: RwLock<Vec<DisplayInfo>>,
    gpus: RwLock<Vec<GpuAdapterInfo>>,
    available_encoders: Vec<String>,
    guard: Arc<Mutex<ResourceGuard>>,
    injector: Arc<InputInjector>,
    status: Arc<RwLock<SessionStatus>>,
    remote_telemetry: Arc<RwLock<Option<ResourceTelemetry>>>,
    lan_monitor: Arc<Mutex<LanQualityMonitor>>,
    connection: Arc<Mutex<Option<ActiveConnection>>>,
    host_stop: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    discovery: Arc<Mutex<Option<LanDiscoveryService>>>,
    events_tx: broadcast::Sender<SessionEvent>,
}

impl PeerNode {
    pub fn new(config: PeerNodeConfig) -> Arc<Self> {
        let peer_id = Uuid::new_v4().to_string();
        let displays = detect_displays();
        let gpus = detect_gpu_adapters();
        let available_encoders = probe_ffmpeg_encoders();

        let primary = displays.first().cloned().unwrap_or(DisplayInfo {
            id: "display-0".into(),
            name: "Primary".into(),
            width: 1920,
            height: 1080,
            max_refresh_hz: 60,
            scale_factor: 1.0,
            is_primary: true,
            supports_2k: false,
            supports_4k: false,
        });

        let prefer_hevc = primary.supports_4k || OsKind::current() == OsKind::MacOs;
        let profile = select_hw_profile(&gpus, config.gpu_preference, prefer_hevc, &available_encoders);
        let guard = ResourceGuard::new(profile, primary.width, primary.height, primary.max_refresh_hz);
        let injector = Arc::new(InputInjector::new(false, config.dry_run_input));
        let (events_tx, _) = broadcast::channel(64);

        let status = SessionStatus {
            connected: false,
            is_host: false,
            listening: false,
            listen_port: DEFAULT_PORT,
            pairing_pin: config.pairing_pin.clone(),
            remote_peer_id: None,
            remote_hostname: None,
            remote_os: None,
            remote_addr: None,
            remote_displays: Vec::new(),
            direction: ControlDirection::ClientControlsServer,
            local_can_control_remote: false,
            local_is_controlled_by_remote: false,
            negotiated_width: primary.width,
            negotiated_height: primary.height,
            negotiated_fps: primary.max_refresh_hz,
            resolution_mode: ResolutionMode::Adaptive,
            same_subnet: true,
            lan_rtt_ms: 0.0,
        };

        Arc::new(Self {
            peer_id,
            config: RwLock::new(config),
            displays: RwLock::new(displays),
            gpus: RwLock::new(gpus),
            available_encoders,
            guard: Arc::new(Mutex::new(guard)),
            injector,
            status: Arc::new(RwLock::new(status)),
            remote_telemetry: Arc::new(RwLock::new(None)),
            lan_monitor: Arc::new(Mutex::new(LanQualityMonitor::new(true))),
            connection: Arc::new(Mutex::new(None)),
            host_stop: Arc::new(Mutex::new(None)),
            discovery: Arc::new(Mutex::new(None)),
            events_tx,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SessionEvent> {
        self.events_tx.subscribe()
    }

    pub fn injected_input_count(&self) -> u64 {
        self.injector.injected_count()
    }

    pub async fn system_snapshot(&self) -> LocalSystemSnapshot {
        let cfg = self.config.read().await.clone();
        let displays = self.displays.read().await.clone();
        let gpus = self.gpus.read().await.clone();
        let (rtt, same) = {
            let m = self.lan_monitor.lock().await;
            (m.ewma_rtt_ms, m.same_subnet)
        };
        let (telemetry, profile, preview_cmd) = {
            let mut g = self.guard.lock().await;
            let (t, env) = g.build_telemetry(rtt, same);
            let cmd = build_ffmpeg_hw_pipeline_args(
                &g.profile,
                env.effective_width,
                env.effective_height,
                env.effective_fps,
                env.target_bitrate_kbps,
                g.budget.cpu_thread_cap,
            );
            (t, g.profile.clone(), cmd)
        };

        LocalSystemSnapshot {
            peer_id: self.peer_id.clone(),
            hostname: cfg.hostname,
            os: OsKind::current(),
            arch: std::env::consts::ARCH.to_string(),
            primary_lan_ip: primary_lan_ip(),
            interfaces: list_local_ipv4_interfaces(),
            displays,
            gpus,
            available_hw_encoders: self.available_encoders.clone(),
            active_hw_profile: profile,
            ffmpeg_hw_preview_cmd: preview_cmd,
            permissions: PermissionStatus {
                screen_recording_granted: check_screen_capture_permission(false),
                accessibility_granted: check_accessibility_permission(false),
            },
            telemetry,
        }
    }

    /// Trigger OS-native privacy permission prompts ONLY for permissions not yet granted.
    pub fn request_os_permissions(&self) -> PermissionStatus {
        let screen_ok = check_screen_capture_permission(false)
            || check_screen_capture_permission(true);
        let ax_ok = check_accessibility_permission(false)
            || check_accessibility_permission(true);
        PermissionStatus {
            screen_recording_granted: screen_ok,
            accessibility_granted: ax_ok,
        }
    }

    pub async fn status(&self) -> SessionStatus {
        self.status.read().await.clone()
    }

    pub async fn set_gpu_preference(&self, pref: GpuPreference) -> LocalSystemSnapshot {
        {
            let mut cfg = self.config.write().await;
            cfg.gpu_preference = pref;
        }
        let gpus = self.gpus.read().await.clone();
        let displays = self.displays.read().await.clone();
        let prefer_hevc = displays.first().map(|d| d.supports_4k).unwrap_or(false)
            || OsKind::current() == OsKind::MacOs;
        let profile = select_hw_profile(&gpus, pref, prefer_hevc, &self.available_encoders);
        {
            let mut g = self.guard.lock().await;
            g.update_hw_profile(profile);
        }
        let snap = self.system_snapshot().await;
        let remote = self.remote_telemetry.read().await.clone();
        let _ = self.events_tx.send(SessionEvent::TelemetryUpdated {
            local: snap.telemetry.clone(),
            remote,
        });
        snap
    }

    pub async fn set_pairing_pin(&self, pin: String) {
        {
            let mut cfg = self.config.write().await;
            cfg.pairing_pin = pin.clone();
        }
        let mut st = self.status.write().await;
        st.pairing_pin = pin;
        let _ = self.events_tx.send(SessionEvent::StatusChanged(st.clone()));
    }

    pub async fn start_discovery(&self, listen_port: u16) -> std::io::Result<()> {
        if !self.config.read().await.enable_lan_discovery {
            return Ok(());
        }
        let mut slot = self.discovery.lock().await;
        if slot.is_some() {
            return Ok(());
        }
        let cfg = self.config.read().await.clone();
        let displays = self.displays.read().await.clone();
        let primary = displays.first();
        let (gpu_summary, total_vram_mb) = {
            let g = self.guard.lock().await;
            (
                format!("{} ({})", g.profile.adapter.name, g.profile.backend.display_label()),
                g.profile.adapter.total_vram_mb(),
            )
        };
        let beacon = LanDiscoveryService::make_beacon(
            self.peer_id.clone(),
            cfg.hostname,
            listen_port,
            primary.map(|d| d.width).unwrap_or(1920),
            primary.map(|d| d.height).unwrap_or(1080),
            primary.map(|d| d.max_refresh_hz).unwrap_or(60),
            gpu_summary,
            total_vram_mb,
        );
        let svc = LanDiscoveryService::start(beacon).await?;
        *slot = Some(svc);
        Ok(())
    }

    pub async fn discovered_peers(&self) -> Vec<DiscoveredPeer> {
        let slot = self.discovery.lock().await;
        if let Some(svc) = slot.as_ref() {
            svc.list_peers().await
        } else {
            Vec::new()
        }
    }

    /// Start listening as a LAN Host (can both be controlled AND switch to control the connecting client!).
    pub async fn start_host(self: &Arc<Self>, port: u16, pin: Option<String>) -> Result<u16, SessionError> {
        if let Some(p) = pin {
            self.set_pairing_pin(p).await;
        }
        let should_prompt_perms = {
            let cfg = self.config.read().await;
            !cfg.synthetic_capture && !cfg.dry_run_input
        };
        if should_prompt_perms {
            static PROMPTED_ONCE: AtomicBool = AtomicBool::new(false);
            if !PROMPTED_ONCE.swap(true, Ordering::SeqCst) {
                let _ = self.request_os_permissions();
            }
        }
        self.stop_host().await;

        let listener = bind_lan_tcp_listener(port).await?;
        let actual_port = listener.local_addr()?.port();
        let _ = self.start_discovery(actual_port).await;

        let stop_flag = Arc::new(AtomicBool::new(false));
        {
            let mut hs = self.host_stop.lock().await;
            *hs = Some(Arc::clone(&stop_flag));
        }
        {
            let mut st = self.status.write().await;
            st.listening = true;
            st.is_host = true;
            st.listen_port = actual_port;
            let _ = self.events_tx.send(SessionEvent::StatusChanged(st.clone()));
        }

        let node = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                tokio::select! {
                    accept_res = listener.accept() => {
                        match accept_res {
                            Ok((stream, addr)) => {
                                let _ = tune_lan_tcp_stream(&stream);
                                if let Err(e) = node.handle_incoming_peer(stream, addr).await {
                                    let _ = node.events_tx.send(SessionEvent::Error {
                                        message: format!("Incoming peer failed: {}", e),
                                    });
                                }
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(100)).await;
                            }
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
            }
        });

        Ok(actual_port)
    }

    pub async fn stop_host(&self) {
        if let Some(flag) = self.host_stop.lock().await.take() {
            flag.store(true, Ordering::SeqCst);
        }
        let mut st = self.status.write().await;
        st.listening = false;
        let _ = self.events_tx.send(SessionEvent::StatusChanged(st.clone()));
    }

    /// Connect to a remote LAN Host as a Client (can control the host OR let the host control this client!).
    pub async fn connect_to_peer(
        self: &Arc<Self>,
        addr_str: &str,
        pairing_pin: String,
    ) -> Result<SessionStatus, SessionError> {
        let addr: SocketAddr = addr_str
            .parse()
            .map_err(|_| SessionError::InvalidAddress(addr_str.to_string()))?;

        self.disconnect().await;

        let mut stream = connect_lan_tcp(addr).await?;
        let same_subnet = is_same_lan_subnet(addr.ip());

        let hello = self.build_hello(pairing_pin.clone(), same_subnet).await;
        write_packet(&mut stream, &WirePacket::Control(ControlMessage::Hello(hello))).await?;

        let welcome = match read_packet(&mut stream).await? {
            WirePacket::Control(ControlMessage::Welcome(w)) => w,
            _ => return Err(SessionError::Rejected("unexpected handshake response".into())),
        };

        if !welcome.accepted {
            return Err(SessionError::Rejected(
                welcome.reason.unwrap_or_else(|| "PIN mismatch or rejected".into()),
            ));
        }

        self.spawn_active_session(
            stream,
            addr,
            false, // is_host = false (Client side)
            welcome.peer_id,
            welcome.hostname,
            welcome.os,
            welcome.displays,
            welcome.initial_direction,
            welcome.negotiated_width,
            welcome.negotiated_height,
            welcome.negotiated_fps,
            same_subnet,
        )
        .await;

        Ok(self.status().await)
    }

    async fn handle_incoming_peer(
        self: &Arc<Self>,
        mut stream: TcpStream,
        addr: SocketAddr,
    ) -> Result<(), SessionError> {
        let hello = match read_packet(&mut stream).await? {
            WirePacket::Control(ControlMessage::Hello(h)) => h,
            _ => return Err(SessionError::Rejected("expected Hello packet".into())),
        };

        let expected_pin = self.config.read().await.pairing_pin.clone();
        let same_subnet = is_same_lan_subnet(addr.ip());
        let displays = self.displays.read().await.clone();
        let primary = displays.first().cloned().unwrap_or(DisplayInfo {
            id: "d0".into(),
            name: "Primary".into(),
            width: 1920,
            height: 1080,
            max_refresh_hz: 60,
            scale_factor: 1.0,
            is_primary: true,
            supports_2k: false,
            supports_4k: false,
        });

        let (hw_summary, total_vram_mb, vram_budget_mb) = {
            let g = self.guard.lock().await;
            (
                format!("{} · {}", g.profile.adapter.name, g.profile.backend.display_label()),
                g.budget.total_vram_bytes / (1024 * 1024),
                g.budget.vram_hard_cap_bytes / (1024 * 1024),
            )
        };

        if !expected_pin.is_empty() && hello.pairing_pin != expected_pin {
            let reject = PeerWelcome {
                accepted: false,
                reason: Some("Invalid pairing PIN".into()),
                peer_id: self.peer_id.clone(),
                hostname: self.config.read().await.hostname.clone(),
                os: OsKind::current(),
                displays,
                initial_direction: ControlDirection::ClientControlsServer,
                negotiated_width: primary.width,
                negotiated_height: primary.height,
                negotiated_fps: primary.max_refresh_hz,
                hw_encoder_summary: hw_summary,
                total_vram_mb,
                vram_budget_mb,
            };
            let _ = write_packet(&mut stream, &WirePacket::Control(ControlMessage::Welcome(reject)))
                .await;
            return Err(SessionError::Rejected("Invalid pairing PIN".into()));
        }

        let target = negotiate_display(&primary, OsKind::current(), &DisplayNegotiation::default());
        {
            let mut g = self.guard.lock().await;
            g.update_target_display(target.width, target.height, target.target_fps);
        }

        let welcome = PeerWelcome {
            accepted: true,
            reason: None,
            peer_id: self.peer_id.clone(),
            hostname: self.config.read().await.hostname.clone(),
            os: OsKind::current(),
            displays,
            initial_direction: ControlDirection::ClientControlsServer,
            negotiated_width: target.width,
            negotiated_height: target.height,
            negotiated_fps: target.target_fps,
            hw_encoder_summary: hw_summary,
            total_vram_mb,
            vram_budget_mb,
        };
        write_packet(&mut stream, &WirePacket::Control(ControlMessage::Welcome(welcome))).await?;

        self.disconnect_active_only().await;
        self.spawn_active_session(
            stream,
            addr,
            true, // is_host = true (Server side)
            hello.peer_id,
            hello.hostname,
            hello.os,
            hello.displays,
            ControlDirection::ClientControlsServer,
            target.width,
            target.height,
            target.target_fps,
            same_subnet,
        )
        .await;

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_active_session(
        self: &Arc<Self>,
        stream: TcpStream,
        remote_addr: SocketAddr,
        is_host: bool,
        remote_peer_id: String,
        remote_hostname: String,
        remote_os: OsKind,
        remote_displays: Vec<DisplayInfo>,
        initial_direction: ControlDirection,
        negotiated_width: u32,
        negotiated_height: u32,
        negotiated_fps: u32,
        same_subnet: bool,
    ) {
        let stop = Arc::new(AtomicBool::new(false));
        // Priority split: control/input packets ALWAYS bypass video frames so clicks & keys are never dropped.
        let (control_tx, mut control_rx) = mpsc::channel::<WirePacket>(256);
        let (video_tx, mut video_rx) = mpsc::channel::<WirePacket>(2);

        {
            let mut mon = self.lan_monitor.lock().await;
            *mon = LanQualityMonitor::new(same_subnet);
        }

        let (can_ctrl, is_ctrl) = compute_local_roles(is_host, initial_direction);
        self.injector.set_enabled(is_ctrl);

        {
            let mut st = self.status.write().await;
            st.connected = true;
            st.is_host = is_host;
            st.remote_peer_id = Some(remote_peer_id);
            st.remote_hostname = Some(remote_hostname);
            st.remote_os = Some(remote_os);
            st.remote_addr = Some(remote_addr.to_string());
            st.remote_displays = remote_displays;
            st.direction = initial_direction;
            st.local_can_control_remote = can_ctrl;
            st.local_is_controlled_by_remote = is_ctrl;
            st.negotiated_width = negotiated_width;
            st.negotiated_height = negotiated_height;
            st.negotiated_fps = negotiated_fps;
            st.same_subnet = same_subnet;
            let _ = self.events_tx.send(SessionEvent::StatusChanged(st.clone()));
        }

        {
            let mut conn = self.connection.lock().await;
            *conn = Some(ActiveConnection {
                control_tx: control_tx.clone(),
                video_tx: video_tx.clone(),
                stop: Arc::clone(&stop),
            });
        }

        let (mut reader, mut writer) = stream.into_split();

        // Task A: Biased priority outbound writer (Control/Input always precedes Video)
        let stop_writer = Arc::clone(&stop);
        tokio::spawn(async move {
            while !stop_writer.load(Ordering::SeqCst) {
                let next_pkt = tokio::select! {
                    biased;
                    pkt = control_rx.recv() => pkt,
                    pkt = video_rx.recv() => pkt,
                };
                match next_pkt {
                    Some(pkt) => {
                        if write_packet(&mut writer, &pkt).await.is_err() {
                            stop_writer.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                    None => break,
                }
            }
        });

        // Task B: Inbound packet reader & bidirectional dispatcher
        let node_r = Arc::clone(self);
        let stop_reader = Arc::clone(&stop);
        let tx_for_reader = control_tx.clone();
        tokio::spawn(async move {
            while !stop_reader.load(Ordering::SeqCst) {
                match read_packet(&mut reader).await {
                    Ok(WirePacket::Control(msg)) => {
                        node_r
                            .handle_control_message(msg, is_host, &tx_for_reader)
                            .await;
                    }
                    Ok(WirePacket::Video(frame)) => {
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&frame.payload);
                        let _ = node_r.events_tx.send(SessionEvent::FrameReceived(UiFrameEvent {
                            seq: frame.seq,
                            width: frame.width,
                            height: frame.height,
                            fps: frame.fps,
                            codec: frame.codec,
                            sender_is_host: frame.sender_is_host,
                            jpeg_base64: b64,
                        }));
                    }
                    Err(_) => {
                        stop_reader.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            }
            node_r.mark_disconnected().await;
        });

        // Task C: Adaptive Bidirectional Capture + <=20% Resource Guard + LAN Ping Loop
        let node_s = Arc::clone(self);
        let stop_stream = Arc::clone(&stop);
        let ctrl_stream = control_tx;
        let vid_stream = video_tx;
        tokio::spawn(async move {
            let mut seq: u64 = 0;
            let mut ping_seq: u64 = 0;
            let mut last_telemetry = tokio::time::Instant::now();
            let mut last_ping = tokio::time::Instant::now();

            while !stop_stream.load(Ordering::SeqCst) {
                let (direction, synthetic) = {
                    let st = node_s.status.read().await;
                    let cfg = node_s.config.read().await;
                    (st.direction, cfg.synthetic_capture)
                };

                // Periodic LAN RTT ping (every 1s)
                if last_ping.elapsed() >= Duration::from_secs(1) {
                    last_ping = tokio::time::Instant::now();
                    ping_seq += 1;
                    let _ = ctrl_stream.try_send(WirePacket::Control(ControlMessage::Ping {
                        seq: ping_seq,
                        sent_at_us: now_micros(),
                    }));
                }

                // Periodic <=20% ResourceGuard evaluation & telemetry broadcast (every 500ms)
                let envelope = if last_telemetry.elapsed() >= Duration::from_millis(500) {
                    last_telemetry = tokio::time::Instant::now();
                    let (rtt, same) = {
                        let m = node_s.lan_monitor.lock().await;
                        (m.ewma_rtt_ms, m.same_subnet)
                    };
                    let (tel, env) = {
                        let mut g = node_s.guard.lock().await;
                        g.build_telemetry(rtt, same)
                    };
                    let _ = ctrl_stream
                        .try_send(WirePacket::Control(ControlMessage::Telemetry(tel.clone())));
                    let remote = node_s.remote_telemetry.read().await.clone();
                    let _ = node_s.events_tx.send(SessionEvent::TelemetryUpdated {
                        local: tel,
                        remote,
                    });
                    env
                } else {
                    node_s.guard.lock().await.current_envelope()
                };

                let should_stream = should_stream_outgoing(is_host, direction);
                if should_stream {
                    seq += 1;
                    let w = envelope.effective_width;
                    let h = envelope.effective_height;
                    let q = envelope.jpeg_quality;
                    let fps = envelope.effective_fps;

                    let captured = tokio::task::spawn_blocking(move || {
                        capture_screen_jpeg(w, h, q, seq, synthetic)
                    })
                    .await;

                    if let Ok(frame) = captured {
                        // Drop-on-backpressure via dedicated 2-slot video_tx so LAN queue never builds latency
                        // AND never blocks control/mouse packets!
                        let _ = vid_stream.try_send(WirePacket::Video(VideoFramePacket {
                            seq,
                            timestamp_us: now_micros(),
                            width: frame.width,
                            height: frame.height,
                            fps: fps as u16,
                            codec: frame.codec,
                            is_keyframe: frame.is_keyframe,
                            sender_is_host: is_host,
                            payload: frame.payload,
                        }));
                    }

                    // Frame pacing: clamp sleep cleanly to target effective FPS (respecting hardware max Hz & <=20% guard).
                    let pace_ms = (1000 / fps.clamp(15, 240)).max(8) as u64;
                    tokio::time::sleep(Duration::from_millis(pace_ms)).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
            }
        });
    }

    async fn handle_control_message(
        &self,
        msg: ControlMessage,
        is_host: bool,
        tx: &mpsc::Sender<WirePacket>,
    ) {
        match msg {
            ControlMessage::SwitchControlRequest { direction, .. } => {
                self.apply_direction(is_host, direction).await;
                let _ = tx
                    .send(WirePacket::Control(ControlMessage::SwitchControlAck {
                        direction,
                        accepted: true,
                        active_controller_id: self.peer_id.clone(),
                    }))
                    .await;
            }
            ControlMessage::SwitchControlAck {
                direction,
                accepted,
                ..
            } => {
                if accepted {
                    self.apply_direction(is_host, direction).await;
                }
            }
            ControlMessage::UpdateDisplay(req) => {
                let displays = self.displays.read().await.clone();
                let primary = displays.first().cloned().unwrap_or(DisplayInfo {
                    id: "d0".into(),
                    name: "Primary".into(),
                    width: 1920,
                    height: 1080,
                    max_refresh_hz: 60,
                    scale_factor: 1.0,
                    is_primary: true,
                    supports_2k: false,
                    supports_4k: false,
                });
                let negotiated = negotiate_display(&primary, OsKind::current(), &req);
                {
                    let mut g = self.guard.lock().await;
                    g.update_target_display(negotiated.width, negotiated.height, negotiated.target_fps);
                }
                {
                    let mut st = self.status.write().await;
                    st.negotiated_width = negotiated.width;
                    st.negotiated_height = negotiated.height;
                    st.negotiated_fps = negotiated.target_fps;
                    st.resolution_mode = negotiated.applied_mode;
                    let _ = self.events_tx.send(SessionEvent::StatusChanged(st.clone()));
                }
                let _ = tx
                    .send(WirePacket::Control(ControlMessage::DisplayApplied {
                        width: negotiated.width,
                        height: negotiated.height,
                        fps: negotiated.target_fps,
                        mode: negotiated.applied_mode,
                    }))
                    .await;
            }
            ControlMessage::DisplayApplied {
                width,
                height,
                fps,
                mode,
            } => {
                {
                    let mut st = self.status.write().await;
                    st.negotiated_width = width;
                    st.negotiated_height = height;
                    st.negotiated_fps = fps;
                    st.resolution_mode = mode;
                    let _ = self.events_tx.send(SessionEvent::StatusChanged(st.clone()));
                }
                let _ = self.events_tx.send(SessionEvent::DisplayUpdated {
                    width,
                    height,
                    fps,
                    mode,
                });
            }
            ControlMessage::Input(ev) => {
                let _ = self.injector.inject(&ev);
            }
            ControlMessage::Telemetry(remote_tel) => {
                {
                    let mut slot = self.remote_telemetry.write().await;
                    *slot = Some(remote_tel.clone());
                }
                let (rtt, same) = {
                    let m = self.lan_monitor.lock().await;
                    (m.ewma_rtt_ms, m.same_subnet)
                };
                let local_tel = {
                    let mut g = self.guard.lock().await;
                    g.build_telemetry(rtt, same).0
                };
                let _ = self.events_tx.send(SessionEvent::TelemetryUpdated {
                    local: local_tel,
                    remote: Some(remote_tel),
                });
            }
            ControlMessage::Ping { seq, sent_at_us } => {
                let _ = tx
                    .try_send(WirePacket::Control(ControlMessage::Pong { seq, sent_at_us }));
            }
            ControlMessage::Pong { sent_at_us, .. } => {
                let now = now_micros();
                if now >= sent_at_us {
                    let rtt_us = now - sent_at_us;
                    let rtt_ms = {
                        let mut m = self.lan_monitor.lock().await;
                        m.record_rtt_us(rtt_us);
                        (m.ewma_rtt_ms * 10.0).round() / 10.0
                    };
                    let mut st = self.status.write().await;
                    st.lan_rtt_ms = rtt_ms;
                }
            }
            ControlMessage::Disconnect { .. } => {
                self.disconnect_active_only().await;
            }
            ControlMessage::Hello(_) | ControlMessage::Welcome(_) => {}
        }
    }

    async fn apply_direction(&self, is_host: bool, direction: ControlDirection) {
        let (can_ctrl, is_ctrl) = compute_local_roles(is_host, direction);
        self.injector.set_enabled(is_ctrl);
        let status_clone = {
            let mut st = self.status.write().await;
            st.direction = direction;
            st.local_can_control_remote = can_ctrl;
            st.local_is_controlled_by_remote = is_ctrl;
            st.clone()
        };
        let _ = self.events_tx.send(SessionEvent::ControlSwitched {
            direction,
            local_can_control_remote: can_ctrl,
        });
        let _ = self.events_tx.send(SessionEvent::StatusChanged(status_clone));
    }

    /// Instantly switch bidirectional control direction (Client->Server, Server->Client, or DualInteractive).
    pub async fn request_control_direction(
        &self,
        direction: ControlDirection,
    ) -> Result<SessionStatus, SessionError> {
        let tx = {
            let guard = self.connection.lock().await;
            guard.as_ref().map(|c| c.control_tx.clone())
        }
        .ok_or(SessionError::NotConnected)?;

        let is_host = self.status.read().await.is_host;
        self.apply_direction(is_host, direction).await;

        tx.send(WirePacket::Control(ControlMessage::SwitchControlRequest {
            direction,
            requested_by: self.peer_id.clone(),
        }))
        .await
        .map_err(|_| SessionError::NotConnected)?;

        Ok(self.status().await)
    }

    /// Negotiate resolution (Adaptive / macOS 2K / macOS 4K / Native) and refresh rate (Hardware Max Hz).
    pub async fn request_display_update(
        &self,
        negotiation: DisplayNegotiation,
    ) -> Result<(), SessionError> {
        let tx = {
            let guard = self.connection.lock().await;
            guard.as_ref().map(|c| c.control_tx.clone())
        }
        .ok_or(SessionError::NotConnected)?;

        tx.send(WirePacket::Control(ControlMessage::UpdateDisplay(negotiation)))
            .await
            .map_err(|_| SessionError::NotConnected)?;
        Ok(())
    }

    /// Send mouse/keyboard/wheel/clipboard input to the remote peer when local peer holds control.
    /// Clicks, wheel, and key events use guaranteed delivery on the high-priority control lane.
    pub async fn send_input(&self, event: InputEvent) -> Result<(), SessionError> {
        let can_control = self.status.read().await.local_can_control_remote;
        if !can_control {
            return Ok(());
        }
        let tx = {
            let guard = self.connection.lock().await;
            guard.as_ref().map(|c| c.control_tx.clone())
        }
        .ok_or(SessionError::NotConnected)?;

        let is_move = matches!(event, InputEvent::MouseMove { .. });
        let pkt = WirePacket::Control(ControlMessage::Input(event));
        if is_move {
            let _ = tx.try_send(pkt);
        } else {
            tx.send(pkt).await.map_err(|_| SessionError::NotConnected)?;
        }
        Ok(())
    }

    pub async fn disconnect(&self) {
        self.disconnect_active_only().await;
    }

    async fn disconnect_active_only(&self) {
        if let Some(conn) = self.connection.lock().await.take() {
            let _ = conn.control_tx.try_send(WirePacket::Control(ControlMessage::Disconnect {
                reason: "user disconnected".into(),
            }));
            let _ = &conn.video_tx;
            conn.stop.store(true, Ordering::SeqCst);
        }
        self.mark_disconnected().await;
    }

    async fn mark_disconnected(&self) {
        self.injector.set_enabled(false);
        {
            let mut rt = self.remote_telemetry.write().await;
            *rt = None;
        }
        let mut st = self.status.write().await;
        if st.connected {
            st.connected = false;
            st.remote_peer_id = None;
            st.remote_hostname = None;
            st.remote_os = None;
            st.remote_addr = None;
            st.remote_displays.clear();
            st.local_can_control_remote = false;
            st.local_is_controlled_by_remote = false;
            let _ = self.events_tx.send(SessionEvent::StatusChanged(st.clone()));
        }
    }

    async fn build_hello(&self, pairing_pin: String, same_subnet_hint: bool) -> PeerHello {
        let cfg = self.config.read().await.clone();
        let displays = self.displays.read().await.clone();
        let (hw_summary, total_vram_mb, vram_budget_mb) = {
            let g = self.guard.lock().await;
            (
                format!("{} · {}", g.profile.adapter.name, g.profile.backend.display_label()),
                g.budget.total_vram_bytes / (1024 * 1024),
                g.budget.vram_hard_cap_bytes / (1024 * 1024),
            )
        };
        PeerHello {
            protocol_version: PROTOCOL_VERSION,
            peer_id: self.peer_id.clone(),
            hostname: cfg.hostname,
            os: OsKind::current(),
            arch: std::env::consts::ARCH.to_string(),
            pairing_pin,
            displays,
            hw_encoder_summary: hw_summary,
            total_vram_mb,
            vram_budget_mb,
            same_subnet_hint,
        }
    }
}

/// Returns `(local_can_control_remote, local_is_controlled_by_remote)`.
pub fn compute_local_roles(is_host: bool, direction: ControlDirection) -> (bool, bool) {
    match direction {
        ControlDirection::ClientControlsServer => {
            if is_host {
                (false, true)
            } else {
                (true, false)
            }
        }
        ControlDirection::ServerControlsClient => {
            if is_host {
                (true, false)
            } else {
                (false, true)
            }
        }
        ControlDirection::DualInteractive => (true, true),
    }
}

/// Whether this side should capture and transmit its screen to the remote peer.
pub fn should_stream_outgoing(is_host: bool, direction: ControlDirection) -> bool {
    let (_, is_controlled) = compute_local_roles(is_host, direction);
    is_controlled
}

fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bidirectional_e2e_client_and_server_control_switch() {
        let host = PeerNode::new(PeerNodeConfig {
            hostname: "Host-PC".into(),
            pairing_pin: "998877".into(),
            synthetic_capture: true,
            dry_run_input: true,
            enable_lan_discovery: false,
            ..Default::default()
        });
        let client = PeerNode::new(PeerNodeConfig {
            hostname: "Client-Mac".into(),
            pairing_pin: "998877".into(),
            synthetic_capture: true,
            dry_run_input: true,
            enable_lan_discovery: false,
            ..Default::default()
        });

        let mut host_events = host.subscribe();
        let mut client_events = client.subscribe();

        let port = host.start_host(0, Some("998877".into())).await.unwrap();
        let status = client
            .connect_to_peer(&format!("127.0.0.1:{}", port), "998877".into())
            .await
            .unwrap();

        assert!(status.connected);
        assert!(status.same_subnet);
        assert!(status.local_can_control_remote);

        // 1) ClientControlsServer: Client receives frames from Host & sends input to Host
        client
            .send_input(InputEvent::MouseMove {
                x_norm: 0.5,
                y_norm: 0.5,
            })
            .await
            .unwrap();

        let mut client_got_frame = false;
        for _ in 0..20 {
            if let Ok(Ok(SessionEvent::FrameReceived(f))) =
                tokio::time::timeout(Duration::from_millis(250), client_events.recv()).await
            {
                assert!(f.sender_is_host);
                client_got_frame = true;
                break;
            }
        }
        assert!(client_got_frame, "client should receive screen frames from host");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(host.injected_input_count() >= 1, "host should receive input from client");

        // 2) Flip to ServerControlsClient: Host now views & controls Client!
        host.request_control_direction(ControlDirection::ServerControlsClient)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;

        assert!(host.status().await.local_can_control_remote);
        assert!(client.status().await.local_is_controlled_by_remote);

        host.send_input(InputEvent::KeyDown {
            code: "KeyA".into(),
            key: "a".into(),
        })
        .await
        .unwrap();

        let mut host_got_frame = false;
        for _ in 0..25 {
            if let Ok(Ok(SessionEvent::FrameReceived(f))) =
                tokio::time::timeout(Duration::from_millis(250), host_events.recv()).await
            {
                if !f.sender_is_host {
                    host_got_frame = true;
                    break;
                }
            }
        }
        assert!(host_got_frame, "host should receive screen frames from client after bidirectional flip");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(client.injected_input_count() >= 1, "client should receive input from host");

        // Clean shutdown
        client.disconnect().await;
        host.stop_host().await;
    }
}
