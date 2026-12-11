import { createSignal, For, Show, type Component } from "solid-js";
import { PROVIDER_META, type CanonicalTrack } from "../api/types";
import { GlassSurface } from "../components/GlassSurface";
import { ProviderBadge } from "../components/ProviderBadge";
import { TrackTable } from "../components/TrackTable";
import {
  addCanonicalTrackToPlaylist,
  libraryState,
  runSearch,
  toggleTrackLike,
} from "../stores/libraryStore";
import { playerState, playTracks, selectTrackSource } from "../stores/playerStore";
import { hapticSuccess, hapticTap } from "../utils/haptics";

export const SearchPage: Component = () => {
  const [query, setQuery] = createSignal("");
  const [includeOnline, setIncludeOnline] = createSignal(true);
  const [notice, setNotice] = createSignal<string | null>(null);

  const handleAddToPlaylist = async (
    playlistId: string,
    title: string,
    track: CanonicalTrack,
  ) => {
    await addCanonicalTrackToPlaylist(playlistId, track);
    hapticSuccess();
    setNotice(`Трек «${title}» добавлен в плейлист`);
  };

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault();
    hapticTap();
    await runSearch(query(), includeOnline());
  };

  return (
    <section class="flex flex-col gap-5">
      <header>
        <h1 class="chrome-text estate-heading text-2xl font-bold tracking-tight">
          Единый поиск
        </h1>
        <p class="chrome-text-muted text-sm">
          Локальный индекс FTS5 и параллельный поиск с дедупликацией по подключенным сервисам
        </p>
      </header>

      <form
        onSubmit={(e) => {
          void handleSubmit(e);
        }}
        class="flex flex-col gap-2.5"
      >
        <div class="flex gap-2">
          <input
            type="search"
            value={query()}
            onInput={(e) => setQuery(e.currentTarget.value)}
            placeholder="Трек, артист или ISRC..."
            class="glass-lightweight min-h-12 flex-1 rounded-[18px] border border-border-subtle px-4 text-sm text-text-primary placeholder:text-text-secondary focus:border-accent-sky focus:outline-none"
          />
          <button
            type="submit"
            disabled={libraryState.isLoading}
            class="glass-fab min-h-12 rounded-[18px] px-6 text-sm font-semibold transition-all disabled:opacity-50"
          >
            {libraryState.isLoading ? "Поиск..." : "Найти"}
          </button>
        </div>

        <label class="chrome-text-muted flex min-h-9 w-fit cursor-pointer items-center gap-2 text-xs">
          <input
            type="checkbox"
            checked={includeOnline()}
            onChange={(e) => setIncludeOnline(e.currentTarget.checked)}
            class="accent-sky-400"
          />
          Искать также онлайн по активным сервисам (с объединением дубликатов)
        </label>
      </form>

      <Show when={(libraryState.searchResult.providerDiagnostics ?? []).length > 0}>
        <GlassSurface lightweight class="flex flex-col gap-2 rounded-[20px] p-3.5">
          <div class="text-[11px] font-semibold uppercase tracking-wider text-text-secondary">
            Статус ответа сервисов
          </div>
          <div class="flex flex-wrap gap-2">
            <For each={libraryState.searchResult.providerDiagnostics ?? []}>
              {(diag) => (
                <div
                  class={`flex items-center gap-2 rounded-[12px] border px-2.5 py-1 text-xs ${
                    diag.ok
                      ? "border-border-subtle bg-bg-surface/60 text-text-secondary"
                      : "border-rose-400/45 bg-rose-500/15 text-rose-200"
                  }`}
                >
                  <span
                    aria-hidden="true"
                    class="brand-ring inline-block h-2 w-2 rounded-full"
                    style={{
                      "background-color": PROVIDER_META[diag.provider].badgeBg,
                    }}
                  />
                  <span class="font-mono font-semibold text-text-primary">
                    {PROVIDER_META[diag.provider].code}
                  </span>
                  <Show
                    when={diag.ok}
                    fallback={<span>{diag.error ?? "ошибка поиска"}</span>}
                  >
                    <span>
                      {diag.tracksCount} тр. / {diag.artistsCount} арт.
                    </span>
                  </Show>
                </div>
              )}
            </For>
          </div>
        </GlassSurface>
      </Show>

      <Show when={libraryState.searchResult.artists.length > 0}>
        <div class="flex flex-col gap-2.5">
          <h2 class="chrome-text-muted text-xs font-semibold uppercase tracking-wider">
            Найденные артисты
          </h2>
          <div class="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
            <For each={libraryState.searchResult.artists}>
              {(artist) => (
                <GlassSurface
                  interactive
                  class="flex items-center justify-between gap-2 rounded-[20px] px-4 py-3"
                >
                  <span class="estate-card-title truncate font-semibold text-text-primary">
                    {artist.name}
                  </span>
                  <div class="flex flex-wrap gap-1">
                    <For each={artist.sources}>
                      {(src) => <ProviderBadge provider={src.provider} />}
                    </For>
                  </div>
                </GlassSurface>
              )}
            </For>
          </div>
        </div>
      </Show>

      <Show when={notice()}>
        {(msg) => (
          <GlassSurface
            lightweight
            class="rounded-[16px] border-accent-sky/40 px-3.5 py-2 text-xs text-text-primary"
          >
            {msg()}
          </GlassSurface>
        )}
      </Show>

      <Show when={libraryState.searchResult.onlineTracks.length > 0}>
        <div class="flex flex-col gap-2.5">
          <h2 class="chrome-text-muted text-xs font-semibold uppercase tracking-wider">
            Онлайн-результаты (объединено по ISRC и метаданным)
          </h2>
          <TrackTable
            tracks={libraryState.searchResult.onlineTracks}
            activeTrackId={playerState.currentTrack?.id ?? null}
            activeProvider={playerState.activeProvider}
            playlists={libraryState.playlists}
            onPlayTrack={(track) => {
              const tracks = libraryState.searchResult.onlineTracks;
              const index = tracks.findIndex((item) => item.id === track.id);
              void playTracks(tracks, index >= 0 ? index : 0, null);
            }}
            onSelectSource={(trackId, provider) => {
              void selectTrackSource(trackId, provider);
            }}
            onAddToPlaylist={(playlistId, track) => {
              void handleAddToPlaylist(playlistId, track.title, track);
            }}
          />
        </div>
      </Show>

      <div class="flex flex-col gap-2.5">
        <h2 class="chrome-text-muted text-xs font-semibold uppercase tracking-wider">
          Локальная медиатека (FTS5)
        </h2>
        <TrackTable
          tracks={libraryState.searchResult.localTracks}
          activeTrackId={playerState.currentTrack?.id ?? null}
          activeProvider={playerState.activeProvider}
          playlists={libraryState.playlists}
          onPlayTrack={(track) => {
            const tracks = libraryState.searchResult.localTracks;
            const index = tracks.findIndex((item) => item.id === track.id);
            void playTracks(tracks, index >= 0 ? index : 0, null);
          }}
          onSelectSource={(trackId, provider) => {
            void selectTrackSource(trackId, provider);
          }}
          onToggleLike={(track) => {
            void toggleTrackLike(track.id, !track.isLiked);
          }}
          onAddToPlaylist={(playlistId, track) => {
            void handleAddToPlaylist(playlistId, track.title, track);
          }}
        />
      </div>
    </section>
  );
};
