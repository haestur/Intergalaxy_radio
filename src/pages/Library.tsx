import type { Component } from "solid-js";
import { TrackTable } from "../components/TrackTable";
import { libraryState } from "../stores/libraryStore";
import { playerState } from "../stores/playerStore";

export const LibraryPage: Component = () => {
  return (
    <section class="flex flex-col gap-4">
      <header class="flex items-center justify-between">
        <div>
          <h1 class="text-xl font-semibold text-text-primary">Медиатека</h1>
          <p class="text-sm text-text-secondary">
            Агрегированные любимые треки со всех подключенных сервисов
          </p>
        </div>
        <span class="font-mono text-xs text-text-secondary">
          {libraryState.likedTracks.length} треков
        </span>
      </header>

      <TrackTable
        tracks={libraryState.likedTracks}
        activeTrackId={playerState.currentTrack?.id ?? null}
        activeProvider={playerState.activeProvider}
        onPlayTrack={() => {}}
      />
    </section>
  );
};
