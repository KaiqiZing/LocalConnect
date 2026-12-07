use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL_VERSION: u16 = 1;
pub const DEFAULT_PORT: u16 = 47821;
pub const DISCOVERY_PORT: u16 = 47820;
/// Maximum single frame size (32 MiB — plenty for 4K keyframes, prevents unbounded allocations).
pub const MAX_WIRE_FRAME_BYTES: usize = 32 * 1024 * 1024;

const FRAME_KIND_CONTROL_JSON: u8 = 0x01;
const FRAME_KIND_VIDEO_BINARY: u8 = 0x02;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("frame exceeds maximum allowed size ({0} bytes)")]
    FrameTooLarge(usize),
    #[error("unknown wire frame kind: {0}")]
    UnknownFrameKind(u8),
    #[error("malformed binary video frame header")]
    MalformedVideoFrame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsKind {
    Windows,
    MacOs,
    Linux,
    Other,
}

impl OsKind {
    pub fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            Self::Other
        }
    }
}

/// Active bidirectional control direction inside an established session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlDirection {
    /// Connecting client views and controls the listening host/server.
    ClientControlsServer,
    /// Listening host/server views and controls the connecting client.
    ServerControlsClient,
    /// Simultaneous bidirectional mode: both sides stream and can hot-swap active input control.
    DualInteractive,
}

impl Default for ControlDirection {
    fn default() -> Self {
        Self::ClientControlsServer
    }
}

/// Video codec carried over the LAN media stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    H264,
    Hevc,
    Jpeg,
    RawRgba,
}

/// Resolution policy negotiated between controller and controlled peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionMode {
    /// Default: match viewer viewport physical pixels clamped to remote native display.
    Adaptive,
    /// Remote display native physical resolution.
    Native,
    /// macOS / HiDPI 2K (2560x1440).
    MacOs2K,
    /// macOS / HiDPI 4K (3840x2160).
    MacOs4K,
    /// Full HD (1920x1080).
    Fhd1080p,
}

impl Default for ResolutionMode {
    fn default() -> Self {
        Self::Adaptive
    }
}

/// Hardware GPU preference for encoding/acceleration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuPreference {
    /// Automatically pick the most efficient hardware encoder within the <=20% resource cap.
    Auto,
    /// Prefer integrated GPU (Intel QuickSync / AMD Radeon iGPU / Apple Silicon integrated GPU).
    IntegratedGpu,
    /// Prefer discrete GPU (NVIDIA NVENC / AMD AMF dGPU / Intel Arc).
    DiscreteGpu,
    /// Force lightweight software encoder (capped to <=20% CPU).
    SoftwareFallback,
}

