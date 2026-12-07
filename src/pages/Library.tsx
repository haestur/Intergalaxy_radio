import { Show, type Component } from "solid-js";
import { PROVIDER_META } from "../api/types";
import { TrackTable } from "../components/TrackTable";
import {
  addCanonicalTrackToPlaylist,
  libraryState,
  syncLibrary,
  toggleTrackLike,
} from "../stores/libraryStore";
import { playerState } from "../stores/playerStore";

export const LibraryPage: Component = () => {
  return (
    <section class="flex flex-col gap-4">
      <header class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 class="text-xl font-semibold text-text-primary">Медиатека</h1>
          <p class="text-sm text-text-secondary">
            Агрегированные любимые треки со всех подключенных сервисов
          </p>
        </div>
        <div class="flex items-center gap-3">
          <span class="font-mono text-xs text-text-secondary">
            {libraryState.likedTracks.length} треков
          </span>
          <button
            type="button"
            disabled={libraryState.isSyncing}
            onClick={() => {
              void syncLibrary(null);
            }}
            class="min-h-11 rounded-lg border border-accent-primary/50 bg-accent-primary/15 px-3.5 text-xs font-medium text-text-primary transition-colors hover:bg-accent-primary/25 disabled:opacity-50"
          >
            {libraryState.isSyncing
              ? "Импорт..."
              : "Синхронизировать медиатеку"}
          </button>
        </div>
      </header>

      <Show when={libraryState.lastIndexed}>
        {(evt) => (
          <div class="rounded-lg border border-accent-sky/30 bg-accent-sky/10 px-3.5 py-2 text-xs text-text-primary">
            Импортировано из {PROVIDER_META[evt().provider].label}:{" "}
            {evt().tracksIndexed} треков, {evt().artistsIndexed} артистов.
          </div>
        )}
      </Show>

      <TrackTable
        tracks={libraryState.likedTracks}
        activeTrackId={playerState.currentTrack?.id ?? null}
        activeProvider={playerState.activeProvider}
        playlists={libraryState.playlists}
        onPlayTrack={() => {}}
        onToggleLike={(track) => {
          void toggleTrackLike(track.id, !track.isLiked);
        }}
        onAddToPlaylist={(playlistId, track) => {
          void addCanonicalTrackToPlaylist(playlistId, track);
        }}
      />
    </section>
  );
};
