import { createSignal, For, Show, type Component } from "solid-js";
import type { PlayerStateDto, ProviderId } from "../api/types";
import { hapticTap } from "../utils/haptics";
import { GlassSurface } from "./GlassSurface";
import { ProviderBadge } from "./ProviderBadge";

export interface PlayerBarProps {
  state: PlayerStateDto;
  error?: string | null;
  ytNeedsInteraction?: boolean;
  onUnblockYt?: () => void;
  onSelectSource?: (trackId: string, provider: ProviderId) => void;
  onTogglePause: () => void;
  onPrevious: () => void;
  onNext: () => void;
  onSeek: (positionMs: number) => void;
  onVolumeChange: (volume: number) => void;
}

function formatTime(ms: number): string {
  const safeSeconds = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(safeSeconds / 60);
  const seconds = safeSeconds % 60;
  return `${minutes}:${seconds.toString().padStart(2, "0")}`;
}

export const PlayerBar: Component<PlayerBarProps> = (props) => {
  const [draggingSeekMs, setDraggingSeekMs] = createSignal<number | null>(null);
  const [isPointerDragging, setIsPointerDragging] = createSignal(false);
  const [expandedMobile, setExpandedMobile] = createSignal(false);

  const hasTrack = () => Boolean(props.state.currentTrack);
  const durationMs = () => props.state.currentTrack?.durationMs ?? 0;

  const displayedPos = () => {
    const drag = draggingSeekMs();
    const raw = drag !== null ? drag : props.state.positionMs;
    const dur = durationMs();
    if (dur <= 0) return Math.max(0, raw);
    return Math.min(dur, Math.max(0, raw));
  };

  const progressPct = () => {
    const dur = durationMs();
    if (dur <= 0) return 0;
    return Math.min(100, Math.max(0, (displayedPos() / dur) * 100));
  };

  const statusLabel = () => {
    switch (props.state.status) {
      case "playing":
        return "Воспроизведение";
      case "paused":
        return "Пауза";
      case "buffering":
        return "Буферизация";
      default:
        return "Остановлено";
    }
  };

  const handleSeekInput = (value: number) => {
    if (isPointerDragging()) {
      setDraggingSeekMs(value);
    } else {
      setDraggingSeekMs(null);
      props.onSeek(value);
    }
  };

  const handleSeekCommit = (value: number) => {
    setIsPointerDragging(false);
    setDraggingSeekMs(null);
    props.onSeek(value);
  };

  return (
    <footer class="relative z-20 px-2 pb-1.5 pt-1 lg:px-3 lg:pb-3 lg:pt-0">
      <GlassSurface strong class="rounded-[22px]">
        {/* Thin progress hairline on mobile mini-player */}
        <div class="h-0.5 w-full bg-white/10 lg:hidden">
          <div
            class="h-full bg-gradient-to-r from-sky-400 to-indigo-400 transition-[width] duration-300"
            style={{ width: `${progressPct().toFixed(1)}%` }}
          />
        </div>

        {/* Notice / Error / YouTube Autoplay Unblock Strip */}
        <Show when={props.error ?? props.state.fallbackNotice}>
          {(notice) => (
            <div
              class={`flex flex-wrap items-center justify-center gap-2 border-b border-border-subtle px-4 py-1.5 text-center text-xs ${
                props.error
                  ? "bg-rose-500/15 text-rose-200"
                  : "bg-accent-sky/15 text-accent-sky"
              }`}
            >
              <span>{notice()}</span>
              <Show when={props.ytNeedsInteraction && props.onUnblockYt}>
                <button
                  type="button"
                  onClick={() => {
                    hapticTap();
                    props.onUnblockYt?.();
                  }}
                  class="rounded-[10px] border border-accent-sky/60 bg-accent-sky/25 px-2.5 py-0.5 text-[11px] font-semibold text-white hover:bg-accent-sky/35"
                >
                  Разблокировать звук
                </button>
              </Show>
            </div>
          )}
        </Show>

        {/* Mobile mini-player (60px+) */}
        <div class="flex min-h-[60px] items-center justify-between gap-2 px-3 py-1.5 lg:hidden">
          <button
            type="button"
            onClick={() => {
              if (hasTrack()) {
                hapticTap();
                setExpandedMobile(true);
              }
            }}
            class="flex min-w-0 flex-1 items-center gap-2.5 text-left"
          >
            <Show
              when={props.state.currentTrack?.coverUrl}
              fallback={
                <div class="brand-ring flex h-10 w-10 shrink-0 items-center justify-center rounded-[12px] bg-gradient-to-br from-sky-500/30 to-indigo-500/30 font-mono text-[11px] font-semibold text-text-primary">
                  IR
                </div>
              }
            >
              {(cover) => (
                <img
                  src={cover()}
                  alt={props.state.currentTrack?.title ?? "Обложка"}
                  class="h-10 w-10 shrink-0 rounded-[12px] border border-white/20 object-cover"
                />
              )}
            </Show>
            <div class="min-w-0 flex-1">
              <div class="truncate text-sm font-medium text-text-primary">
                {props.state.currentTrack?.title ?? "Ничего не воспроизводится"}
              </div>
              <div class="flex items-center gap-1.5 truncate text-xs text-text-secondary">
                <span class="truncate">
                  {props.state.currentTrack?.artistNames ?? statusLabel()}
                </span>
                <Show when={props.state.activeProvider}>
                  {(provider) => <ProviderBadge provider={provider()} active />}
                </Show>
              </div>
            </div>
          </button>

          <button
            type="button"
            aria-label="Предыдущий трек"
            disabled={!hasTrack()}
            onClick={() => {
              hapticTap();
              props.onPrevious();
            }}
            class="inline-flex min-h-11 min-w-11 items-center justify-center rounded-[14px] border border-border-subtle bg-bg-surface/60 px-2 text-xs text-text-primary disabled:opacity-40"
          >
            ⏮
          </button>
          <button
            type="button"
            aria-label={props.state.status === "playing" ? "Пауза" : "Играть"}
            disabled={!hasTrack()}
            onClick={() => {
              hapticTap();
              props.onTogglePause();
            }}
            class="glass-fab inline-flex min-h-11 min-w-11 items-center justify-center rounded-[16px] px-3.5 text-xs font-semibold disabled:opacity-40"
          >
            {props.state.status === "playing" ? "Пауза" : "Играть"}
          </button>
          <button
            type="button"
            aria-label="Следующий трек"
            disabled={!hasTrack()}
            onClick={() => {
              hapticTap();
              props.onNext();
            }}
            class="inline-flex min-h-11 min-w-11 items-center justify-center rounded-[14px] border border-border-subtle bg-bg-surface/60 px-2 text-xs text-text-primary disabled:opacity-40"
          >
            ⏭
          </button>
        </div>

        {/* Desktop floating glass player dock (80px) */}
        <div class="hidden h-20 items-center justify-between gap-6 px-5 lg:flex">
          <div class="flex w-72 min-w-0 items-center gap-3">
            <Show
              when={props.state.currentTrack?.coverUrl}
              fallback={
                <div class="brand-ring flex h-12 w-12 shrink-0 items-center justify-center rounded-[14px] bg-gradient-to-br from-sky-500/30 to-indigo-500/30 font-mono text-xs font-semibold text-text-primary">
                  IR
                </div>
              }
            >
              {(cover) => (
                <img
                  src={cover()}
                  alt={props.state.currentTrack?.title ?? "Обложка"}
                  class="h-12 w-12 shrink-0 rounded-[14px] border border-white/20 object-cover shadow-md"
                />
              )}
            </Show>
            <div class="min-w-0 flex-1">
              <div class="truncate text-sm font-semibold text-text-primary">
                {props.state.currentTrack?.title ?? "Очередь пуста"}
              </div>
              <div class="mt-0.5 flex items-center gap-2 truncate text-xs text-text-secondary">
                <span class="truncate">
                  {props.state.currentTrack?.artistNames ?? statusLabel()}
                </span>
                <Show when={props.state.activeProvider}>
                  {(provider) => <ProviderBadge provider={provider()} active />}
                </Show>
              </div>
            </div>
          </div>

          <div class="flex flex-1 flex-col items-center gap-1.5">
            <div class="flex items-center gap-2.5">
              <button
                type="button"
                disabled={!hasTrack()}
                onClick={() => {
                  hapticTap();
                  props.onPrevious();
                }}
                class="min-h-9 rounded-[12px] px-3 text-xs font-medium text-text-secondary transition-colors hover:bg-bg-hover/70 hover:text-text-primary disabled:opacity-40"
              >
                Назад
              </button>
              <button
                type="button"
                disabled={!hasTrack()}
                onClick={() => {
                  hapticTap();
                  props.onTogglePause();
                }}
                class="glass-fab min-h-10 rounded-[16px] px-5 text-xs font-semibold transition-all disabled:opacity-40"
              >
                {props.state.status === "playing" ? "Пауза" : "Играть"}
              </button>
              <button
                type="button"
                disabled={!hasTrack()}
                onClick={() => {
                  hapticTap();
                  props.onNext();
                }}
                class="min-h-9 rounded-[12px] px-3 text-xs font-medium text-text-secondary transition-colors hover:bg-bg-hover/70 hover:text-text-primary disabled:opacity-40"
              >
                Далее
              </button>
            </div>
            <div class="flex w-full max-w-md items-center gap-2.5">
              <span class="w-10 text-right font-mono text-[11px] text-text-secondary">
                {formatTime(displayedPos())}
              </span>
              <input
                aria-label="Позиция воспроизведения"
                type="range"
                min="0"
                max={Math.max(1, durationMs())}
                step="500"
                disabled={!hasTrack() || durationMs() <= 0}
                value={displayedPos()}
                onPointerDown={() => setIsPointerDragging(true)}
                onInput={(e) => handleSeekInput(Number(e.currentTarget.value))}
                onChange={(e) => handleSeekCommit(Number(e.currentTarget.value))}
                class="estate-slider h-1.5 flex-1 disabled:opacity-40"
              />
              <span class="w-10 font-mono text-[11px] text-text-secondary">
                {formatTime(durationMs())}
              </span>
            </div>
          </div>

          <div class="flex w-52 items-center justify-end gap-2.5">
            <span class="font-mono text-xs text-text-secondary">
              {Math.round(props.state.volume * 100)}%
            </span>
            <input
              aria-label="Громкость"
              type="range"
              min="0"
              max="1"
              step="0.01"
              value={props.state.volume}
              onInput={(e) => props.onVolumeChange(Number(e.currentTarget.value))}
              class="estate-slider h-1.5 w-28"
            />
          </div>
        </div>
      </GlassSurface>

      {/* Expandable Mobile Now Playing Glass Sheet */}
      <Show when={expandedMobile() && props.state.currentTrack}>
        {(track) => (
          <div
            role="dialog"
            aria-modal="true"
            aria-label="Сейчас играет"
            class="fixed inset-0 z-50 flex items-end bg-black/55 p-3 backdrop-blur-md lg:hidden"
            onClick={(e) => {
              if (e.target === e.currentTarget) {
                setExpandedMobile(false);
              }
            }}
          >
            <GlassSurface
              strong
              class="estate-enter flex w-full flex-col gap-4 rounded-[26px] p-5 text-text-primary"
            >
              <div class="flex items-center justify-between">
                <span class="font-mono text-[11px] uppercase tracking-widest text-text-secondary">
                  {statusLabel()}
                </span>
                <button
                  type="button"
                  onClick={() => setExpandedMobile(false)}
                  class="inline-flex min-h-10 min-w-10 items-center justify-center rounded-[14px] border border-border-subtle bg-bg-surface/60 text-sm text-text-secondary"
                >
                  ✕
                </button>
              </div>

              <div class="flex items-center gap-4">
                <Show
                  when={track().coverUrl}
                  fallback={
                    <div class="brand-ring flex h-20 w-20 shrink-0 items-center justify-center rounded-[20px] bg-gradient-to-br from-sky-500/35 to-indigo-600/35 font-mono text-lg font-bold text-white">
                      IR
                    </div>
                  }
                >
                  {(cover) => (
                    <img
                      src={cover()}
                      alt={track().title}
                      class="h-20 w-20 shrink-0 rounded-[20px] border border-white/25 object-cover shadow-lg"
                    />
                  )}
                </Show>
                <div class="min-w-0 flex-1">
                  <div class="estate-heading text-lg font-semibold text-text-primary">
                    {track().title}
                  </div>
                  <div class="mt-1 truncate text-sm text-text-secondary">
                    {track().artistNames}
                  </div>
                  <div class="mt-2 flex flex-wrap gap-1.5">
                    <For each={track().sources}>
                      {(src) => (
                        <ProviderBadge
                          provider={src.provider}
                          available={src.isAvailable}
                          active={props.state.activeProvider === src.provider}
                          onSelect={(p) => props.onSelectSource?.(track().id, p)}
                        />
                      )}
                    </For>
                  </div>
                </div>
              </div>

              <div class="flex flex-col gap-1.5">
                <input
                  aria-label="Перемотка трека"
                  type="range"
                  min="0"
                  max={Math.max(1, durationMs())}
                  step="500"
                  disabled={durationMs() <= 0}
                  value={displayedPos()}
                  onPointerDown={() => setIsPointerDragging(true)}
                  onInput={(e) => handleSeekInput(Number(e.currentTarget.value))}
                  onChange={(e) => handleSeekCommit(Number(e.currentTarget.value))}
                  class="estate-slider h-2 w-full"
                />
                <div class="flex justify-between font-mono text-xs text-text-secondary">
                  <span>{formatTime(displayedPos())}</span>
                  <span>{formatTime(durationMs())}</span>
                </div>
              </div>

              <div class="flex items-center justify-center gap-4">
                <button
                  type="button"
                  onClick={() => {
                    hapticTap();
                    props.onPrevious();
                  }}
                  class="inline-flex min-h-12 min-w-12 items-center justify-center rounded-[18px] border border-border-subtle bg-bg-surface/60 text-base"
                >
                  ⏮
                </button>
                <button
                  type="button"
                  onClick={() => {
                    hapticTap();
                    props.onTogglePause();
                  }}
                  class="glass-fab inline-flex min-h-14 min-w-28 items-center justify-center rounded-[22px] px-6 text-sm font-semibold"
                >
                  {props.state.status === "playing" ? "Пауза" : "Играть"}
                </button>
                <button
                  type="button"
                  onClick={() => {
                    hapticTap();
                    props.onNext();
                  }}
                  class="inline-flex min-h-12 min-w-12 items-center justify-center rounded-[18px] border border-border-subtle bg-bg-surface/60 text-base"
                >
                  ⏭
                </button>
              </div>
            </GlassSurface>
          </div>
        )}
      </Show>
    </footer>
  );
};
