import { createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { setHapticsEnabled } from "../utils/haptics";

export type GlassStyle = "liquid" | "glossy" | "frosted";
export type TextScaleStep = 0 | 1 | 2 | 3;

export type BackdropPresetId =
  | "live_aurora"
  | "live_sunset"
  | "live_emerald"
  | "grad_obsidian"
  | "grad_night_ocean"
  | "grad_deep_neon"
  | "grad_light_ice"
  | "grad_warm_pearl";

export interface BackdropPreset {
  id: BackdropPresetId;
  label: string;
  kind: "live" | "gradient";
  isDark: boolean;
  colors: readonly [string, string, string];
}

export const BACKDROP_PRESETS: ReadonlyArray<BackdropPreset> = [
  {
    id: "live_aurora",
    label: "Аврора",
    kind: "live",
    isDark: true,
    colors: ["#071326", "#0EA5E9", "#6366F1"],
  },
  {
    id: "live_sunset",
    label: "Закат",
    kind: "live",
    isDark: true,
    colors: ["#1A0B2E", "#EC4899", "#F59E0B"],
  },
  {
    id: "live_emerald",
    label: "Изумруд",
    kind: "live",
    isDark: true,
    colors: ["#041C1B", "#10B981", "#38BDF8"],
  },
  {
    id: "grad_obsidian",
    label: "Обсидиан",
    kind: "gradient",
    isDark: true,
    colors: ["#090D16", "#172033", "#0F172A"],
  },
  {
    id: "grad_night_ocean",
    label: "Ночной океан",
    kind: "gradient",
    isDark: true,
    colors: ["#0B132B", "#1C2541", "#0F4C75"],
  },
  {
    id: "grad_deep_neon",
    label: "Глубокий неон",
    kind: "gradient",
    isDark: true,
    colors: ["#160B29", "#3B185F", "#1E1B4B"],
  },
  {
    id: "grad_light_ice",
    label: "Светлый лёд",
    kind: "gradient",
    isDark: false,
    colors: ["#E0F2FE", "#F1F5F9", "#E0E7FF"],
  },
  {
    id: "grad_warm_pearl",
    label: "Тёплый жемчуг",
    kind: "gradient",
    isDark: false,
    colors: ["#FEF3C7", "#FDF2F8", "#E0E7FF"],
  },
];

export const TEXT_SCALE_STEPS: ReadonlyArray<{
  step: TextScaleStep;
  label: string;
  scale: number;
}> = [
  { step: 0, label: "Компакт", scale: 0.88 },
  { step: 1, label: "Стандарт", scale: 1.0 },
  { step: 2, label: "Крупный", scale: 1.15 },
  { step: 3, label: "Максимум", scale: 1.28 },
];

export interface ThemePreferences {
  backdrop: BackdropPresetId;
  dimming: number;
  glassStyle: GlassStyle;
  textScaleStep: TextScaleStep;
  powerSaving: boolean;
}

const STORAGE_KEY = "ig_radio_estate_theme_v1";

const DEFAULT_PREFS: ThemePreferences = {
  backdrop: "live_aurora",
  dimming: 0.25,
  glassStyle: "liquid",
  textScaleStep: 1,
  powerSaving: false,
};

function loadSavedPreferences(): ThemePreferences {
  if (typeof window === "undefined" || typeof window.localStorage === "undefined") {
    return DEFAULT_PREFS;
  }
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return DEFAULT_PREFS;
    const parsed = JSON.parse(raw) as Partial<ThemePreferences>;
    const validBackdrop = BACKDROP_PRESETS.some((p) => p.id === parsed.backdrop)
      ? (parsed.backdrop as BackdropPresetId)
      : DEFAULT_PREFS.backdrop;
    const validGlass: GlassStyle =
      parsed.glassStyle === "liquid" ||
      parsed.glassStyle === "glossy" ||
      parsed.glassStyle === "frosted"
        ? parsed.glassStyle
        : DEFAULT_PREFS.glassStyle;
    const validStep: TextScaleStep =
      parsed.textScaleStep === 0 ||
      parsed.textScaleStep === 1 ||
      parsed.textScaleStep === 2 ||
      parsed.textScaleStep === 3
        ? parsed.textScaleStep
        : DEFAULT_PREFS.textScaleStep;
    const dimming =
      typeof parsed.dimming === "number" && Number.isFinite(parsed.dimming)
        ? Math.min(0.75, Math.max(0, parsed.dimming))
        : DEFAULT_PREFS.dimming;
    return {
      backdrop: validBackdrop,
      dimming,
      glassStyle: validGlass,
      textScaleStep: validStep,
      powerSaving: Boolean(parsed.powerSaving),
    };
  } catch {
    return DEFAULT_PREFS;
  }
}

const [themeState, setThemeState] = createStore<ThemePreferences>(
  loadSavedPreferences(),
);

