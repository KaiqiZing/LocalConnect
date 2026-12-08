import type { InputEvent, MouseButton, UiFrameEvent } from "../types";

export interface RemoteCanvasCallbacks {
  onInput: (ev: InputEvent) => void;
  onViewportResized: (width: number, height: number, dpr: number) => void;
  onDoubleClickViewport: () => void;
  canSendInput: () => boolean;
  doubleClickTogglesFullscreen: () => boolean;
}

/**
 * Low-latency HiDPI remote viewport renderer with pixel-accurate object-fit:contain
 * coordinate mapping, pointer-capture dragging, keyboard/wheel control, and double-click fullscreen.
 */
export class RemoteCanvasController {
  private canvas: HTMLCanvasElement;
  private ctx: CanvasRenderingContext2D | null;
  private callbacks: RemoteCanvasCallbacks;
  private decoding = false;
  private pendingFrame: UiFrameEvent | null = null;
  private lastMoveSentAt = 0;
  private resizeObserver: ResizeObserver | null = null;
  private resizeTimer: number | null = null;
  private renderedFrames = 0;
  private fpsWindowStart = performance.now();
  public currentRenderFps = 0;

  constructor(canvas: HTMLCanvasElement, callbacks: RemoteCanvasCallbacks) {
    this.canvas = canvas;
    this.ctx = canvas.getContext("2d", { alpha: false, desynchronized: true });
    this.callbacks = callbacks;
    this.attachEvents();
  }

  public pushFrame(frame: UiFrameEvent): void {
    if (this.decoding) {
      // Keep only the latest pending frame to avoid latency buildup
      this.pendingFrame = frame;
      return;
    }
    void this.decodeAndPaint(frame);
  }

  public clear(): void {
    if (!this.ctx) return;
    this.ctx.fillStyle = "#070b13";
    this.ctx.fillRect(0, 0, this.canvas.width, this.canvas.height);
  }

