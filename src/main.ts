import "./styles.css";
import { RemoteCanvasController } from "./components/RemoteCanvas";
import { createBackend, type BackendTransport } from "./services/backend";
import type {
  ControlDirection,
  DiscoveredPeer,
  DisplayNegotiation,
  GpuPreference,
  LocalSystemSnapshot,
  OsKind,
  ResolutionMode,
  ResourceTelemetry,
  SessionEvent,
  SessionStatus,
} from "./types";

interface AppModel {
  snapshot: LocalSystemSnapshot | null;
  status: SessionStatus | null;
  peers: DiscoveredPeer[];
  localTelemetry: ResourceTelemetry | null;
  remoteTelemetry: ResourceTelemetry | null;
  gpuPreference: GpuPreference;
  resolutionMode: ResolutionMode;
  useHardwareMaxHz: boolean;
  isFullscreen: boolean;
  dblClickFullscreen: boolean;
  permDismissed: boolean;
  wasMissingPerm: boolean;
  lastViewport: { width: number; height: number; dpr: number };
  toast: string | null;
}

const model: AppModel = {
  snapshot: null,
  status: null,
  peers: [],
  localTelemetry: null,
  remoteTelemetry: null,
  gpuPreference: "auto",
  resolutionMode: "adaptive",
  useHardwareMaxHz: true,
  isFullscreen: false,
  dblClickFullscreen: true,
  permDismissed: localStorage.getItem("lc_perm_dismissed_v1") === "1",
  wasMissingPerm: false,
  lastViewport: { width: 1920, height: 1080, dpr: window.devicePixelRatio || 1 },
  toast: null,
};

let backend: BackendTransport;
let canvasCtrl: RemoteCanvasController | null = null;
let toastTimer: number | null = null;

function osBadge(os: OsKind | null | undefined): string {
  switch (os) {
    case "windows":
      return "Windows";
    case "mac_os":
      return "macOS";
    case "linux":
      return "Linux";
    default:
      return "Desktop";
  }
}

function showToast(message: string): void {
  model.toast = message;
  const el = document.getElementById("toast-box");
  if (el) {
    el.textContent = message;
    el.hidden = false;
  }
  if (toastTimer !== null) window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    model.toast = null;
    const box = document.getElementById("toast-box");
    if (box) box.hidden = true;
  }, 4200);
}

