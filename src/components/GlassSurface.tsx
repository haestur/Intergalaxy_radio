import { createSignal, type JSX, type ParentComponent } from "solid-js";
import { themeState, type GlassStyle } from "../stores/themeStore";

export interface GlassSurfaceProps {
  /** Overrides global glass style when set. */
  variant?: GlassStyle;
  /** Lightweight mode for search bars, filter chips, and micro-panels (0 heavy blur). */
  lightweight?: boolean;
  /** Stronger opaque glass for floating docks, drawers, and modals. */
  strong?: boolean;
  /** Enables viscous press ripple in liquid mode (only listens to Press/Release, never Move). */
  interactive?: boolean;
  class?: string;
  style?: JSX.CSSProperties;
}

export const GlassSurface: ParentComponent<GlassSurfaceProps> = (props) => {
  const [pressed, setPressed] = createSignal(false);
  let surfaceRef: HTMLDivElement | undefined;

  const activeStyle = () => props.variant ?? themeState.glassStyle;

  const surfaceClass = () => {
    const base = ["glass-surface"];
    if (props.strong) {
      base.push("glass-surface-strong");
    }
    if (props.lightweight || themeState.powerSaving) {
      base.push("glass-lightweight");
    } else {
      const style = activeStyle();
      if (style === "liquid") base.push("glass-liquid");
      else if (style === "glossy") base.push("glass-glossy");
      else base.push("glass-frosted");
    }
    if (pressed() && props.interactive) {
      base.push("glass-pressed");
    }
    if (props.class) {
      base.push(props.class);
    }
    return base.join(" ");
  };

  const handlePointerDown = (ev: PointerEvent) => {
    if (!props.interactive || props.lightweight || themeState.powerSaving) return;
    if (surfaceRef) {
      const rect = surfaceRef.getBoundingClientRect();
      const x = ((ev.clientX - rect.left) / Math.max(1, rect.width)) * 100;
      const y = ((ev.clientY - rect.top) / Math.max(1, rect.height)) * 100;
      surfaceRef.style.setProperty("--press-x", `${x.toFixed(1)}%`);
      surfaceRef.style.setProperty("--press-y", `${y.toFixed(1)}%`);
    }
    setPressed(true);
  };

  const handlePointerUp = () => {
    if (pressed()) {
      setPressed(false);
    }
  };

  return (
    <div
      ref={surfaceRef}
      class={surfaceClass()}
      style={props.style}
      onPointerDown={handlePointerDown}
      onPointerUp={handlePointerUp}
      onPointerCancel={handlePointerUp}
      onPointerLeave={handlePointerUp}
    >
      {props.children}
    </div>
  );
};