impl Default for GpuPreference {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub max_refresh_hz: u32,
    pub scale_factor: f32,
    pub is_primary: bool,
    pub supports_2k: bool,
    pub supports_4k: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayNegotiation {
    pub mode: ResolutionMode,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub device_pixel_ratio: f32,
    /// When true (default), target the controlled display's maximum hardware refresh rate.
    pub use_hardware_max_hz: bool,
    pub custom_max_hz: Option<u32>,
}

impl Default for DisplayNegotiation {
    fn default() -> Self {
        Self {
            mode: ResolutionMode::Adaptive,
            viewport_width: 1920,
            viewport_height: 1080,
            device_pixel_ratio: 1.0,
            use_hardware_max_hz: true,
            custom_max_hz: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerHello {
    pub protocol_version: u16,
    pub peer_id: String,
    pub hostname: String,
    pub os: OsKind,
    pub arch: String,
    pub pairing_pin: String,
    pub displays: Vec<DisplayInfo>,
    pub hw_encoder_summary: String,
    pub total_vram_mb: u64,
    pub vram_budget_mb: u64,
    pub same_subnet_hint: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerWelcome {
    pub accepted: bool,
    pub reason: Option<String>,
    pub peer_id: String,
    pub hostname: String,
    pub os: OsKind,
    pub displays: Vec<DisplayInfo>,
    pub initial_direction: ControlDirection,
    pub negotiated_width: u32,
    pub negotiated_height: u32,
    pub negotiated_fps: u32,
    pub hw_encoder_summary: String,
    pub total_vram_mb: u64,
    pub vram_budget_mb: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputEvent {
    /// Normalized coordinates in [0.0, 1.0] so control stays pixel-accurate across adaptive/2K/4K scaling.
    MouseMove { x_norm: f64, y_norm: f64 },
    MouseDown { button: MouseButton, x_norm: f64, y_norm: f64 },
    MouseUp { button: MouseButton, x_norm: f64, y_norm: f64 },
    MouseWheel { delta_x: i32, delta_y: i32 },
    KeyDown { code: String, key: String },
    KeyUp { code: String, key: String },
    ClipboardSync { text: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceTelemetry {
    pub os: OsKind,
    pub gpu_name: String,
    pub gpu_kind: String,
    pub active_backend: String,
    pub active_codec: VideoCodec,
    pub max_ratio_pct: f32,
    pub total_vram_mb: u64,
    pub vram_cap_mb: u64,
    pub vram_used_mb: u64,
    pub vram_utilization_pct: f32,
    pub gpu_utilization_pct: f32,
    pub cpu_utilization_pct: f32,
    pub cpu_thread_cap: usize,
    pub total_ram_mb: u64,
    pub ram_cap_mb: u64,
    pub ram_used_mb: u64,
    pub ram_utilization_pct: f32,
    pub throttle_level: u8,
    pub within_budget: bool,
    pub effective_width: u32,
    pub effective_height: u32,
    pub effective_fps: u32,
    pub target_bitrate_kbps: u32,
    pub lan_rtt_ms: f32,
    pub same_subnet: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlMessage {
    Hello(PeerHello),
    Welcome(PeerWelcome),
    SwitchControlRequest {
        direction: ControlDirection,
        requested_by: String,
    },
    SwitchControlAck {
        direction: ControlDirection,
        accepted: bool,
        active_controller_id: String,
    },
    UpdateDisplay(DisplayNegotiation),
    DisplayApplied {
        width: u32,
        height: u32,
        fps: u32,
        mode: ResolutionMode,
    },
    Input(InputEvent),
    Telemetry(ResourceTelemetry),
    Ping {
        seq: u64,
        sent_at_us: u64,
    },
    Pong {
        seq: u64,
        sent_at_us: u64,
    },
    Disconnect {
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct VideoFramePacket {
    pub seq: u64,
    pub timestamp_us: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u16,
    pub codec: VideoCodec,
    pub is_keyframe: bool,
    pub sender_is_host: bool,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum WirePacket {
    Control(ControlMessage),
    Video(VideoFramePacket),
}

fn codec_to_u8(codec: VideoCodec) -> u8 {
    match codec {
        VideoCodec::H264 => 1,
        VideoCodec::Hevc => 2,
        VideoCodec::Jpeg => 3,
        VideoCodec::RawRgba => 4,
    }
}

fn codec_from_u8(v: u8) -> Result<VideoCodec, ProtocolError> {
    match v {
        1 => Ok(VideoCodec::H264),
        2 => Ok(VideoCodec::Hevc),
        3 => Ok(VideoCodec::Jpeg),
        4 => Ok(VideoCodec::RawRgba),
        _ => Err(ProtocolError::MalformedVideoFrame),
    }
}

/// Write a length-prefixed wire packet without unnecessary copies.
pub async fn write_packet<W: AsyncWrite + Unpin>(
    writer: &mut W,
    packet: &WirePacket,
) -> Result<(), ProtocolError> {
    match packet {
        WirePacket::Control(msg) => {
            let json = serde_json::to_vec(msg)?;
            let total_len = 1 + json.len();
            if total_len > MAX_WIRE_FRAME_BYTES {
                return Err(ProtocolError::FrameTooLarge(total_len));
            }
            writer.write_u32(total_len as u32).await?;
            writer.write_u8(FRAME_KIND_CONTROL_JSON).await?;
            writer.write_all(&json).await?;
            writer.flush().await?;
        }
        WirePacket::Video(frame) => {
            // Fixed 29-byte binary header:
            // seq(8) + ts(8) + width(4) + height(4) + fps(2) + codec(1) + flags(1) + reserved(1)
            const HEADER_LEN: usize = 29;
            let total_len = 1 + HEADER_LEN + frame.payload.len();
            if total_len > MAX_WIRE_FRAME_BYTES {
                return Err(ProtocolError::FrameTooLarge(total_len));
            }
            let mut header = [0u8; 4 + 1 + HEADER_LEN];
            header[0..4].copy_from_slice(&(total_len as u32).to_be_bytes());
            header[4] = FRAME_KIND_VIDEO_BINARY;
            header[5..13].copy_from_slice(&frame.seq.to_be_bytes());
            header[13..21].copy_from_slice(&frame.timestamp_us.to_be_bytes());
            header[21..25].copy_from_slice(&frame.width.to_be_bytes());
            header[25..29].copy_from_slice(&frame.height.to_be_bytes());
            header[29..31].copy_from_slice(&frame.fps.to_be_bytes());
            header[31] = codec_to_u8(frame.codec);
            let mut flags = 0u8;
            if frame.is_keyframe {
                flags |= 0x01;
            }
            if frame.sender_is_host {
                flags |= 0x02;
            }
            header[32] = flags;
            header[33] = 0;

            writer.write_all(&header).await?;
            writer.write_all(&frame.payload).await?;
            writer.flush().await?;
        }
    }
    Ok(())
}

/// Read a single length-prefixed wire packet.
pub async fn read_packet<R: AsyncRead + Unpin>(reader: &mut R) -> Result<WirePacket, ProtocolError> {
    let total_len = reader.read_u32().await? as usize;
    if total_len == 0 || total_len > MAX_WIRE_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(total_len));
    }
    let kind = reader.read_u8().await?;
    let body_len = total_len - 1;
    let mut body = vec![0u8; body_len];
    reader.read_exact(&mut body).await?;

    match kind {
        FRAME_KIND_CONTROL_JSON => {
            let msg: ControlMessage = serde_json::from_slice(&body)?;
            Ok(WirePacket::Control(msg))
        }
        FRAME_KIND_VIDEO_BINARY => {
            if body.len() < 29 {
                return Err(ProtocolError::MalformedVideoFrame);
            }
            let seq = u64::from_be_bytes(body[0..8].try_into().unwrap());
            let timestamp_us = u64::from_be_bytes(body[8..16].try_into().unwrap());
            let width = u32::from_be_bytes(body[16..20].try_into().unwrap());
            let height = u32::from_be_bytes(body[20..24].try_into().unwrap());
            let fps = u16::from_be_bytes(body[24..26].try_into().unwrap());
            let codec = codec_from_u8(body[26])?;
            let flags = body[27];
            let is_keyframe = (flags & 0x01) != 0;
            let sender_is_host = (flags & 0x02) != 0;
            let payload = body[29..].to_vec();

            Ok(WirePacket::Video(VideoFramePacket {
                seq,
                timestamp_us,
                width,
                height,
                fps,
                codec,
                is_keyframe,
                sender_is_host,
                payload,
            }))
        }
        other => Err(ProtocolError::UnknownFrameKind(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip_control_and_video_packets() {
        let (mut client, mut server) = tokio::io::duplex(64 * 1024);

        let control = WirePacket::Control(ControlMessage::SwitchControlRequest {
            direction: ControlDirection::ServerControlsClient,
            requested_by: "peer-host".into(),
        });
        write_packet(&mut client, &control).await.unwrap();

        let video = WirePacket::Video(VideoFramePacket {
            seq: 42,
            timestamp_us: 123_456_789,
            width: 3840,
            height: 2160,
            fps: 120,
            codec: VideoCodec::Hevc,
            is_keyframe: true,
            sender_is_host: true,
            payload: vec![0, 0, 0, 1, 0x40, 0x01],
        });
        write_packet(&mut client, &video).await.unwrap();

        match read_packet(&mut server).await.unwrap() {
            WirePacket::Control(ControlMessage::SwitchControlRequest { direction, requested_by }) => {
                assert_eq!(direction, ControlDirection::ServerControlsClient);
                assert_eq!(requested_by, "peer-host");
            }
            other => panic!("unexpected packet: {:?}", other),
        }

        match read_packet(&mut server).await.unwrap() {
            WirePacket::Video(frame) => {
                assert_eq!(frame.seq, 42);
                assert_eq!(frame.width, 3840);
                assert_eq!(frame.height, 2160);
                assert_eq!(frame.fps, 120);
                assert_eq!(frame.codec, VideoCodec::Hevc);
                assert!(frame.is_keyframe);
                assert!(frame.sender_is_host);
                assert_eq!(frame.payload, vec![0, 0, 0, 1, 0x40, 0x01]);
            }
            other => panic!("unexpected packet: {:?}", other),
        }
    }
}
