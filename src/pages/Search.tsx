import { createSignal, For, Show, type Component } from "solid-js";
import { PROVIDER_META, type CanonicalTrack } from "../api/types";
import { ProviderBadge } from "../components/ProviderBadge";
import { TrackTable } from "../components/TrackTable";
import {
  addCanonicalTrackToPlaylist,
  libraryState,
  runSearch,
  toggleTrackLike,
} from "../stores/libraryStore";
import { playerState, playTracks, selectTrackSource } from "../stores/playerStore";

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
    setNotice(`Трек «${title}» добавлен в плейлист`);
  };

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault();
    await runSearch(query(), includeOnline());
  };

  return (
    <section class="flex flex-col gap-5">
      <header>
        <h1 class="text-xl font-semibold text-text-primary">Единый поиск</h1>
        <p class="text-sm text-text-secondary">
          Локальный индекс FTS5 и параллельный поиск с дедупликацией по подключенным сервисам
        </p>
      </header>

      <form
        onSubmit={(e) => {
          void handleSubmit(e);
        }}
        class="flex flex-col gap-2"
      >
        <div class="flex gap-2">
          <input
            type="search"
            value={query()}
            onInput={(e) => setQuery(e.currentTarget.value)}
            placeholder="Трек, артист или ISRC..."
            class="min-h-11 flex-1 rounded-lg border border-border-subtle bg-bg-surface px-3.5 text-sm text-text-primary placeholder:text-text-secondary focus:border-accent-primary focus:outline-none"
          />
          <button
            type="submit"
            disabled={libraryState.isLoading}
            class="min-h-11 rounded-lg bg-accent-primary px-5 text-sm font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-50"
          >
            {libraryState.isLoading ? "Поиск..." : "Найти"}
          </button>
        </div>

        <label class="flex min-h-9 w-fit cursor-pointer items-center gap-2 text-xs text-text-secondary">
          <input
            type="checkbox"
            checked={includeOnline()}
            onChange={(e) => setIncludeOnline(e.currentTarget.checked)}
          />
          Искать также онлайн по активным сервисам (с объединением дубликатов)
        </label>
      </form>

      <Show when={(libraryState.searchResult.providerDiagnostics ?? []).length > 0}>
        <div class="flex flex-col gap-1.5 rounded-xl border border-border-subtle bg-bg-surface p-3">
          <div class="text-[11px] font-medium uppercase tracking-wider text-text-secondary">
            Статус ответа сервисов
          </div>
          <div class="flex flex-wrap gap-2">
            <For each={libraryState.searchResult.providerDiagnostics ?? []}>
              {(diag) => (
                <div
                  class={`flex items-center gap-2 rounded-lg border px-2.5 py-1 text-xs ${
                    diag.ok
                      ? "border-border-subtle bg-bg-base text-text-secondary"
                      : "border-rose-500/40 bg-rose-500/10 text-rose-300"
                  }`}
                >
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
        </div>
      </Show>

      <Show when={libraryState.searchResult.artists.length > 0}>
        <div class="flex flex-col gap-2">
          <h2 class="text-xs font-medium uppercase tracking-wider text-text-secondary">
            Найденные артисты
          </h2>
          <div class="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
            <For each={libraryState.searchResult.artists}>
              {(artist) => (
                <div class="flex items-center justify-between gap-2 rounded-xl border border-border-subtle bg-bg-surface px-3.5 py-2.5">
                  <span class="truncate text-sm font-medium text-text-primary">
                    {artist.name}
                  </span>
                  <div class="flex flex-wrap gap-1">
                    <For each={artist.sources}>
                      {(src) => <ProviderBadge provider={src.provider} />}
                    </For>
                  </div>
                </div>
              )}
            </For>
          </div>
        </div>
      </Show>

      <Show when={notice()}>
        {(msg) => (
          <div class="rounded-lg border border-accent-sky/30 bg-accent-sky/10 px-3 py-2 text-xs text-text-primary">
            {msg()}
          </div>
        )}
      </Show>

      <Show when={libraryState.searchResult.onlineTracks.length > 0}>
        <div class="flex flex-col gap-2">
          <h2 class="text-xs font-medium uppercase tracking-wider text-text-secondary">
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

      <div class="flex flex-col gap-2">
        <h2 class="text-xs font-medium uppercase tracking-wider text-text-secondary">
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
