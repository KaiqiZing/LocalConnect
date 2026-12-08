export type OsKind = "windows" | "mac_os" | "linux" | "other";

export type ControlDirection =
  | "client_controls_server"
  | "server_controls_client"
  | "dual_interactive";

export type ResolutionMode =
  | "adaptive"
  | "native"
  | "mac_os2_k"
  | "mac_os4_k"
  | "fhd1080p";

export type GpuPreference =
  | "auto"
  | "integrated_gpu"
  | "discrete_gpu"
  | "software_fallback";

export type VideoCodec = "h264" | "hevc" | "jpeg" | "raw_rgba";

export type MouseButton = "left" | "right" | "middle" | "back" | "forward";

export interface DisplayInfo {
  id: string;
  name: string;
  width: number;
  height: number;
  max_refresh_hz: number;
  scale_factor: number;
  is_primary: boolean;
  supports_2k: boolean;
  supports_4k: boolean;
}

export interface DisplayNegotiation {
  mode: ResolutionMode;
  viewport_width: number;
  viewport_height: number;
  device_pixel_ratio: number;
  use_hardware_max_hz: boolean;
  custom_max_hz: number | null;
}

export interface GpuAdapterInfo {
  index: number;
  name: string;
  vendor: string;
  class: string;
  total_vram_bytes: number;
  shared_memory_bytes: number;
  recommended_backends: string[];
}

export interface SelectedHwProfile {
  os: OsKind;
  adapter: GpuAdapterInfo;
  backend: string;
  codec: VideoCodec;
  ffmpeg_available: boolean;
  ffmpeg_extra_args: string[];
  surface_pool_count: number;
  estimated_vram_mb: number;
}

export interface ResourceTelemetry {
  os: OsKind;
  gpu_name: string;
  gpu_kind: string;
  active_backend: string;
  active_codec: VideoCodec;
  max_ratio_pct: number;
  total_vram_mb: number;
  vram_cap_mb: number;
  vram_used_mb: number;
  vram_utilization_pct: number;
  gpu_utilization_pct: number;
  cpu_utilization_pct: number;
  cpu_thread_cap: number;
  total_ram_mb: number;
  ram_cap_mb: number;
  ram_used_mb: number;
  ram_utilization_pct: number;
  throttle_level: number;
  within_budget: boolean;
  effective_width: number;
  effective_height: number;
  effective_fps: number;
  target_bitrate_kbps: number;
  lan_rtt_ms: number;
  same_subnet: boolean;
}

export interface LocalInterfaceInfo {
  name: string;
  ip: string;
  netmask: string;
  broadcast: string | null;
  is_loopback: boolean;
}

export interface PermissionStatus {
  screen_recording_granted: boolean;
  accessibility_granted: boolean;
}

export interface LocalSystemSnapshot {
  peer_id: string;
  hostname: string;
  os: OsKind;
  arch: string;
  primary_lan_ip: string;
  interfaces: LocalInterfaceInfo[];
  displays: DisplayInfo[];
  gpus: GpuAdapterInfo[];
  available_hw_encoders: string[];
  active_hw_profile: SelectedHwProfile;
  ffmpeg_hw_preview_cmd: string[] | null;
  permissions: PermissionStatus;
  telemetry: ResourceTelemetry;
}

export interface DiscoveredPeer {
  peer_id: string;
  hostname: string;
  os: OsKind;
  ip: string;
  listen_port: number;
  display_width: number;
  display_height: number;
  max_refresh_hz: number;
  gpu_summary: string;
  total_vram_mb: number;
  same_subnet: boolean;
  last_seen_ms_ago: number;
}

export interface SessionStatus {
  connected: boolean;
  is_host: boolean;
  listening: boolean;
  listen_port: number;
  pairing_pin: string;
  remote_peer_id: string | null;
  remote_hostname: string | null;
  remote_os: OsKind | null;
  remote_addr: string | null;
  remote_displays: DisplayInfo[];
  direction: ControlDirection;
  local_can_control_remote: boolean;
  local_is_controlled_by_remote: boolean;
  negotiated_width: number;
  negotiated_height: number;
  negotiated_fps: number;
  resolution_mode: ResolutionMode;
  same_subnet: boolean;
  lan_rtt_ms: number;
}

export interface UiFrameEvent {
  seq: number;
  width: number;
  height: number;
  fps: number;
  codec: VideoCodec;
  sender_is_host: boolean;
  jpeg_base64: string;
}

export type InputEvent =
  | { kind: "mouse_move"; x_norm: number; y_norm: number }
  | { kind: "mouse_down"; button: MouseButton; x_norm: number; y_norm: number }
  | { kind: "mouse_up"; button: MouseButton; x_norm: number; y_norm: number }
  | { kind: "mouse_wheel"; delta_x: number; delta_y: number }
  | { kind: "key_down"; code: string; key: string }
  | { kind: "key_up"; code: string; key: string }
  | { kind: "clipboard_sync"; text: string };

export type SessionEvent =
  | { event: "status_changed" } & SessionStatus
  | { event: "frame_received" } & UiFrameEvent
  | { event: "telemetry_updated"; local: ResourceTelemetry; remote: ResourceTelemetry | null }
  | { event: "control_switched"; direction: ControlDirection; local_can_control_remote: boolean }
  | { event: "display_updated"; width: number; height: number; fps: number; mode: ResolutionMode }
  | { event: "error"; message: string };