function escapeHtml(s: string): string {
  return s
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function renderShell(): void {
  const root = document.getElementById("app");
  if (!root) return;

  root.innerHTML = `
    <header class="topbar">
      <div class="brand-group">
        <div class="brand-logo" aria-hidden="true">LC</div>
        <div>
          <h1 class="brand-title">LocalConnect</h1>
          <div class="brand-sub" id="local-identity">正在检测本地硬件与局域网接口...</div>
        </div>
        <span class="badge" id="transport-badge">Init</span>
        <span class="badge ok" id="lan-rtt-badge">LAN 优化就绪</span>
      </div>

      <div class="control-group" role="group" aria-label="双向控制方向切换">
        <div class="segmented" id="direction-segmented">
          <button type="button" data-dir="client_controls_server" aria-pressed="true" disabled>
            客户端控制服务端
          </button>
          <button type="button" data-dir="server_controls_client" aria-pressed="false" disabled>
            服务端控制客户端
          </button>
          <button type="button" data-dir="dual_interactive" aria-pressed="false" disabled>
            双向协作
          </button>
        </div>

        <select id="resolution-select" class="select" style="width:auto;" aria-label="分辨率模式">
          <option value="adaptive" selected>分辨率: 自适应 (默认)</option>
          <option value="native">原生分辨率</option>
          <option value="mac_os2_k">macOS 2K (2560×1440 HiDPI)</option>
          <option value="mac_os4_k">macOS 4K (3840×2160 HiDPI)</option>
          <option value="fhd1080p">1080p (1920×1080)</option>
        </select>

        <label class="checkbox-wrap" for="max-hz-toggle" title="以显示设备硬件最高刷新率输出">
          <input type="checkbox" id="max-hz-toggle" checked />
          <span id="max-hz-label">硬件最高刷新率</span>
        </label>

        <button type="button" class="btn" id="open-settings-btn">硬件与安全设置</button>
      </div>
    </header>

    <main class="workspace">
      <aside class="panel panel-left scroller">
        <section class="perm-alert" id="macos-perm-card" hidden>
          <div class="row">
            <strong>需要系统隐私授权</strong>
            <span class="badge warn" id="perm-status-badge">待授权</span>
          </div>
          <div id="perm-status-detail" class="peer-meta">
            macOS 需开启「屏幕录制」与「辅助功能」权限，才能传输画面与接收鼠标点击控制。
          </div>
          <div class="row" style="flex-wrap:wrap;">
            <button type="button" class="btn primary" id="request-perm-btn" style="flex:1;">请求授权</button>
            <button type="button" class="btn" id="open-sys-perm-btn">系统设置</button>
            <button type="button" class="btn" id="dismiss-perm-btn">我已开启</button>
          </div>
        </section>

        <section class="card">
          <h2 class="card-title">
            <span>本机服务端 (Host)</span>
            <span class="badge" id="host-status-badge">未监听</span>
          </h2>
          <div class="row">
            <span class="peer-meta">局域网地址</span>
            <span class="mono" id="host-lan-addr">--</span>
          </div>
          <div class="row">
            <label for="host-port" class="peer-meta">监听端口</label>
            <input id="host-port" class="input mono" style="width:110px;" type="number" value="47821" min="1024" max="65535" />
          </div>
          <div class="row">
            <label for="host-pin" class="peer-meta">配对 PIN</label>
            <input id="host-pin" class="input mono" style="width:110px;" type="text" value="248610" maxlength="12" />
          </div>
          <div class="row">
            <button type="button" class="btn primary" id="toggle-host-btn" style="flex:1;">启动本机监听</button>
          </div>
        </section>

        <section class="card">
          <h2 class="card-title">
            <span>局域网连接 (Client)</span>
            <span class="badge ok">同网段优先</span>
          </h2>
          <input id="connect-addr" class="input mono" type="text" placeholder="例如 192.168.1.25:47821" />
          <input id="connect-pin" class="input mono" type="text" value="248610" placeholder="输入对方配对 PIN" />
          <div class="row">
            <button type="button" class="btn primary" id="connect-btn" style="flex:1;">连接设备</button>
            <button type="button" class="btn danger" id="disconnect-btn" hidden>断开</button>
          </div>
        </section>

        <section class="card" style="flex:1;">
          <h2 class="card-title">
            <span>局域网自动发现</span>
            <button type="button" class="btn" id="refresh-peers-btn" style="padding:0.15rem 0.45rem;font-size:0.72rem;">刷新</button>
          </h2>
          <ul class="peer-list" id="peer-list">
            <li class="peer-meta">正在扫描同一局域网下的 LocalConnect 设备 (UDP 47820)...</li>
          </ul>
        </section>
      </aside>

      <section class="stage-wrap" id="stage-wrap" aria-label="远程桌面画布">
        <div class="stage-banner" id="stage-banner" title="双击可切换全屏 / 还原">
          <span id="stage-role-text">未连接 — 启动本机服务端或连接局域网设备即可开始双向控制</span>
          <div class="stage-banner-actions">
            <span class="mono" id="stage-stream-meta">0×0 @ 0Hz · 双击画布全屏</span>
            <label class="checkbox-wrap" for="dblclick-fs-toggle" title="关闭后双击将直接作为远程双击事件发送">
              <input type="checkbox" id="dblclick-fs-toggle" checked />
              <span>双击全屏</span>
            </label>
            <button type="button" class="btn" id="toggle-fullscreen-btn" style="padding:0.2rem 0.55rem;font-size:0.74rem;">
              全屏
            </button>
          </div>
        </div>
        <div class="canvas-container" id="canvas-container">
          <canvas id="remote-canvas" class="remote-canvas" tabindex="0"></canvas>
          <div class="stage-placeholder" id="stage-placeholder">
            <h2>LocalConnect 跨平台双向远程控制</h2>
            <p>
              支持 Windows / macOS / Linux 局域网低延迟直连，支持鼠标移动/点击/拖拽/滚轮与键盘双向控制；
              <strong>双击显示区域</strong>或按 <strong>F11</strong> 可随时切换全屏最大化显示。
            </p>
          </div>
        </div>
      </section>

      <aside class="panel panel-right scroller">
        <section class="card">
          <h2 class="card-title">
            <span>硬件加速管线</span>
            <span class="badge ok" id="budget-status-badge">≤20% 受控</span>
          </h2>
          <div id="gpu-summary" class="peer-meta">检测 GPU 中...</div>
          <div class="gpu-chip-grid" id="gpu-pref-group">
            <button type="button" class="btn primary" data-gpu="auto">智能自动</button>
            <button type="button" class="btn" data-gpu="integrated_gpu">核显优先</button>
            <button type="button" class="btn" data-gpu="discrete_gpu">独显优先</button>
            <button type="button" class="btn" data-gpu="software_fallback">轻量软解</button>
          </div>
        </section>

        <section class="card">
          <h2 class="card-title">
            <span>≤ 20% 硬件资源硬性红线</span>
            <span class="mono" id="throttle-badge">L0 原画</span>
          </h2>

          <div class="meter">
            <div class="meter-head">
              <span>显存 VRAM</span>
              <span class="mono" id="vram-meter-text">--</span>
            </div>
            <progress id="vram-progress" max="20" value="0"></progress>
            <div class="meter-sub" id="vram-cap-sub">硬性上限：总显存的 20%</div>
          </div>

          <div class="meter">
            <div class="meter-head">
              <span>GPU 编码器负载</span>
              <span class="mono" id="gpu-meter-text">--</span>
            </div>
            <progress id="gpu-progress" max="20" value="0"></progress>
          </div>

          <div class="meter">
            <div class="meter-head">
              <span>CPU 占用</span>
              <span class="mono" id="cpu-meter-text">--</span>
            </div>
            <progress id="cpu-progress" max="20" value="0"></progress>
            <div class="meter-sub" id="cpu-cap-sub">线程上限：逻辑核心 20%</div>
          </div>

          <div class="meter">
            <div class="meter-head">
              <span>内存 RAM</span>
              <span class="mono" id="ram-meter-text">--</span>
            </div>
            <progress id="ram-progress" max="20" value="0"></progress>
          </div>
        </section>

        <section class="card">
          <h2 class="card-title"><span>本机显示与编码能力</span></h2>
          <div id="display-caps" class="peer-meta">--</div>
        </section>
      </aside>
    </main>

    <div class="toast" id="toast-box" hidden role="status" aria-live="polite"></div>

    <dialog id="settings-dialog" closedby="any" aria-labelledby="settings-dialog-title">
      <div class="dialog-header">
        <h1 id="settings-dialog-title">硬件加速管线与安全设置</h1>
        <form method="dialog">
          <button type="submit" class="btn" value="close" aria-label="关闭设置窗口">关闭</button>
        </form>
      </div>
      <div class="dialog-body">
        <div>
          <label for="dialog-pin-input" class="peer-meta">默认配对 PIN（局域网双向认证）</label>
          <input id="dialog-pin-input" class="input mono" type="text" value="248610" autofocus />
        </div>
        <div>
          <div class="peer-meta" style="margin-bottom:0.35rem;">已检测到的本机 GPU 适配器（支持核显 / 独显 / Apple M 系列）</div>
          <div id="dialog-gpu-list" class="code-box">加载中...</div>
        </div>
        <div>
          <div class="peer-meta" style="margin-bottom:0.35rem;">当前 FFmpeg 硬件加速低显存管线参数预览（≤20% 资源预算）</div>
          <div id="dialog-ffmpeg-cmd" class="code-box">--</div>
        </div>
      </div>
      <div class="dialog-footer">
        <form method="dialog">
          <button type="submit" class="btn" value="cancel">取消</button>
          <button type="submit" class="btn primary" value="save">保存配对 PIN</button>
        </form>
      </div>
    </dialog>
  `;
}

function updateUI(): void {
  const snap = model.snapshot;
  const st = model.status;
  const tel = model.localTelemetry ?? snap?.telemetry ?? null;

  if (snap) {
    const idEl = document.getElementById("local-identity");
    if (idEl) {
      idEl.textContent = `${snap.hostname} (${osBadge(snap.os)} ${snap.arch}) · LAN ${snap.primary_lan_ip}`;
    }
    const hostAddr = document.getElementById("host-lan-addr");
    if (hostAddr) {
      const port = st?.listen_port ?? 47821;
      hostAddr.textContent = `${snap.primary_lan_ip}:${port}`;
    }

    const dispEl = document.getElementById("display-caps");
    if (dispEl) {
      dispEl.innerHTML = snap.displays
        .map(
          (d) =>
            `<div><strong>${escapeHtml(d.name)}</strong>: ${d.width}×${d.height} @ <strong>${d.max_refresh_hz}Hz</strong> ${
              d.supports_4k ? "· 4K" : d.supports_2k ? "· 2K" : ""
            }</div>`
        )
        .join("");
    }

    const primary = snap.displays[0];
    const maxHzLabel = document.getElementById("max-hz-label");
    if (maxHzLabel && primary) {
      maxHzLabel.textContent = `硬件最高刷新率 (${primary.max_refresh_hz}Hz)`;
    }

    const dialogGpus = document.getElementById("dialog-gpu-list");
    if (dialogGpus) {
      dialogGpus.textContent = snap.gpus
        .map((g) => {
          const totalMb = Math.round(g.total_vram_bytes / (1024 * 1024));
          const capMb = Math.round((g.total_vram_bytes * 0.2) / (1024 * 1024));
          return `[#${g.index}] ${g.name} (${g.class}) | VRAM: ${totalMb} MB -> 20% Cap: ${capMb} MB`;
        })
        .join("\n");
    }

    const ffmpegBox = document.getElementById("dialog-ffmpeg-cmd");
    if (ffmpegBox) {
      ffmpegBox.textContent = snap.ffmpeg_hw_preview_cmd
        ? `ffmpeg ${snap.ffmpeg_hw_preview_cmd.join(" ")}`
        : "当前未检测到系统 FFmpeg 硬件编码器，已自动启用纯 Rust 轻量级低延迟帧通道 (<=20% CPU)。";
    }

    const permCard = document.getElementById("macos-perm-card");
    const permDetail = document.getElementById("perm-status-detail");
    const permBadge = document.getElementById("perm-status-badge");
    if (permCard && permDetail && snap.permissions) {
      const missingScreen = !snap.permissions.screen_recording_granted;
      const missingAx = !snap.permissions.accessibility_granted;
      const hasMissing = missingScreen || missingAx;
      if (!hasMissing) {
        if (model.wasMissingPerm) {
          model.wasMissingPerm = false;
          showToast("「屏幕录制」与「辅助功能」权限已就绪，提醒已自动关闭");
        }
        permCard.hidden = true;
      } else {
        model.wasMissingPerm = true;
        permCard.hidden = model.permDismissed;
        if (permBadge) {
          permBadge.textContent =
            !missingScreen && missingAx
              ? "缺辅助功能"
              : missingScreen && !missingAx
                ? "缺屏幕录制"
                : "待授权";
        }
        permDetail.textContent =
          `屏幕录制: ${missingScreen ? "未授权" : "已开启"} · 辅助功能: ${missingAx ? "未授权" : "已开启"}。` +
          `覆盖升级后如已勾选仍未生效，请点「系统设置」先删(-)后加(+)重新勾选。`;
      }
    }
  }

  const transportBadge = document.getElementById("transport-badge");
  if (transportBadge) {
    transportBadge.textContent =
      backend.mode === "tauri"
        ? "Native Rust + Tauri"
        : backend.mode === "websocket"
          ? "Rust WS Bridge"
          : "UI 预览模式";
  }

  if (st) {
    const hostBadge = document.getElementById("host-status-badge");
    const hostBtn = document.getElementById("toggle-host-btn");
    if (hostBadge) {
      hostBadge.textContent = st.listening ? `监听中 :${st.listen_port}` : "未监听";
      hostBadge.className = st.listening ? "badge ok" : "badge";
    }
    if (hostBtn) {
      hostBtn.textContent = st.listening ? "停止本机监听" : "启动本机监听";
      hostBtn.className = st.listening ? "btn danger" : "btn primary";
    }

    const disconnectBtn = document.getElementById("disconnect-btn");
    if (disconnectBtn) disconnectBtn.hidden = !st.connected;

    const rttBadge = document.getElementById("lan-rtt-badge");
    if (rttBadge) {
      if (st.connected) {
        rttBadge.textContent = `${st.same_subnet ? "同网段直连" : "跨网段"} · RTT ${st.lan_rtt_ms.toFixed(1)}ms`;
        rttBadge.className = st.same_subnet ? "badge ok" : "badge warn";
      } else {
        rttBadge.textContent = "局域网同网段优化就绪";
        rttBadge.className = "badge ok";
      }
    }

    // Update 3-way bidirectional control switcher buttons
    const dirBtns = document.querySelectorAll<HTMLButtonElement>("#direction-segmented button");
    dirBtns.forEach((btn) => {
      const dir = btn.dataset.dir as ControlDirection;
      btn.disabled = !st.connected;
      btn.setAttribute("aria-pressed", String(st.direction === dir));
    });

    const roleText = document.getElementById("stage-role-text");
    const streamMeta = document.getElementById("stage-stream-meta");
    const placeholder = document.getElementById("stage-placeholder");

    if (roleText) {
      if (!st.connected) {
        roleText.textContent = "未连接 — 启动本机服务端或连接局域网设备即可开始双向控制";
      } else if (st.direction === "dual_interactive") {
        roleText.textContent = `双向协作中 ↔ ${st.remote_hostname ?? st.remote_addr} (${osBadge(st.remote_os)}) — 双方均可实时交互`;
      } else if (st.local_can_control_remote) {
        roleText.textContent = `正在控制对方：${st.remote_hostname ?? st.remote_addr} (${osBadge(st.remote_os)}) — 点击上方可切换由对方控制本机`;
      } else {
        roleText.textContent = `对方正在控制本机：${st.remote_hostname ?? st.remote_addr} — 按 Ctrl+Alt+S 或点击上方可立即接管控制权`;
      }
    }

    if (streamMeta) {
      const renderFps = canvasCtrl?.currentRenderFps || st.negotiated_fps;
      streamMeta.textContent = `${st.negotiated_width}×${st.negotiated_height} @ ${renderFps}Hz · ${
        model.isFullscreen ? "双击/Esc 退出全屏" : "双击画布全屏"
      }`;
    }

    const fsBtn = document.getElementById("toggle-fullscreen-btn");
    if (fsBtn) {
      fsBtn.textContent = model.isFullscreen ? "退出全屏" : "全屏";
    }

    const appEl = document.getElementById("app");
    if (appEl) {
      appEl.classList.toggle("is-stage-fullscreen", model.isFullscreen);
    }

    if (placeholder) {
      placeholder.style.display = st.connected && st.local_can_control_remote ? "none" : "flex";
    }
  }

  if (tel) {
    const gpuSummary = document.getElementById("gpu-summary");
    if (gpuSummary) {
      gpuSummary.innerHTML = `<div><strong>${escapeHtml(tel.gpu_name)}</strong></div><div>${escapeHtml(tel.active_backend)} · 编码: <span class="mono">${tel.active_codec.toUpperCase()}</span></div>`;
    }

    const budgetBadge = document.getElementById("budget-status-badge");
    if (budgetBadge) {
      budgetBadge.textContent = tel.within_budget ? "≤20% 达标" : "触发 20% 保护";
      budgetBadge.className = tel.within_budget ? "badge ok" : "badge danger";
    }

    const throttleBadge = document.getElementById("throttle-badge");
    if (throttleBadge) {
      throttleBadge.textContent =
        tel.throttle_level === 0 ? "L0 满血画质" : `L${tel.throttle_level} 智能限流`;
    }

    setMeter(
      "vram",
      tel.vram_utilization_pct,
      `${tel.vram_used_mb} / ${tel.vram_cap_mb} MB (${tel.vram_utilization_pct.toFixed(1)}%)`
    );
    const vramSub = document.getElementById("vram-cap-sub");
    if (vramSub) {
      vramSub.textContent = `总显存 ${(tel.total_vram_mb / 1024).toFixed(1)} GB · 20% 硬上限 ${(tel.vram_cap_mb / 1024).toFixed(2)} GB`;
    }

    setMeter("gpu", tel.gpu_utilization_pct, `${tel.gpu_utilization_pct.toFixed(1)}% / 20%`);
    setMeter("cpu", tel.cpu_utilization_pct, `${tel.cpu_utilization_pct.toFixed(1)}% / 20%`);
    const cpuSub = document.getElementById("cpu-cap-sub");
    if (cpuSub) {
      cpuSub.textContent = `编码线程上限：≤ ${tel.cpu_thread_cap} 线程（20% 核心红线）`;
    }
    setMeter(
      "ram",
      tel.ram_utilization_pct,
      `${tel.ram_used_mb} / ${tel.ram_cap_mb} MB (${tel.ram_utilization_pct.toFixed(1)}%)`
    );
  }

  // GPU preference active state
  document.querySelectorAll<HTMLButtonElement>("#gpu-pref-group button").forEach((btn) => {
    const active = btn.dataset.gpu === model.gpuPreference;
    btn.className = active ? "btn primary" : "btn";
  });

  renderPeerList();
}

function setMeter(prefix: string, pct: number, label: string): void {
  const txt = document.getElementById(`${prefix}-meter-text`);
  const prog = document.getElementById(`${prefix}-progress`) as HTMLProgressElement | null;
  if (txt) txt.textContent = label;
  if (prog) prog.value = Math.min(20, Math.max(0, pct));
}

function renderPeerList(): void {
  const list = document.getElementById("peer-list");
  if (!list) return;
  if (model.peers.length === 0) {
    list.innerHTML = `<li class="peer-meta">暂未发现其他局域网设备。请在同一网络内的另一台 Windows/macOS/Linux 上打开 LocalConnect。</li>`;
    return;
  }

  list.innerHTML = model.peers
    .map(
      (p) => `
      <li class="peer-item">
        <div class="row">
          <strong>${escapeHtml(p.hostname)}</strong>
          <span class="badge ${p.same_subnet ? "ok" : ""}">${p.same_subnet ? "同网段" : "LAN"} · ${osBadge(p.os)}</span>
        </div>
        <div class="peer-meta mono">${escapeHtml(p.ip)}:${p.listen_port} · ${p.display_width}×${p.display_height} @ ${p.max_refresh_hz}Hz</div>
        <div class="peer-meta">${escapeHtml(p.gpu_summary)}</div>
        <button type="button" class="btn primary connect-discovered-btn" data-addr="${escapeHtml(p.ip)}:${p.listen_port}">一键直连</button>
      </li>
    `
    )
    .join("");

  list.querySelectorAll<HTMLButtonElement>(".connect-discovered-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      const addr = btn.dataset.addr;
      if (!addr) return;
      const addrInput = document.getElementById("connect-addr") as HTMLInputElement | null;
      if (addrInput) addrInput.value = addr;
      void handleConnect(addr);
    });
  });
}

