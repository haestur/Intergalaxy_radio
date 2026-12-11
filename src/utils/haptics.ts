/**
 * Subtle tactile feedback matching Estate Design System §8.
 * Falls back cleanly to no-op on desktop browsers or when power-saving is active.
 */
let hapticsEnabled = true;

export function setHapticsEnabled(enabled: boolean): void {
  hapticsEnabled = enabled;
}

function vibrate(pattern: number | number[]): void {
  if (!hapticsEnabled) return;
  if (typeof navigator === "undefined" || typeof navigator.vibrate !== "function") {
    return;
  }
  try {
    navigator.vibrate(pattern);
  } catch {
    // Ignore vibration permission denials on desktop/WebView.
  }
}

/** Light click for glass buttons and filter chips. */
export function hapticTap(): void {
  vibrate(8);
}

/** Crisp tick for discrete sliders and tab switches. */
export function hapticTick(): void {
  vibrate(5);
}

/** Double rising pulse for successful save/connect/sync actions. */
export function hapticSuccess(): void {
  vibrate([12, 40, 18]);
}

/** Distinct press feedback for favorite/like toggles. */
export function hapticLongPress(): void {
  vibrate(20);
}
