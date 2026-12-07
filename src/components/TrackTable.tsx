import { For, Show, type Component } from "solid-js";
import type { CanonicalTrack, ProviderId } from "../api/types";
import { ProviderBadge } from "./ProviderBadge";

export interface TrackTableProps {
  tracks: CanonicalTrack[];
  activeTrackId: string | null;
  activeProvider: ProviderId | null;
  onPlayTrack: (track: CanonicalTrack) => void;
  onSelectSource?: (trackId: string, provider: ProviderId) => void;
}

function formatDuration(durationMs: number): string {
  const totalSeconds = Math.floor(durationMs / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${seconds.toString().padStart(2, "0")}`;
}

export const TrackTable: Component<TrackTableProps> = (props) => {
  return (
    <div class="overflow-hidden rounded-xl border border-border-subtle bg-bg-surface">
      <div class="hidden md:grid md:grid-cols-[1fr_180px_72px] border-b border-border-subtle px-4 py-2.5 text-xs font-medium uppercase tracking-wider text-text-secondary">
        <span>Трек / Артист</span>
        <span>Источники</span>
        <span class="text-right">Время</span>
      </div>

      <Show
        when={props.tracks.length > 0}
        fallback={
          <div class="px-4 py-10 text-center text-sm text-text-secondary">
            Треки не найдены. Подключите сервисы или выполните поиск.
          </div>
        }
      >
        <div class="divide-y divide-border-subtle">
          <For each={props.tracks}>
            {(track) => {
              const isCurrent = () => props.activeTrackId === track.id;
              return (
                <div
                  class={`grid grid-cols-1 gap-2 px-4 py-2.5 transition-colors md:grid-cols-[1fr_180px_72px] md:items-center ${
                    isCurrent() ? "bg-accent-primary/10" : "hover:bg-bg-hover"
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => props.onPlayTrack(track)}
                    class="flex min-h-11 min-w-0 flex-col justify-center text-left"
                  >
                    <span
                      class={`truncate text-sm font-medium ${
                        isCurrent() ? "text-accent-sky" : "text-text-primary"
                      }`}
                    >
                      {track.title}
                    </span>
                    <span class="truncate text-xs text-text-secondary">
                      {track.artistNames}
                    </span>
                  </button>

                  <div class="flex flex-wrap items-center gap-1.5">
                    <For each={track.sources}>
                      {(source) => (
                        <ProviderBadge
                          provider={source.provider}
                          available={source.isAvailable}
                          active={
                            isCurrent() && props.activeProvider === source.provider
                          }
                          onSelect={(provider) =>
                            props.onSelectSource?.(track.id, provider)
                          }
                        />
                      )}
                    </For>
                  </div>

                  <span class="hidden text-right font-mono text-xs text-text-secondary md:block">
                    {formatDuration(track.durationMs)}
                  </span>
                </div>
              );
            }}
          </For>
        </div>
      </Show>
    </div>
  );
};
