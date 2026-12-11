import { createEffect, onCleanup, Show, type Component } from "solid-js";
import { getActiveBackdropPreset, themeState } from "../stores/themeStore";

function hexToRgb(hex: string): [number, number, number] {
  const clean = hex.replace("#", "");
  const num = Number.parseInt(clean, 16);
  return [(num >> 16) & 255, (num >> 8) & 255, num & 255];
}

function clamp01(v: number): number {
  return v < 0 ? 0 : v > 1 ? 1 : v;
}

/**
 * Renders the Estate Design System live-waves shader (§4.3 LIVE_WAVES_AGSL)
 * on a low-res GPU-scaled canvas throttled to ~30 FPS, or a clean CSS gradient
 * for static presets and power-saving mode.
 */
export const LiveBackdrop: Component = () => {
  let canvasRef: HTMLCanvasElement | undefined;

  const preset = () => getActiveBackdropPreset();
  const useLiveCanvas = () =>
    preset().kind === "live" && !themeState.powerSaving;

  createEffect(() => {
    const activePreset = preset();
    const shouldAnimate = useLiveCanvas();
    const canvas = canvasRef;
    if (!shouldAnimate || !canvas) return;

    const ctx = canvas.getContext("2d", { alpha: false });
    if (!ctx) return;

    // Low internal pixel grid upscaled with GPU bilinear filtering = smooth waves at <1% CPU.
    const W = 72;
    const H = 72;
    canvas.width = W;
    canvas.height = H;
    const img = ctx.createImageData(W, H);
    const data = img.data;

    const colA = hexToRgb(activePreset.colors[0]);
    const colB = hexToRgb(activePreset.colors[1]);
    const colC = hexToRgb(activePreset.colors[2]);

    let rafId = 0;
    let lastFrameMs = 0;
    const startMs = performance.now();

    const draw = (now: number) => {
      rafId = window.requestAnimationFrame(draw);
      if (document.hidden) return;
      // ~30 FPS shader clock (33ms min interval, matching design.md §4.1)
      if (now - lastFrameMs < 33) return;
      lastFrameMs = now;

      const t = ((now - startMs) / 1000) * 0.32;
      const rootStyle = document.documentElement.style;
      const tiltX = Number.parseFloat(rootStyle.getPropertyValue("--tilt-x") || "0") || 0;
      const tiltY = Number.parseFloat(rootStyle.getPropertyValue("--tilt-y") || "0") || 0;

      let ptr = 0;
      for (let y = 0; y < H; y++) {
        const py = (y / (H - 1)) * 2 - 1 + tiltY * 0.12;
        for (let x = 0; x < W; x++) {
          const px = (x / (W - 1)) * 2 - 1 + tiltX * 0.12;

          const w1 = Math.sin(px * 1.9 + t + py * 1.1);
          const w2 = Math.cos(py * 2.1 - t * 0.8 + px * 0.9);

          const blend1 = clamp01((w1 * 0.6 + w2 * 0.4) * 0.5 + 0.5) * 0.76;
          const blend2 = clamp01((w1 - w2) * 0.35 + 0.5) * 0.52;
          const vignette = Math.min(1, Math.max(0.68, 1.15 - (px * px + py * py) * 0.24));

          const r1 = colA[0] + (colB[0] - colA[0]) * blend1;
          const g1 = colA[1] + (colB[1] - colA[1]) * blend1;
          const b1 = colA[2] + (colB[2] - colA[2]) * blend1;

          data[ptr++] = Math.min(255, Math.round((r1 + (colC[0] - r1) * blend2) * vignette));
          data[ptr++] = Math.min(255, Math.round((g1 + (colC[1] - g1) * blend2) * vignette));
          data[ptr++] = Math.min(255, Math.round((b1 + (colC[2] - b1) * blend2) * vignette));
          data[ptr++] = 255;
        }
      }

      ctx.putImageData(img, 0, 0);
    };

    rafId = window.requestAnimationFrame(draw);
    onCleanup(() => {
      window.cancelAnimationFrame(rafId);
    });
  });

  const staticGradientStyle = () => {
    const [a, b, c] = preset().colors;
    return {
      background: `radial-gradient(120% 95% at 18% 12%, ${b}55 0%, transparent 62%), radial-gradient(110% 85% at 86% 88%, ${c}50 0%, transparent 60%), linear-gradient(145deg, ${a} 0%, ${b} 52%, ${c} 100%)`,
    };
  };

  return (
    <div
      aria-hidden="true"
      class="pointer-events-none fixed inset-0 z-0 overflow-hidden"
    >
      <Show
        when={useLiveCanvas()}
        fallback={
          <div class="h-full w-full transition-colors duration-300" style={staticGradientStyle()} />
        }
      >
        <canvas
          ref={canvasRef}
          class="h-full w-full object-cover"
          style={{ "image-rendering": "auto" }}
        />
      </Show>

      {/* Configurable dimming veil (default 0.25) */}
      <div
        class="absolute inset-0 transition-opacity duration-200"
        style={{
          "background-color": `rgba(5, 8, 18, ${themeState.dimming.toFixed(2)})`,
        }}
      />
    </div>
  );
};
