import type {
  ControlDirection,
  DiscoveredPeer,
  DisplayNegotiation,
  GpuPreference,
  InputEvent,
  LocalSystemSnapshot,
  PermissionStatus,
  SessionEvent,
  SessionStatus,
} from "../types";

export interface BackendTransport {
  readonly mode: "tauri" | "websocket" | "offline-preview";
  getSystemSnapshot(): Promise<LocalSystemSnapshot>;
  getSessionStatus(): Promise<SessionStatus>;
  listDiscoveredPeers(): Promise<DiscoveredPeer[]>;
  startHost(port: number, pin: string): Promise<number>;
  stopHost(): Promise<void>;
  connectToPeer(addr: string, pin: string): Promise<SessionStatus>;
  disconnectPeer(): Promise<void>;
  switchControlDirection(direction: ControlDirection): Promise<SessionStatus>;
  updateDisplayNegotiation(negotiation: DisplayNegotiation): Promise<void>;
  setGpuPreference(preference: GpuPreference): Promise<LocalSystemSnapshot>;
  setPairingPin(pin: string): Promise<void>;
  sendInput(event: InputEvent): Promise<void>;
  requestOsPermissions(): Promise<PermissionStatus>;
  openOsPrivacySettings(): Promise<void>;
  setWindowFullscreen(fullscreen: boolean): Promise<boolean>;
  onEvent(handler: (ev: SessionEvent) => void): () => void;
}

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

type InvokeFn = <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;

class TauriBackend implements BackendTransport {
  readonly mode = "tauri" as const;
  private cachedInvoke: InvokeFn | null = null;

  private async getInvoke(): Promise<InvokeFn> {
    if (this.cachedInvoke) return this.cachedInvoke;
    const mod = await import("@tauri-apps/api/core");
    this.cachedInvoke = mod.invoke;
    return this.cachedInvoke;
  }

  async getSystemSnapshot(): Promise<LocalSystemSnapshot> {
    const invoke = await this.getInvoke();
    return invoke<LocalSystemSnapshot>("get_system_snapshot");
  }

  async getSessionStatus(): Promise<SessionStatus> {
    const invoke = await this.getInvoke();
    return invoke<SessionStatus>("get_session_status");
  }

  async listDiscoveredPeers(): Promise<DiscoveredPeer[]> {
    const invoke = await this.getInvoke();
    return invoke<DiscoveredPeer[]>("list_discovered_peers");
  }

  async startHost(port: number, pin: string): Promise<number> {
    const invoke = await this.getInvoke();
    return invoke<number>("start_host", { port, pin });
  }

  async stopHost(): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke("stop_host");
  }

  async connectToPeer(addr: string, pin: string): Promise<SessionStatus> {
    const invoke = await this.getInvoke();
    return invoke<SessionStatus>("connect_to_peer", { addr, pin });
  }

  async disconnectPeer(): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke("disconnect_peer");
  }

  async switchControlDirection(direction: ControlDirection): Promise<SessionStatus> {
    const invoke = await this.getInvoke();
    return invoke<SessionStatus>("switch_control_direction", { direction });
  }

  async updateDisplayNegotiation(negotiation: DisplayNegotiation): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke("update_display_negotiation", { negotiation });
  }

  async setGpuPreference(preference: GpuPreference): Promise<LocalSystemSnapshot> {
    const invoke = await this.getInvoke();
    return invoke<LocalSystemSnapshot>("set_gpu_preference", { preference });
  }

  async setPairingPin(pin: string): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke("set_pairing_pin", { pin });
  }

  async sendInput(event: InputEvent): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke("send_remote_input", { event });
  }

  async requestOsPermissions(): Promise<PermissionStatus> {
    const invoke = await this.getInvoke();
    return invoke<PermissionStatus>("request_os_permissions");
  }

  async openOsPrivacySettings(): Promise<void> {
    const invoke = await this.getInvoke();
    await invoke("open_os_privacy_settings");
  }

  async setWindowFullscreen(fullscreen: boolean): Promise<boolean> {
    const invoke = await this.getInvoke();
    return invoke<boolean>("set_window_fullscreen", { fullscreen });
  }

  onEvent(handler: (ev: SessionEvent) => void): () => void {
    let active = true;
    const unlisteners: Array<() => void> = [];
    void import("@tauri-apps/api/event").then(async ({ listen }) => {
      const channels = [
        "localconnect://frame",
        "localconnect://telemetry",
        "localconnect://status",
        "localconnect://control",
        "localconnect://display",
        "localconnect://error",
      ];
      for (const ch of channels) {
        const unlisten = await listen<SessionEvent>(ch, (e) => {
          if (active) handler(e.payload);
        });
        if (!active) {
          unlisten();
        } else {
          unlisteners.push(unlisten);
        }
      }
    });
    return () => {
      active = false;
      for (const u of unlisteners) u();
    };
  }
}