async function handleConnect(overrideAddr?: string): Promise<void> {
  const addrInput = document.getElementById("connect-addr") as HTMLInputElement | null;
  const pinInput = document.getElementById("connect-pin") as HTMLInputElement | null;
  const addr = (overrideAddr ?? addrInput?.value ?? "").trim();
  const pin = (pinInput?.value ?? "").trim();
  if (!addr) {
    showToast("请输入目标设备的局域网 IP:端口");
    return;
  }
  try {
    model.status = await backend.connectToPeer(addr, pin);
    updateUI();
    await pushDisplayNegotiation();
    showToast(`已连接到 ${model.status.remote_hostname ?? addr}`);
  } catch (err) {
    showToast(`连接失败: ${err instanceof Error ? err.message : String(err)}`);
  }
}

async function pushDisplayNegotiation(): Promise<void> {
  if (!model.status?.connected) return;
  const container = document.getElementById("canvas-container");
  if (container && container.clientWidth >= 200 && container.clientHeight >= 120) {
    model.lastViewport = {
      width: Math.round(container.clientWidth),
      height: Math.round(container.clientHeight),
      dpr: window.devicePixelRatio || 1,
    };
  }
  const negotiation: DisplayNegotiation = {
    mode: model.resolutionMode,
    viewport_width: model.lastViewport.width,
    viewport_height: model.lastViewport.height,
    device_pixel_ratio: model.lastViewport.dpr,
    use_hardware_max_hz: model.useHardwareMaxHz,
    custom_max_hz: model.useHardwareMaxHz ? null : 60,
  };
  try {
    await backend.updateDisplayNegotiation(negotiation);
  } catch (err) {
    showToast(`分辨率协商失败: ${err instanceof Error ? err.message : String(err)}`);
  }
}

