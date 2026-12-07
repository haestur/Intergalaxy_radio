import { For, Show, type Component } from "solid-js";
import type { CanonicalTrack, PlaylistDto, ProviderId } from "../api/types";
import { ProviderBadge } from "./ProviderBadge";

export interface TrackTableProps {
  tracks: CanonicalTrack[];
  activeTrackId: string | null;
  activeProvider: ProviderId | null;
  playlists?: PlaylistDto[];
  onPlayTrack: (track: CanonicalTrack) => void;
  onSelectSource?: (trackId: string, provider: ProviderId) => void;
  onToggleLike?: (track: CanonicalTrack) => void;
  onAddToPlaylist?: (playlistId: string, track: CanonicalTrack) => void;
}

function formatDuration(durationMs: number): string {
  const totalSeconds = Math.floor(durationMs / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${seconds.toString().padStart(2, "0")}`;
}

export const TrackTable: Component<TrackTableProps> = (props) => {
  const hasActions = () =>
    Boolean(props.onToggleLike) ||
    Boolean(props.onAddToPlaylist && (props.playlists?.length ?? 0) > 0);

  return (
    <div class="overflow-hidden rounded-xl border border-border-subtle bg-bg-surface">
      <div
        class={`hidden md:grid border-b border-border-subtle px-4 py-2.5 text-xs font-medium uppercase tracking-wider text-text-secondary ${
          hasActions()
            ? "md:grid-cols-[1fr_180px_72px_150px]"
            : "md:grid-cols-[1fr_180px_72px]"
        }`}
      >
        <span>Трек / Артист</span>
        <span>Источники</span>
        <span class="text-right">Время</span>
        <Show when={hasActions()}>
          <span class="text-right">Действия</span>
        </Show>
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
                  class={`grid grid-cols-1 gap-2 px-4 py-2.5 transition-colors md:items-center ${
                    hasActions()
                      ? "md:grid-cols-[1fr_180px_72px_150px]"
                      : "md:grid-cols-[1fr_180px_72px]"
                  } ${isCurrent() ? "bg-accent-primary/10" : "hover:bg-bg-hover"}`}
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

                  <Show when={hasActions()}>
                    <div class="flex items-center justify-end gap-1.5">
                      <Show when={props.onToggleLike}>
                        {(toggleFn) => (
                          <button
                            type="button"
                            aria-label={track.isLiked ? "Убрать лайк" : "Лайк"}
                            onClick={() => toggleFn()(track)}
                            class={`inline-flex min-h-9 min-w-9 items-center justify-center rounded-md border px-2 text-xs transition-colors ${
                              track.isLiked
                                ? "border-accent-primary/60 bg-accent-primary/15 text-accent-sky"
                                : "border-border-subtle bg-bg-base text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                            }`}
                          >
                            {track.isLiked ? "♥" : "♡"}
                          </button>
                        )}
                      </Show>

                      <Show
                        when={
                          props.onAddToPlaylist &&
                          (props.playlists?.length ?? 0) > 0
                        }
                      >
                        <select
                          aria-label={`Добавить ${track.title} в плейлист`}
                          value=""
                          onChange={(e) => {
                            const pid = e.currentTarget.value;
                            if (pid) {
                              props.onAddToPlaylist?.(pid, track);
                              e.currentTarget.value = "";
                            }
                          }}
                          class="min-h-9 max-w-[116px] rounded-md border border-border-subtle bg-bg-base px-2 text-xs text-text-secondary focus:border-accent-primary focus:outline-none"
                        >
                          <option value="">+ Плейлист</option>
                          <For each={props.playlists ?? []}>
                            {(playlist) => (
                              <option value={playlist.id}>
                                {playlist.title}
                              </option>
                            )}
                          </For>
                        </select>
                      </Show>
                    </div>
                  </Show>
                </div>
              );
            }}
          </For>
        </div>
      </Show>
    </div>
  );
};
