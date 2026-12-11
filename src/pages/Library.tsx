import { createMemo, createSignal, For, Show, type Component } from "solid-js";
import { PROVIDER_META, type ProviderId } from "../api/types";
import { GlassSurface } from "../components/GlassSurface";
import { TrackTable } from "../components/TrackTable";
import {
  addCanonicalTrackToPlaylist,
  libraryState,
  syncLibrary,
  toggleTrackLike,
} from "../stores/libraryStore";
import { playerState, playTracks, selectTrackSource } from "../stores/playerStore";
import { hapticTap } from "../utils/haptics";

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
          <h1 class="chrome-text estate-heading text-2xl font-bold tracking-tight">
            Медиатека
          </h1>
          <p class="chrome-text-muted text-sm">
            Агрегированные любимые треки по всем подключенным площадкам
          </p>
        </div>
        <div class="flex items-center gap-3">
          <span class="chrome-text-muted rounded-[12px] bg-black/20 px-2.5 py-1 font-mono text-xs backdrop-blur-sm">
            {filteredTracks().length} / {libraryState.likedTracks.length} треков
          </span>
          <button
            type="button"
            disabled={libraryState.isSyncing}
            onClick={() => {
              hapticTap();
              const target = selectedProvider();
              void syncLibrary(target === "all" ? null : target);
            }}
            class="glass-fab min-h-11 rounded-[18px] px-4 text-xs font-semibold transition-all disabled:opacity-50"
          >
            {libraryState.isSyncing
              ? "Импорт..."
              : "Синхронизировать медиатеку"}
          </button>
        </div>
      </header>

      {/* Разделы по площадкам (lightweight glass chips, §4.2) */}
      <div class="flex flex-wrap gap-2">
        <button
          type="button"
          onClick={() => {
            hapticTap();
            setSelectedProvider("all");
          }}
          class={`min-h-10 rounded-[14px] border px-3.5 text-xs font-medium transition-all ${
            selectedProvider() === "all"
              ? "glass-chip-active"
              : "glass-lightweight border-border-subtle text-text-secondary hover:text-text-primary"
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
                onClick={() => {
                  hapticTap();
                  setSelectedProvider(pid);
                }}
                class={`flex min-h-10 items-center gap-1.5 rounded-[14px] border px-3 text-xs font-medium transition-all ${
                  selectedProvider() === pid
                    ? "glass-chip-active text-accent-sky"
                    : "glass-lightweight border-border-subtle text-text-secondary hover:text-text-primary"
                }`}
              >
                <span
                  aria-hidden="true"
                  class="brand-ring inline-block h-2 w-2 rounded-full"
                  style={{ "background-color": PROVIDER_META[pid].badgeBg }}
                />
                <span class="font-mono font-semibold">
                  {PROVIDER_META[pid].code}
                </span>
                <span class="hidden sm:inline">{PROVIDER_META[pid].label}</span>
                <span class="font-mono text-[11px] opacity-80">({count()})</span>
              </button>
            );
          }}
        </For>
      </div>

      <Show when={libraryState.lastIndexed}>
        {(evt) => (
          <GlassSurface
            lightweight
            class="rounded-[16px] border-accent-sky/35 px-4 py-2.5 text-xs text-text-primary"
          >
            Импортировано из {PROVIDER_META[evt().provider].label}:{" "}
            {evt().tracksIndexed} треков, {evt().artistsIndexed} артистов.
          </GlassSurface>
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