const [isCoverScreen, setIsCoverScreen] = createSignal(
  typeof window !== "undefined" ? window.innerHeight < 480 : false,
);

export function getActiveBackdropPreset(): BackdropPreset {
  return (
    BACKDROP_PRESETS.find((p) => p.id === themeState.backdrop) ??
    BACKDROP_PRESETS[0]!
  );
}

export function isDarkBackdropActive(): boolean {
  const preset = getActiveBackdropPreset();
  return preset.kind === "live" || preset.isDark || themeState.dimming >= 0.35;
}

function persistAndSyncDom(): void {
  if (typeof document !== "undefined") {
    const root = document.documentElement;
    const dark = isDarkBackdropActive();
    root.dataset.theme = dark ? "dark" : "light";
    root.dataset.backdropDark = dark ? "true" : "false";
    root.dataset.glassStyle = themeState.glassStyle;
    root.dataset.powerSaving = themeState.powerSaving ? "true" : "false";

    const scale = TEXT_SCALE_STEPS[themeState.textScaleStep]?.scale ?? 1.0;
    const compactScale = 1 + (scale - 1) * 0.65;
    root.style.setProperty("--card-text-scale", scale.toFixed(2));
    root.style.setProperty("--compact-text-scale", compactScale.toFixed(2));
  }
  setHapticsEnabled(!themeState.powerSaving);

  if (typeof window !== "undefined" && typeof window.localStorage !== "undefined") {
    try {
      window.localStorage.setItem(STORAGE_KEY, JSON.stringify({ ...themeState }));
    } catch {
      // Ignore storage quota errors.
    }
  }
}

export function setBackdropPreset(backdrop: BackdropPresetId): void {
  setThemeState("backdrop", backdrop);
  persistAndSyncDom();
}

export function setBackdropDimming(dimming: number): void {
  const clamped = Math.min(0.75, Math.max(0, dimming));
  setThemeState("dimming", clamped);
  persistAndSyncDom();
}

export function setGlassStyle(style: GlassStyle): void {
  setThemeState("glassStyle", style);
  persistAndSyncDom();
}

export function setTextScaleStep(step: TextScaleStep): void {
  setThemeState("textScaleStep", step);
  persistAndSyncDom();
}

export function setPowerSaving(enabled: boolean): void {
  setThemeState("powerSaving", enabled);
  if (enabled && typeof document !== "undefined") {
    document.documentElement.style.setProperty("--tilt-x", "0");
    document.documentElement.style.setProperty("--tilt-y", "0");
  }
  persistAndSyncDom();
}

/**
 * Initializes DOM theme attributes, Cover Screen (<480px height) detector,
 * and zero-rerender tilt driver (deviceorientation on mobile, subtle pointer parallax on desktop).
 */
export function initThemeEnvironment(): () => void {
  persistAndSyncDom();
  if (typeof window === "undefined" || typeof document === "undefined") {
    return () => {};
  }

  let smoothX = 0;
  let smoothY = 0;
  const ALPHA = 0.14;
  const DEADZONE = 0.003;

  const applyTilt = (rawX: number, rawY: number) => {
    if (themeState.powerSaving || document.hidden) return;
    const targetX = Math.max(-1, Math.min(1, rawX));
    const targetY = Math.max(-1, Math.min(1, rawY));
    const nextX = smoothX + (targetX - smoothX) * ALPHA;
    const nextY = smoothY + (targetY - smoothY) * ALPHA;
    if (
      Math.abs(nextX - smoothX) < DEADZONE &&
      Math.abs(nextY - smoothY) < DEADZONE
    ) {
      return;
    }
    smoothX = nextX;
    smoothY = nextY;
    const rootStyle = document.documentElement.style;
    rootStyle.setProperty("--tilt-x", smoothX.toFixed(3));
    rootStyle.setProperty("--tilt-y", smoothY.toFixed(3));
  };

  const onResize = () => {
    setIsCoverScreen(window.innerHeight < 480);
  };

  const onOrientation = (ev: DeviceOrientationEvent) => {
    if (ev.gamma == null || ev.beta == null) return;
    applyTilt(ev.gamma / 35, (ev.beta - 45) / 35);
  };

  const onPointerMove = (ev: PointerEvent) => {
    if (ev.pointerType !== "mouse") return;
    const nx = (ev.clientX / Math.max(1, window.innerWidth)) * 2 - 1;
    const ny = (ev.clientY / Math.max(1, window.innerHeight)) * 2 - 1;
    applyTilt(nx * 0.45, ny * 0.45);
  };

  window.addEventListener("resize", onResize, { passive: true });
  window.addEventListener("deviceorientation", onOrientation, { passive: true });
  window.addEventListener("pointermove", onPointerMove, { passive: true });

  return () => {
    window.removeEventListener("resize", onResize);
    window.removeEventListener("deviceorientation", onOrientation);
    window.removeEventListener("pointermove", onPointerMove);
  };
}

export { themeState, isCoverScreen };
