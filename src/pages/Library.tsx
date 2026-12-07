import { createMemo, createSignal, For, Show, type Component } from "solid-js";
import { PROVIDER_META, type ProviderId } from "../api/types";
import { TrackTable } from "../components/TrackTable";
import {
  addCanonicalTrackToPlaylist,
  libraryState,
  syncLibrary,
  toggleTrackLike,
} from "../stores/libraryStore";
import { playerState, playTracks, selectTrackSource } from "../stores/playerStore";

const PROVIDER_ORDER: ReadonlyArray<ProviderId> = [
  "yandex",
  "vk",
  "ytmusic",
  "spotify",
  "soundcloud",
  "apple",
];

export const LibraryPage: Component = () => {
  const [selectedProvider, setSelectedProvider] = createSignal<
    ProviderId | "all"
  >("all");

  const countsByProvider = createMemo(() => {
    const counts: Record<ProviderId, number> = {
      yandex: 0,
      vk: 0,
      ytmusic: 0,
      spotify: 0,
      soundcloud: 0,
      apple: 0,
    };
    for (const track of libraryState.likedTracks) {
      for (const src of track.sources) {
        counts[src.provider] += 1;
      }
    }
    return counts;
  });

  const filteredTracks = createMemo(() => {
    const target = selectedProvider();
    if (target === "all") {
      return libraryState.likedTracks;
    }
    return libraryState.likedTracks.filter((track) =>
      track.sources.some((s) => s.provider === target),
    );
  });

  return (
    <section class="flex flex-col gap-4">
      <header class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 class="text-xl font-semibold text-text-primary">Медиатека</h1>
          <p class="text-sm text-text-secondary">
            Агрегированные любимые треки по всем подключенным площадкам
          </p>
        </div>
        <div class="flex items-center gap-3">
          <span class="font-mono text-xs text-text-secondary">
            {filteredTracks().length} / {libraryState.likedTracks.length} треков
          </span>
          <button
            type="button"
            disabled={libraryState.isSyncing}
            onClick={() => {
              const target = selectedProvider();
              void syncLibrary(target === "all" ? null : target);
            }}
            class="min-h-11 rounded-lg border border-accent-primary/50 bg-accent-primary/15 px-3.5 text-xs font-medium text-text-primary transition-colors hover:bg-accent-primary/25 disabled:opacity-50"
          >
            {libraryState.isSyncing
              ? "Импорт..."
              : "Синхронизировать медиатеку"}
          </button>
        </div>
      </header>

      {/* Разделы по площадкам */}
      <div class="flex flex-wrap gap-2">
        <button
          type="button"
          onClick={() => setSelectedProvider("all")}
          class={`min-h-10 rounded-lg border px-3 text-xs font-medium transition-colors ${
            selectedProvider() === "all"
              ? "border-accent-primary bg-accent-primary/20 text-text-primary"
              : "border-border-subtle bg-bg-surface text-text-secondary hover:bg-bg-hover hover:text-text-primary"
          }`}
        >
          Все площадки ({libraryState.likedTracks.length})
        </button>
        <For each={PROVIDER_ORDER}>
          {(pid) => {
            const count = () => countsByProvider()[pid];
            return (
              <button
                type="button"
                onClick={() => setSelectedProvider(pid)}
                class={`flex min-h-10 items-center gap-1.5 rounded-lg border px-3 text-xs font-medium transition-colors ${
                  selectedProvider() === pid
                    ? "border-accent-sky bg-accent-sky/15 text-accent-sky"
                    : "border-border-subtle bg-bg-surface text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                }`}
              >
                <span class="font-mono font-semibold">
                  {PROVIDER_META[pid].code}
                </span>
                <span>{PROVIDER_META[pid].label}</span>
                <span class="font-mono text-[11px] opacity-80">({count()})</span>
              </button>
            );
          }}
        </For>
      </div>

      <Show when={libraryState.lastIndexed}>
        {(evt) => (
          <div class="rounded-lg border border-accent-sky/30 bg-accent-sky/10 px-3.5 py-2 text-xs text-text-primary">
            Импортировано из {PROVIDER_META[evt().provider].label}:{" "}
            {evt().tracksIndexed} треков, {evt().artistsIndexed} артистов.
          </div>
        )}
      </Show>

      <TrackTable
        tracks={filteredTracks()}
        activeTrackId={playerState.currentTrack?.id ?? null}
        activeProvider={playerState.activeProvider}
        playlists={libraryState.playlists}
        onPlayTrack={(track) => {
          const tracks = filteredTracks();
          const index = tracks.findIndex((item) => item.id === track.id);
          const pref = selectedProvider();
          void playTracks(
            tracks,
            index >= 0 ? index : 0,
            pref === "all" ? null : pref,
          );
        }}
        onSelectSource={(trackId, provider) => {
          void selectTrackSource(trackId, provider);
        }}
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