class WebSocketBridgeBackend implements BackendTransport {
  readonly mode = "websocket" as const;
  private ws: WebSocket;
  private reqSeq = 0;
  private pending = new Map<string, { resolve: (v: unknown) => void; reject: (e: Error) => void }>();
  private listeners = new Set<(ev: SessionEvent) => void>();

  constructor(ws: WebSocket) {
    this.ws = ws;
    this.ws.addEventListener("message", (evt) => {
      try {
        const parsed = JSON.parse(String(evt.data));
        if (parsed && typeof parsed.ok === "boolean" && parsed.id) {
          const entry = this.pending.get(parsed.id);
          if (entry) {
            this.pending.delete(parsed.id);
            if (parsed.ok) entry.resolve(parsed.data);
            else entry.reject(new Error(parsed.error || "Bridge command failed"));
          }
          return;
        }
        if (parsed && typeof parsed.event === "string") {
          for (const listener of this.listeners) listener(parsed as SessionEvent);
        }
      } catch {
        // Ignore malformed messages
      }
    });
  }

  private call<T>(cmd: string, payload: Record<string, unknown> = {}): Promise<T> {
    const id = `rpc-${++this.reqSeq}`;
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, {
        resolve: (v) => resolve(v as T),
        reject,
      });
      this.ws.send(JSON.stringify({ id, cmd, ...payload }));
    });
  }

  getSystemSnapshot(): Promise<LocalSystemSnapshot> {
    return this.call("get_system_snapshot");
  }
  getSessionStatus(): Promise<SessionStatus> {
    return this.call("get_status");
  }
  listDiscoveredPeers(): Promise<DiscoveredPeer[]> {
    return this.call("list_discovered_peers");
  }
  async startHost(port: number, pin: string): Promise<number> {
    const res = await this.call<{ port: number }>("start_host", { port, pin });
    return res.port;
  }
  async stopHost(): Promise<void> {
    await this.call("stop_host");
  }
  connectToPeer(addr: string, pin: string): Promise<SessionStatus> {
    return this.call("connect", { addr, pin });
  }
  async disconnectPeer(): Promise<void> {
    await this.call("disconnect");
  }
  switchControlDirection(direction: ControlDirection): Promise<SessionStatus> {
    return this.call("switch_control", { direction });
  }
  async updateDisplayNegotiation(negotiation: DisplayNegotiation): Promise<void> {
    await this.call("update_display", { negotiation });
  }
  setGpuPreference(preference: GpuPreference): Promise<LocalSystemSnapshot> {
    return this.call("set_gpu_preference", { preference });
  }
  async setPairingPin(pin: string): Promise<void> {
    await this.call("set_pairing_pin", { pin });
  }
  async sendInput(event: InputEvent): Promise<void> {
    if (this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ cmd: "send_input", event }));
    }
  }
  requestOsPermissions(): Promise<PermissionStatus> {
    return this.call("request_os_permissions");
  }
  async openOsPrivacySettings(): Promise<void> {}
  async setWindowFullscreen(fullscreen: boolean): Promise<boolean> {
    try {
      if (fullscreen && !document.fullscreenElement) {
        await document.documentElement.requestFullscreen();
      } else if (!fullscreen && document.fullscreenElement) {
        await document.exitFullscreen();
      }
    } catch {
      // CSS full-viewport fallback still applies
    }
    return fullscreen;
  }
  onEvent(handler: (ev: SessionEvent) => void): () => void {
    this.listeners.add(handler);
    return () => this.listeners.delete(handler);
  }
}

class OfflinePreviewBackend implements BackendTransport {
  readonly mode = "offline-preview" as const;
  private status: SessionStatus = {
    connected: false,
    is_host: false,
    listening: false,
    listen_port: 47821,
    pairing_pin: "248610",
    remote_peer_id: null,
    remote_hostname: null,
    remote_os: null,
    remote_addr: null,
    remote_displays: [],
    direction: "client_controls_server",
    local_can_control_remote: false,
    local_is_controlled_by_remote: false,
    negotiated_width: 2560,
    negotiated_height: 1440,
    negotiated_fps: 120,
    resolution_mode: "adaptive",
    same_subnet: true,
    lan_rtt_ms: 0.7,
  };

