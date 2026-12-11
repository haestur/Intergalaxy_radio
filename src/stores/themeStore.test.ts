import { describe, expect, it } from "vitest";
import {
  isDarkBackdropActive,
  setBackdropDimming,
  setBackdropPreset,
  setGlassStyle,
  setPowerSaving,
  setTextScaleStep,
  themeState,
} from "./themeStore";

describe("Estate themeStore", () => {
  it("applies default LIVE_AURORA with 0.25 dimming and adaptive chrome contrast", () => {
    expect(themeState.backdrop).toBe("live_aurora");
    expect(themeState.dimming).toBe(0.25);
    expect(themeState.glassStyle).toBe("liquid");
    expect(isDarkBackdropActive()).toBe(true);

    // Light gradient with low dimming -> light chrome
    setBackdropPreset("grad_light_ice");
    setBackdropDimming(0.2);
    expect(isDarkBackdropActive()).toBe(false);
    expect(document.documentElement.dataset.theme).toBe("light");

    // Dimming >= 0.35 on light gradient flips chrome back to dark-backdrop safe contrast
    setBackdropDimming(0.4);
    expect(isDarkBackdropActive()).toBe(true);
    expect(document.documentElement.dataset.theme).toBe("dark");

    // Discrete 4-step card text scale & damped compact scale
    setTextScaleStep(2);
    expect(document.documentElement.style.getPropertyValue("--card-text-scale")).toBe("1.15");
    expect(document.documentElement.style.getPropertyValue("--compact-text-scale")).toBe("1.10");

    setGlassStyle("glossy");
    expect(document.documentElement.dataset.glassStyle).toBe("glossy");

    setPowerSaving(true);
    expect(document.documentElement.dataset.powerSaving).toBe("true");

    // Restore defaults for other tests
    setPowerSaving(false);
    setGlassStyle("liquid");
    setTextScaleStep(1);
    setBackdropPreset("live_aurora");
    setBackdropDimming(0.25);
  });
});