  private async decodeAndPaint(frame: UiFrameEvent): Promise<void> {
    this.decoding = true;
    try {
      const binary = atob(frame.jpeg_base64);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i++) {
        bytes[i] = binary.charCodeAt(i);
      }
      const blob = new Blob([bytes], { type: "image/jpeg" });
      const bitmap = await createImageBitmap(blob);

      if (this.canvas.width !== bitmap.width || this.canvas.height !== bitmap.height) {
        this.canvas.width = bitmap.width;
        this.canvas.height = bitmap.height;
      }
      this.ctx?.drawImage(bitmap, 0, 0);
      bitmap.close();

      this.renderedFrames += 1;
      const now = performance.now();
      if (now - this.fpsWindowStart >= 1000) {
        this.currentRenderFps = Math.round(
          (this.renderedFrames * 1000) / (now - this.fpsWindowStart)
        );
        this.renderedFrames = 0;
        this.fpsWindowStart = now;
      }
    } catch {
      // Ignore transient corrupt frame
    } finally {
      this.decoding = false;
      if (this.pendingFrame) {
        const next = this.pendingFrame;
        this.pendingFrame = null;
        void this.decodeAndPaint(next);
      }
    }
  }

  /**
   * Compute the exact rendered video rectangle inside the `<canvas>` when CSS
   * `object-fit: contain` is active, excluding black letterbox/pillarbox margins.
   */
  private getRenderedVideoRect(): { left: number; top: number; width: number; height: number } {
    const rect = this.canvas.getBoundingClientRect();
    const cw = this.canvas.width;
    const ch = this.canvas.height;
    if (cw <= 0 || ch <= 0 || rect.width <= 0 || rect.height <= 0) {
      return { left: rect.left, top: rect.top, width: Math.max(rect.width, 1), height: Math.max(rect.height, 1) };
    }

    const scale = Math.min(rect.width / cw, rect.height / ch);
    const drawnW = cw * scale;
    const drawnH = ch * scale;
    const left = rect.left + (rect.width - drawnW) / 2;
    const top = rect.top + (rect.height - drawnH) / 2;
    return { left, top, width: Math.max(drawnW, 1), height: Math.max(drawnH, 1) };
  }

  private normalizePointer(e: MouseEvent | PointerEvent): { x_norm: number; y_norm: number } {
    const vRect = this.getRenderedVideoRect();
    const x = (e.clientX - vRect.left) / vRect.width;
    const y = (e.clientY - vRect.top) / vRect.height;
    return {
      x_norm: Math.min(1, Math.max(0, x)),
      y_norm: Math.min(1, Math.max(0, y)),
    };
  }

  private mapButton(btn: number): MouseButton {
    if (btn === 2) return "right";
    if (btn === 1) return "middle";
    if (btn === 3) return "back";
    if (btn === 4) return "forward";
    return "left";
  }

  private attachEvents(): void {
    this.canvas.addEventListener("pointermove", (e) => {
      if (!this.callbacks.canSendInput()) return;
      const now = performance.now();
      // Cap pointer dispatch to ~120Hz (and immediately emit while dragging if >= 6ms)
      const minInterval = e.buttons !== 0 ? 6 : 8;
      if (now - this.lastMoveSentAt < minInterval) return;
      this.lastMoveSentAt = now;
      const pos = this.normalizePointer(e);
      this.callbacks.onInput({ kind: "mouse_move", ...pos });
    });

    this.canvas.addEventListener("pointerdown", (e) => {
      this.canvas.focus();
      if (!this.callbacks.canSendInput()) return;
      e.preventDefault();
      try {
        this.canvas.setPointerCapture(e.pointerId);
      } catch {
        // Ignore if capture is unsupported
      }
      const pos = this.normalizePointer(e);
      this.callbacks.onInput({
        kind: "mouse_down",
        button: this.mapButton(e.button),
        ...pos,
      });
    });

    this.canvas.addEventListener("pointerup", (e) => {
      if (this.canvas.hasPointerCapture?.(e.pointerId)) {
        try {
          this.canvas.releasePointerCapture(e.pointerId);
        } catch {
          // ignore
        }
      }
      if (!this.callbacks.canSendInput()) return;
      e.preventDefault();
      const pos = this.normalizePointer(e);
      this.callbacks.onInput({
        kind: "mouse_up",
        button: this.mapButton(e.button),
        ...pos,
      });
    });

    this.canvas.addEventListener("dblclick", (e) => {
      if (!this.callbacks.doubleClickTogglesFullscreen()) return;
      e.preventDefault();
      this.callbacks.onDoubleClickViewport();
    });

    this.canvas.addEventListener("contextmenu", (e) => {
      if (this.callbacks.canSendInput()) e.preventDefault();
    });

    this.canvas.addEventListener(
      "wheel",
      (e) => {
        if (!this.callbacks.canSendInput()) return;
        e.preventDefault();
        this.callbacks.onInput({
          kind: "mouse_wheel",
          delta_x: Math.round(-e.deltaX),
          delta_y: Math.round(-e.deltaY),
        });
      },
      { passive: false }
    );

    this.canvas.addEventListener("keydown", (e) => {
      if (!this.callbacks.canSendInput()) return;
      // Reserve Ctrl+Alt+S (bidirectional swap) and F11 (fullscreen toggle) for LocalConnect
      if ((e.ctrlKey && e.altKey && e.code === "KeyS") || e.code === "F11") return;
      e.preventDefault();
      this.callbacks.onInput({ kind: "key_down", code: e.code, key: e.key });
    });

    this.canvas.addEventListener("keyup", (e) => {
      if (!this.callbacks.canSendInput()) return;
      if ((e.ctrlKey && e.altKey && e.code === "KeyS") || e.code === "F11") return;
      e.preventDefault();
      this.callbacks.onInput({ kind: "key_up", code: e.code, key: e.key });
    });

    const parent = this.canvas.parentElement;
    if (parent && "ResizeObserver" in window) {
      this.resizeObserver = new ResizeObserver((entries) => {
        const entry = entries[0];
        if (!entry) return;
        const w = Math.round(entry.contentRect.width);
        const h = Math.round(entry.contentRect.height);
        if (w < 200 || h < 120) return;
        if (this.resizeTimer !== null) window.clearTimeout(this.resizeTimer);
        this.resizeTimer = window.setTimeout(() => {
          this.callbacks.onViewportResized(w, h, window.devicePixelRatio || 1);
        }, 250);
      });
      this.resizeObserver.observe(parent);
    }
  }

  public destroy(): void {
    this.resizeObserver?.disconnect();
    if (this.resizeTimer !== null) window.clearTimeout(this.resizeTimer);
  }
}