async function setStageFullscreen(enable: boolean): Promise<void> {
  model.isFullscreen = enable;
  const appEl = document.getElementById("app");
  if (appEl) {
    appEl.classList.toggle("is-stage-fullscreen", enable);
  }
  try {
    await backend.setWindowFullscreen(enable);
  } catch {
    // Even if OS native fullscreen is unavailable, CSS full-viewport mode remains active.
  }
  updateUI();
  if (model.resolutionMode === "adaptive" && model.status?.connected) {
    window.setTimeout(() => {
      void pushDisplayNegotiation();
    }, 200);
  }
}

function wireEvents(): void {
  const canvas = document.getElementById("remote-canvas") as HTMLCanvasElement | null;
  if (canvas) {
    canvasCtrl = new RemoteCanvasController(canvas, {
      canSendInput: () => Boolean(model.status?.connected && model.status.local_can_control_remote),
      doubleClickTogglesFullscreen: () => model.dblClickFullscreen,
      onDoubleClickViewport: () => {
        void setStageFullscreen(!model.isFullscreen);
      },
      onInput: (ev) => {
        void backend.sendInput(ev).catch((err) => {
          console.error("sendInput failed:", err);
        });
      },
      onViewportResized: (width, height, dpr) => {
        model.lastViewport = { width, height, dpr };
        if (model.resolutionMode === "adaptive" && model.status?.connected) {
          void pushDisplayNegotiation();
        }
      },
    });
  }

  // Double-click banner or click button to toggle Fullscreen / Maximize
  document.getElementById("stage-banner")?.addEventListener("dblclick", () => {
    void setStageFullscreen(!model.isFullscreen);
  });

  document.getElementById("toggle-fullscreen-btn")?.addEventListener("click", () => {
    void setStageFullscreen(!model.isFullscreen);
  });

  const dblFsToggle = document.getElementById("dblclick-fs-toggle") as HTMLInputElement | null;
  dblFsToggle?.addEventListener("change", () => {
    model.dblClickFullscreen = dblFsToggle.checked;
  });

  // macOS privacy permissions button & dismiss
  document.getElementById("request-perm-btn")?.addEventListener("click", async () => {
    try {
      const perms = await backend.requestOsPermissions();
      if (model.snapshot) {
        model.snapshot.permissions = perms;
      }
      updateUI();
      if (perms.screen_recording_granted && perms.accessibility_granted) {
        showToast("「屏幕录制」与「辅助功能」权限均已开启");
      } else {
        showToast("已拉起系统授权，请在「隐私与安全性」勾选 LocalConnect 后切回本窗口");
      }
    } catch (err) {
      showToast(`请求授权失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  });

  document.getElementById("open-sys-perm-btn")?.addEventListener("click", () => {
    void backend.openOsPrivacySettings();
  });

  document.getElementById("dismiss-perm-btn")?.addEventListener("click", () => {
    model.permDismissed = true;
    localStorage.setItem("lc_perm_dismissed_v1", "1");
    const permCard = document.getElementById("macos-perm-card");
    if (permCard) permCard.hidden = true;
    updateUI();
  });

  // Immediately re-check macOS permissions whenever the user returns from System Settings
  window.addEventListener("focus", () => {
    if (!model.snapshot) return;
    const p = model.snapshot.permissions;
    if (!p.screen_recording_granted || !p.accessibility_granted) {
      void backend.getSystemSnapshot().then((latest) => {
        model.snapshot = latest;
        updateUI();
      }).catch(() => {});
    }
  });

  // Host listen toggle
  document.getElementById("toggle-host-btn")?.addEventListener("click", async () => {
    const portInput = document.getElementById("host-port") as HTMLInputElement | null;
    const pinInput = document.getElementById("host-pin") as HTMLInputElement | null;
    try {
      if (model.status?.listening) {
        await backend.stopHost();
        showToast("已停止本机服务端监听");
      } else {
        const port = Number(portInput?.value || 47821);
        const pin = (pinInput?.value || "248610").trim();
        const boundPort = await backend.startHost(port, pin);
        showToast(`本机服务端已启动，监听端口 ${boundPort}（支持双向控制切换）`);
      }
      model.status = await backend.getSessionStatus();
      updateUI();
    } catch (err) {
      showToast(`服务端操作失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  });

  // Client connect / disconnect
  document.getElementById("connect-btn")?.addEventListener("click", () => {
    void handleConnect();
  });

  document.getElementById("disconnect-btn")?.addEventListener("click", async () => {
    await backend.disconnectPeer();
    canvasCtrl?.clear();
    model.status = await backend.getSessionStatus();
    updateUI();
    showToast("已断开远程连接");
  });

  // Refresh LAN peers
  document.getElementById("refresh-peers-btn")?.addEventListener("click", async () => {
    model.peers = await backend.listDiscoveredPeers();
    renderPeerList();
  });

  // Bidirectional control switcher
  document.querySelectorAll<HTMLButtonElement>("#direction-segmented button").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const dir = btn.dataset.dir as ControlDirection;
      try {
        model.status = await backend.switchControlDirection(dir);
        updateUI();
        showToast(
          dir === "client_controls_server"
            ? "已切换：客户端控制服务端"
            : dir === "server_controls_client"
              ? "已切换：服务端控制客户端"
              : "已切换：双向协作模式"
        );
      } catch (err) {
        showToast(`切换控制方向失败: ${err instanceof Error ? err.message : String(err)}`);
      }
    });
  });

  // Global hotkeys: Ctrl+Alt+S (bidirectional swap), F11 (toggle fullscreen), Esc (exit fullscreen)
  window.addEventListener("keydown", async (e) => {
    if (e.code === "F11") {
      e.preventDefault();
      await setStageFullscreen(!model.isFullscreen);
      return;
    }
    if (e.code === "Escape" && model.isFullscreen) {
      e.preventDefault();
      await setStageFullscreen(false);
      return;
    }
    if (e.ctrlKey && e.altKey && e.code === "KeyS" && model.status?.connected) {
      e.preventDefault();
      const next: ControlDirection =
        model.status.direction === "client_controls_server"
          ? "server_controls_client"
          : "client_controls_server";
      try {
        model.status = await backend.switchControlDirection(next);
        updateUI();
        showToast(`快捷键双向切换成功 -> ${next}`);
      } catch {
        // ignore
      }
    }
  });

  // Resolution mode & hardware max refresh rate controls
  const resSelect = document.getElementById("resolution-select") as HTMLSelectElement | null;
  resSelect?.addEventListener("change", () => {
    model.resolutionMode = resSelect.value as ResolutionMode;
    void pushDisplayNegotiation();
  });

  const maxHzToggle = document.getElementById("max-hz-toggle") as HTMLInputElement | null;
  maxHzToggle?.addEventListener("change", () => {
    model.useHardwareMaxHz = maxHzToggle.checked;
    void pushDisplayNegotiation();
  });

  // GPU acceleration preference switcher (Auto / iGPU / dGPU / Software)
  document.querySelectorAll<HTMLButtonElement>("#gpu-pref-group button").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const pref = btn.dataset.gpu as GpuPreference;
      model.gpuPreference = pref;
      try {
        model.snapshot = await backend.setGpuPreference(pref);
        model.localTelemetry = model.snapshot.telemetry;
        updateUI();
        showToast(`已切换硬件加速策略: ${model.snapshot.telemetry.active_backend}`);
      } catch (err) {
        showToast(`切换硬件加速失败: ${err instanceof Error ? err.message : String(err)}`);
      }
    });
  });

  // Native <dialog> modal setup with closedby="any" fallback for WebKit/Safari
  const dialog = document.getElementById("settings-dialog") as HTMLDialogElement | null;
  document.getElementById("open-settings-btn")?.addEventListener("click", () => {
    if (!dialog) return;
    const pinField = document.getElementById("dialog-pin-input") as HTMLInputElement | null;
    if (pinField && model.status) pinField.value = model.status.pairing_pin;
    dialog.showModal();
  });

  if (dialog) {
    dialog.addEventListener("close", async () => {
      const choice = dialog.returnValue;
      dialog.returnValue = "";
      if (choice === "save") {
        const pinField = document.getElementById("dialog-pin-input") as HTMLInputElement | null;
        const newPin = pinField?.value.trim();
        if (newPin) {
          await backend.setPairingPin(newPin);
          const hostPin = document.getElementById("host-pin") as HTMLInputElement | null;
          if (hostPin) hostPin.value = newPin;
          model.status = await backend.getSessionStatus();
          updateUI();
          showToast("配对 PIN 已更新");
        }
      }
    });

    if (!("closedBy" in HTMLDialogElement.prototype)) {
      const isOutside = (e: PointerEvent): boolean => {
        const r = dialog.getBoundingClientRect();
        return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
      };
      let pressedOutside = false;
      dialog.addEventListener("pointerdown", (e) => {
        pressedOutside = isOutside(e);
      });
      dialog.addEventListener("pointerup", (e) => {
        if (pressedOutside && isOutside(e)) dialog.close();
      });
    }
  }
}

