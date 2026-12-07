import { Show, type Component } from "solid-js";
import type { PlayerStateDto } from "../api/types";
import { ProviderBadge } from "./ProviderBadge";

export interface PlayerBarProps {
  state: PlayerStateDto;
  error?: string | null;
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
  const hasTrack = () => Boolean(props.state.currentTrack);
  const durationMs = () => props.state.currentTrack?.durationMs ?? 0;
  const clampedPos = () => {
    const dur = durationMs();
    if (dur <= 0) return Math.max(0, props.state.positionMs);
    return Math.min(dur, Math.max(0, props.state.positionMs));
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

  return (
    <footer class="border-t border-border-subtle bg-bg-surface">
      <Show when={props.error ?? props.state.fallbackNotice}>
        {(notice) => (
          <div
            class={`border-b border-border-subtle px-4 py-1 text-center text-xs ${
              props.error
                ? "bg-rose-500/10 text-rose-300"
                : "bg-accent-sky/10 text-accent-sky"
            }`}
          >
            {notice()}
          </div>
        )}
      </Show>

      {/* Mobile mini-player (60px) */}
      <div class="flex h-[60px] items-center justify-between gap-2 px-3 lg:hidden">
        <div class="min-w-0 flex-1">
          <div class="truncate text-sm font-medium text-text-primary">
            {props.state.currentTrack?.title ?? "Ничего не воспроизводится"}
          </div>
          <div class="truncate text-xs text-text-secondary">
            {props.state.currentTrack?.artistNames ?? statusLabel()}
          </div>
        </div>
        <Show when={props.state.activeProvider}>
          {(provider) => <ProviderBadge provider={provider()} active />}
        </Show>
        <button
          type="button"
          aria-label="Предыдущий трек"
          disabled={!hasTrack()}
          onClick={() => props.onPrevious()}
          class="inline-flex min-h-11 min-w-11 items-center justify-center rounded-lg border border-border-subtle bg-bg-base px-2 text-xs text-text-secondary disabled:opacity-40"
        >
          ⏮
        </button>
        <button
          type="button"
          aria-label={props.state.status === "playing" ? "Пауза" : "Играть"}
          disabled={!hasTrack()}
          onClick={() => props.onTogglePause()}
          class="inline-flex min-h-11 min-w-11 items-center justify-center rounded-lg bg-accent-primary px-3 text-xs font-semibold text-white disabled:opacity-40"
        >
          {props.state.status === "playing" ? "Пауза" : "Играть"}
        </button>
        <button
          type="button"
          aria-label="Следующий трек"
          disabled={!hasTrack()}
          onClick={() => props.onNext()}
          class="inline-flex min-h-11 min-w-11 items-center justify-center rounded-lg border border-border-subtle bg-bg-base px-2 text-xs text-text-secondary disabled:opacity-40"
        >
          ⏭
        </button>
      </div>

      {/* Desktop player bar (80px) */}
      <div class="hidden h-20 items-center justify-between gap-6 px-5 lg:flex">
        <div class="flex min-w-0 w-72 items-center gap-3">
          <Show
            when={props.state.currentTrack?.coverUrl}
            fallback={
              <div class="flex h-12 w-12 shrink-0 items-center justify-center rounded-lg border border-border-subtle bg-bg-base font-mono text-xs text-text-secondary">
                IR
              </div>
            }
          >
            {(cover) => (
              <img
                src={cover()}
                alt={props.state.currentTrack?.title ?? "Обложка"}
                class="h-12 w-12 shrink-0 rounded-lg border border-border-subtle object-cover"
              />
            )}
          </Show>
          <div class="min-w-0 flex-1">
            <div class="truncate text-sm font-medium text-text-primary">
              {props.state.currentTrack?.title ?? "Очередь пуста"}
            </div>
            <div class="flex items-center gap-2 truncate text-xs text-text-secondary">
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
          <div class="flex items-center gap-3">
            <button
              type="button"
              disabled={!hasTrack()}
              onClick={() => props.onPrevious()}
              class="min-h-9 rounded-md px-3 text-xs text-text-secondary transition-colors hover:bg-bg-hover hover:text-text-primary disabled:opacity-40"
            >
              Назад
            </button>
            <button
              type="button"
              disabled={!hasTrack()}
              onClick={() => props.onTogglePause()}
              class="min-h-9 rounded-lg bg-accent-primary px-4 text-xs font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-40"
            >
              {props.state.status === "playing" ? "Пауза" : "Играть"}
            </button>
            <button
              type="button"
              disabled={!hasTrack()}
              onClick={() => props.onNext()}
              class="min-h-9 rounded-md px-3 text-xs text-text-secondary transition-colors hover:bg-bg-hover hover:text-text-primary disabled:opacity-40"
            >
              Далее
            </button>
          </div>
          <div class="flex w-full max-w-md items-center gap-2">
            <span class="w-10 text-right font-mono text-[11px] text-text-secondary">
              {formatTime(clampedPos())}
            </span>
            <input
              aria-label="Позиция воспроизведения"
              type="range"
              min="0"
              max={Math.max(1, durationMs())}
              step="500"
              disabled={!hasTrack() || durationMs() <= 0}
              value={clampedPos()}
              onInput={(e) => props.onSeek(Number(e.currentTarget.value))}
              class="h-1 flex-1 accent-accent-sky disabled:opacity-40"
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
            class="h-1.5 w-28 accent-accent-primary"
          />
        </div>
      </div>
    </footer>
  );
};
