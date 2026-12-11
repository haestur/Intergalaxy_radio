import { For, Show, type Component } from "solid-js";
import type { CanonicalTrack, PlaylistDto, ProviderId } from "../api/types";
import { hapticLongPress, hapticTap } from "../utils/haptics";
import { GlassSurface } from "./GlassSurface";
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
  if (!Number.isFinite(durationMs) || durationMs <= 0) return "—";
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
    <GlassSurface class="rounded-[24px]">
      <div
        class={`hidden md:grid border-b border-border-subtle px-5 py-3 text-[11px] font-semibold uppercase tracking-wider text-text-secondary ${
          hasActions()
            ? "md:grid-cols-[1fr_196px_68px_162px]"
            : "md:grid-cols-[1fr_196px_68px]"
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
          <div class="px-5 py-12 text-center text-sm text-text-secondary">
            Треки не найдены. Подключите сервисы или выполните поиск.
          </div>
        }
      >
        <div class="divide-y divide-border-subtle/70">
          <For each={props.tracks}>
            {(track) => {
              const isCurrent = () => props.activeTrackId === track.id;
              return (
                <div
                  class={`grid grid-cols-1 gap-2.5 px-4 py-3 transition-colors md:items-center md:px-5 ${
                    hasActions()
                      ? "md:grid-cols-[1fr_196px_68px_162px]"
                      : "md:grid-cols-[1fr_196px_68px]"
                  } ${
                    isCurrent()
                      ? "bg-accent-sky/14 shadow-[inset_3px_0_0_#38BDF8]"
                      : "hover:bg-bg-hover/45"
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => {
                      hapticTap();
                      props.onPlayTrack(track);
                    }}
                    class="flex min-h-11 min-w-0 items-center gap-3 text-left"
                  >
                    <Show
                      when={track.coverUrl}
                      fallback={
                        <div class="brand-ring flex h-10 w-10 shrink-0 items-center justify-center rounded-[12px] bg-gradient-to-br from-sky-500/25 to-indigo-500/25 font-mono text-[11px] font-semibold text-text-secondary">
                          {track.title.slice(0, 2).toUpperCase()}
                        </div>
                      }
                    >
                      {(cover) => (
                        <img
                          src={cover()}
                          alt={track.title}
                          loading="lazy"
                          class="h-10 w-10 shrink-0 rounded-[12px] border border-white/15 object-cover shadow-sm"
                        />
                      )}
                    </Show>
                    <div class="min-w-0 flex-1">
                      <div
                        class={`estate-card-title truncate font-medium ${
                          isCurrent() ? "text-accent-sky" : "text-text-primary"
                        }`}
                      >
                        {track.title}
                      </div>
                      <div class="estate-card-subtitle truncate text-text-secondary">
                        {track.artistNames}
                      </div>
                    </div>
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
                            onClick={() => {
                              hapticLongPress();
                              toggleFn()(track);
                            }}
                            class={`inline-flex min-h-10 min-w-10 items-center justify-center rounded-[12px] border px-2 text-sm transition-all ${
                              track.isLiked
                                ? "glass-chip-active text-accent-sky"
                                : "border-border-subtle bg-bg-surface/50 text-text-secondary hover:bg-bg-hover hover:text-text-primary"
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
                              hapticTap();
                              props.onAddToPlaylist?.(pid, track);
                              e.currentTarget.value = "";
                            }
                          }}
                          class="min-h-10 max-w-[122px] rounded-[12px] border border-border-subtle bg-bg-surface/70 px-2.5 text-xs text-text-primary focus:border-accent-sky focus:outline-none"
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
    </GlassSurface>
  );
};