function handleSessionEvent(ev: SessionEvent): void {
  switch (ev.event) {
    case "frame_received":
      canvasCtrl?.pushFrame(ev);
      break;
    case "status_changed":
      model.status = ev;
      updateUI();
      break;
    case "telemetry_updated":
      model.localTelemetry = ev.local;
      model.remoteTelemetry = ev.remote;
      updateUI();
      break;
    case "control_switched":
      if (model.status) {
        model.status.direction = ev.direction;
        model.status.local_can_control_remote = ev.local_can_control_remote;
        updateUI();
      }
      break;
    case "display_updated":
      if (model.status) {
        model.status.negotiated_width = ev.width;
        model.status.negotiated_height = ev.height;
        model.status.negotiated_fps = ev.fps;
        model.status.resolution_mode = ev.mode;
        updateUI();
      }
      break;
    case "error":
      showToast(ev.message);
      break;
  }
}

async function bootstrap(): Promise<void> {
  renderShell();
  backend = await createBackend();
  wireEvents();

  backend.onEvent(handleSessionEvent);

  const [snap, status, peers] = await Promise.all([
    backend.getSystemSnapshot(),
    backend.getSessionStatus(),
    backend.listDiscoveredPeers(),
  ]);
  model.snapshot = snap;
  model.localTelemetry = snap.telemetry;
  model.status = status;
  model.peers = peers;
  updateUI();

  // Periodic LAN peer refresh, permission auto-check & idle telemetry polling
  window.setInterval(async () => {
    try {
      model.peers = await backend.listDiscoveredPeers();
      const needsPermRecheck = Boolean(
        model.snapshot &&
          !model.permDismissed &&
          (!model.snapshot.permissions.screen_recording_granted ||
            !model.snapshot.permissions.accessibility_granted)
      );
      if (!model.status?.connected || needsPermRecheck) {
        const latest = await backend.getSystemSnapshot();
        model.snapshot = latest;
        if (!model.status?.connected) {
          model.localTelemetry = latest.telemetry;
        }
      }
      updateUI();
    } catch {
      // ignore transient errors
    }
  }, 2000);
}

void bootstrap();
