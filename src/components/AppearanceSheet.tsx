import { For, Show, type Component } from "solid-js";
import {
  BACKDROP_PRESETS,
  setBackdropDimming,
  setBackdropPreset,
  setGlassStyle,
  setPowerSaving,
  setTextScaleStep,
  TEXT_SCALE_STEPS,
  themeState,
  type GlassStyle,
  type TextScaleStep,
} from "../stores/themeStore";
import { hapticTap, hapticTick } from "../utils/haptics";
import { GlassSurface } from "./GlassSurface";

export interface AppearanceSheetProps {
  open: boolean;
  onClose: () => void;
}

const GLASS_STYLES: ReadonlyArray<{
  id: GlassStyle;
  label: string;
  desc: string;
}> = [
  { id: "liquid", label: "Жидкое", desc: "Линзовая кромка и хроматика" },
  { id: "glossy", label: "Глянец", desc: "Блики от наклона и курсора" },
  { id: "frosted", label: "Матовое", desc: "Мягкое зерно и дымка" },
];

export const AppearanceSheet: Component<AppearanceSheetProps> = (props) => {
  return (
    <Show when={props.open}>
      <div
        role="dialog"
        aria-modal="true"
        aria-label="Настройки внешнего вида"
        class="fixed inset-0 z-50 flex items-end justify-center bg-black/50 p-3 backdrop-blur-sm sm:items-center sm:p-6"
        onClick={(e) => {
          if (e.target === e.currentTarget) {
            props.onClose();
          }
        }}
      >
        <GlassSurface
          strong
          class="estate-enter w-full max-w-lg rounded-[26px] p-5 text-text-primary"
        >
          <div class="flex items-center justify-between gap-3 border-b border-border-subtle pb-3.5">
            <div>
              <h2 class="estate-heading text-lg font-semibold">
                Оформление Liquid & Glass
              </h2>
              <p class="text-xs text-text-secondary">
                Фоны, материал стекла, масштаб карточек и энергосбережение
              </p>
            </div>
            <button
              type="button"
              onClick={() => {
                hapticTap();
                props.onClose();
              }}
              class="inline-flex min-h-10 min-w-10 items-center justify-center rounded-[14px] border border-border-subtle bg-bg-surface/60 text-sm text-text-secondary transition-colors hover:bg-bg-hover hover:text-text-primary"
              aria-label="Закрыть настройки внешнего вида"
            >
              ✕
            </button>
          </div>

          <div class="mt-4 flex max-h-[70dvh] flex-col gap-5 overflow-y-auto pr-1">
            {/* 1. Backdrop Presets */}
            <div class="flex flex-col gap-2">
              <div class="text-xs font-semibold uppercase tracking-wider text-text-secondary">
                Фон (3 живые волны + 5 градиентов)
              </div>
              <div class="grid grid-cols-2 gap-2 sm:grid-cols-4">
                <For each={BACKDROP_PRESETS}>
                  {(preset) => {
                    const isSelected = () => themeState.backdrop === preset.id;
                    return (
                      <button
                        type="button"
                        onClick={() => {
                          hapticTap();
                          setBackdropPreset(preset.id);
                        }}
                        class={`group relative flex min-h-16 flex-col justify-between overflow-hidden rounded-[18px] border p-2.5 text-left transition-all ${
                          isSelected()
                            ? "border-accent-sky ring-2 ring-accent-sky/50"
                            : "border-border-subtle hover:border-white/30"
                        }`}
                        style={{
                          background: `linear-gradient(135deg, ${preset.colors[0]} 0%, ${preset.colors[1]} 55%, ${preset.colors[2]} 100%)`,
                        }}
                      >
                        <span
                          class={`inline-flex w-fit rounded-[8px] px-1.5 py-0.5 font-mono text-[9px] font-semibold uppercase ${
                            preset.isDark
                              ? "bg-black/35 text-white/90"
                              : "bg-white/75 text-slate-900"
                          }`}
                        >
                          {preset.kind === "live" ? "LIVE" : preset.isDark ? "DARK" : "LIGHT"}
                        </span>
                        <span
                          class={`text-xs font-semibold ${
                            preset.isDark ? "text-white drop-shadow-sm" : "text-slate-900"
                          }`}
                        >
                          {preset.label}
                        </span>
                      </button>
                    );
                  }}
                </For>
              </div>
            </div>

            {/* 2. Backdrop Dimming */}
            <div class="flex flex-col gap-2">
              <div class="flex items-center justify-between text-xs">
                <span class="font-semibold uppercase tracking-wider text-text-secondary">
                  Затемнение фона
                </span>
                <span class="font-mono text-text-primary">
                  {Math.round(themeState.dimming * 100)}%
                </span>
              </div>
              <input
                aria-label="Затемнение фона"
                type="range"
                min="0"
                max="0.7"
                step="0.05"
                value={themeState.dimming}
                onInput={(e) => {
                  setBackdropDimming(Number(e.currentTarget.value));
                }}
                class="estate-slider h-1.5 w-full"
              />
            </div>

            {/* 3. Glass Style */}
            <div class="flex flex-col gap-2">
              <div class="text-xs font-semibold uppercase tracking-wider text-text-secondary">
                Стиль стекла
              </div>
              <div class="grid grid-cols-3 gap-2">
                <For each={GLASS_STYLES}>
                  {(style) => {
                    const active = () => themeState.glassStyle === style.id;
                    return (
                      <button
                        type="button"
                        onClick={() => {
                          hapticTap();
                          setGlassStyle(style.id);
                        }}
                        class={`flex min-h-14 flex-col justify-center rounded-[16px] border px-3 py-2 text-left transition-all ${
                          active()
                            ? "glass-chip-active"
                            : "border-border-subtle bg-bg-surface/50 text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                        }`}
                      >
                        <span class="text-xs font-semibold">{style.label}</span>
                        <span class="mt-0.5 text-[10px] opacity-80">{style.desc}</span>
                      </button>
                    );
                  }}
                </For>
              </div>
            </div>

            {/* 4. Discrete 4-step Card Text Scale (§3.2) */}
            <div class="flex flex-col gap-2">
              <div class="flex items-center justify-between text-xs">
                <span class="font-semibold uppercase tracking-wider text-text-secondary">
                  Масштаб текста карточек
                </span>
                <span class="font-mono text-text-primary">
                  {TEXT_SCALE_STEPS[themeState.textScaleStep]?.label} (
                  {TEXT_SCALE_STEPS[themeState.textScaleStep]?.scale.toFixed(2)}×)
                </span>
              </div>
              <input
                aria-label="Масштаб текста карточек"
                type="range"
                min="0"
                max="3"
                step="1"
                value={themeState.textScaleStep}
                onInput={(e) => {
                  hapticTick();
                  setTextScaleStep(Number(e.currentTarget.value) as TextScaleStep);
                }}
                class="estate-slider h-1.5 w-full"
              />
              <div class="flex justify-between font-mono text-[10px] text-text-secondary">
                <For each={TEXT_SCALE_STEPS}>
                  {(item) => <span>{item.label}</span>}
                </For>
              </div>
            </div>

            {/* 5. Power Saving (§10) */}
            <label class="flex cursor-pointer items-center justify-between gap-3 rounded-[18px] border border-border-subtle bg-bg-surface/45 px-3.5 py-3">
              <div>
                <div class="text-sm font-medium text-text-primary">
                  Энергосбережение
                </div>
                <div class="text-xs text-text-secondary">
                  Отключает живые волны, гироскоп и размытие стекла
                </div>
              </div>
              <input
                type="checkbox"
                checked={themeState.powerSaving}
                onChange={(e) => {
                  hapticTap();
                  setPowerSaving(e.currentTarget.checked);
                }}
                class="h-5 w-5 accent-sky-400"
              />
            </label>
          </div>
        </GlassSurface>
      </div>
    </Show>
  );
};
