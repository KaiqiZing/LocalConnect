import type { InputEvent, MouseButton, UiFrameEvent } from "../types";

export interface RemoteCanvasCallbacks {
  onInput: (ev: InputEvent) => void;
  onViewportResized: (width: number, height: number, dpr: number) => void;
  canSendInput: () => boolean;
}

/**
 * Low-latency HiDPI remote viewport renderer with normalized bidirectional input capture.
 * Caps queued frame decodes to 1 in-flight frame so viewer GPU/VRAM stays strictly minimal.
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
      // Drop older queued frame (keep latest) to maintain zero-lag LAN responsiveness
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

  private normalizePointer(e: MouseEvent): { x_norm: number; y_norm: number } {
    const rect = this.canvas.getBoundingClientRect();
    const x = (e.clientX - rect.left) / Math.max(rect.width, 1);
    const y = (e.clientY - rect.top) / Math.max(rect.height, 1);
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
    this.canvas.addEventListener("mousemove", (e) => {
      if (!this.callbacks.canSendInput()) return;
      const now = performance.now();
      // Cap pointer dispatch to ~120Hz so LAN control packets stay crisp without flooding
      if (now - this.lastMoveSentAt < 8) return;
      this.lastMoveSentAt = now;
      const pos = this.normalizePointer(e);
      this.callbacks.onInput({ kind: "mouse_move", ...pos });
    });

    this.canvas.addEventListener("mousedown", (e) => {
      this.canvas.focus();
      if (!this.callbacks.canSendInput()) return;
      e.preventDefault();
      const pos = this.normalizePointer(e);
      this.callbacks.onInput({
        kind: "mouse_down",
        button: this.mapButton(e.button),
        ...pos,
      });
    });

    this.canvas.addEventListener("mouseup", (e) => {
      if (!this.callbacks.canSendInput()) return;
      e.preventDefault();
      const pos = this.normalizePointer(e);
      this.callbacks.onInput({
        kind: "mouse_up",
        button: this.mapButton(e.button),
        ...pos,
      });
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
      // Reserve Ctrl+Alt+S for instant bidirectional control swap
      if (e.ctrlKey && e.altKey && e.code === "KeyS") return;
      e.preventDefault();
      this.callbacks.onInput({ kind: "key_down", code: e.code, key: e.key });
    });

    this.canvas.addEventListener("keyup", (e) => {
      if (!this.callbacks.canSendInput()) return;
      if (e.ctrlKey && e.altKey && e.code === "KeyS") return;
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