  async getSystemSnapshot(): Promise<LocalSystemSnapshot> {
    return {
      peer_id: "preview-local-peer",
      hostname: "LocalConnect-Preview",
      os: "windows",
      arch: "x86_64",
      primary_lan_ip: "192.168.1.100",
      interfaces: [
        {
          name: "Ethernet",
          ip: "192.168.1.100",
          netmask: "255.255.255.0",
          broadcast: "192.168.1.255",
          is_loopback: false,
        },
      ],
      displays: [
        {
          id: "DISPLAY1",
          name: "Primary HiDPI Display",
          width: 3840,
          height: 2160,
          max_refresh_hz: 144,
          scale_factor: 2.0,
          is_primary: true,
          supports_2k: true,
          supports_4k: true,
        },
      ],
      gpus: [
        {
          index: 0,
          name: "Preview GPU (10 GB VRAM Demo)",
          vendor: "nvidia",
          class: "discrete",
          total_vram_bytes: 10 * 1024 * 1024 * 1024,
          shared_memory_bytes: 0,
          recommended_backends: ["windows_nvenc"],
        },
      ],
      available_hw_encoders: ["h264_nvenc", "hevc_nvenc"],
      active_hw_profile: {
        os: "windows",
        adapter: {
          index: 0,
          name: "Preview GPU (10 GB VRAM Demo)",
          vendor: "nvidia",
          class: "discrete",
          total_vram_bytes: 10 * 1024 * 1024 * 1024,
          shared_memory_bytes: 0,
          recommended_backends: ["windows_nvenc"],
        },
        backend: "windows_nvenc",
        codec: "hevc",
        ffmpeg_available: true,
        ffmpeg_extra_args: ["-preset", "p2", "-tune", "ull", "-surfaces", "4"],
        surface_pool_count: 4,
        estimated_vram_mb: 160,
      },
      ffmpeg_hw_preview_cmd: null,
      permissions: {
        screen_recording_granted: true,
        accessibility_granted: true,
      },
      telemetry: {
        os: "windows",
        gpu_name: "Preview GPU (10 GB VRAM Demo)",
        gpu_kind: "Discrete",
        active_backend: "Windows NVENC (D3D11 独显加速)",
        active_codec: "hevc",
        max_ratio_pct: 20,
        total_vram_mb: 10240,
        vram_cap_mb: 2048,
        vram_used_mb: 160,
        vram_utilization_pct: 1.6,
        gpu_utilization_pct: 7.4,
        cpu_utilization_pct: 3.2,
        cpu_thread_cap: 3,
        total_ram_mb: 32768,
        ram_cap_mb: 6553,
        ram_used_mb: 142,
        ram_utilization_pct: 0.4,
        throttle_level: 0,
        within_budget: true,
        effective_width: 2560,
        effective_height: 1440,
        effective_fps: 144,
        target_bitrate_kbps: 28000,
        lan_rtt_ms: 0.7,
        same_subnet: true,
      },
    };
  }
  async getSessionStatus(): Promise<SessionStatus> {
    return { ...this.status };
  }
  async listDiscoveredPeers(): Promise<DiscoveredPeer[]> {
    return [];
  }
  async startHost(port: number, pin: string): Promise<number> {
    this.status.listening = true;
    this.status.listen_port = port;
    this.status.pairing_pin = pin;
    return port;
  }
  async stopHost(): Promise<void> {
    this.status.listening = false;
  }
  async connectToPeer(): Promise<SessionStatus> {
    throw new Error("请通过 Tauri 桌面客户端运行，或先启动 `localconnect-cli bridge` 连接 Rust 后端。");
  }
  async disconnectPeer(): Promise<void> {
    this.status.connected = false;
  }
  async switchControlDirection(direction: ControlDirection): Promise<SessionStatus> {
    this.status.direction = direction;
    return { ...this.status };
  }
  async updateDisplayNegotiation(): Promise<void> {}
  async setGpuPreference(): Promise<LocalSystemSnapshot> {
    return this.getSystemSnapshot();
  }
  async setPairingPin(pin: string): Promise<void> {
    this.status.pairing_pin = pin;
  }
  async sendInput(): Promise<void> {}
  async requestOsPermissions(): Promise<PermissionStatus> {
    return { screen_recording_granted: true, accessibility_granted: true };
  }
  async openOsPrivacySettings(): Promise<void> {}
  async setWindowFullscreen(fullscreen: boolean): Promise<boolean> {
    try {
      if (fullscreen && !document.fullscreenElement) {
        await document.documentElement.requestFullscreen();
      } else if (!fullscreen && document.fullscreenElement) {
        await document.exitFullscreen();
      }
    } catch {
      // CSS full-viewport fallback still applies
    }
    return fullscreen;
  }
  onEvent(): () => void {
    return () => {};
  }
}

export async function createBackend(): Promise<BackendTransport> {
  if (isTauriRuntime()) {
    return new TauriBackend();
  }

  const wsUrl = "ws://127.0.0.1:47830";
  try {
    const ws = await new Promise<WebSocket>((resolve, reject) => {
      const sock = new WebSocket(wsUrl);
      const timer = setTimeout(() => {
        sock.close();
        reject(new Error("timeout"));
      }, 900);
      sock.addEventListener("open", () => {
        clearTimeout(timer);
        resolve(sock);
      });
      sock.addEventListener("error", () => {
        clearTimeout(timer);
        reject(new Error("ws error"));
      });
    });
    return new WebSocketBridgeBackend(ws);
  } catch {
    return new OfflinePreviewBackend();
  }
}
