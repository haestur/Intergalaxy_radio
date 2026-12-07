import { createSignal, For, Show, type Component } from "solid-js";
import { ProviderBadge } from "../components/ProviderBadge";
import {
  createHybridPlaylist,
  exportPlaylistJson,
  importPlaylistJson,
  libraryState,
  removePlaylistItem,
  reorderPlaylistItem,
  selectPlaylist,
} from "../stores/libraryStore";
import { playerState, playTracks, selectTrackSource } from "../stores/playerStore";

export const PlaylistsPage: Component = () => {
  const [title, setTitle] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  const [showImport, setShowImport] = createSignal(false);
  const [importJsonText, setImportJsonText] = createSignal("");
  const [exportedJson, setExportedJson] = createSignal<string | null>(null);

  const selectedPlaylist = () =>
    libraryState.playlists.find((p) => p.id === libraryState.selectedPlaylistId) ??
    null;

  const handleCreate = async (event: SubmitEvent) => {
    event.preventDefault();
    const clean = title().trim();
    if (!clean) {
      setError("Введите название плейлиста");
      return;
    }
    setError(null);
    try {
      await createHybridPlaylist(clean, null);
      setTitle("");
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Не удалось создать плейлист",
      );
    }
  };

  const handleImport = async (event: SubmitEvent) => {
    event.preventDefault();
    const raw = importJsonText().trim();
    if (!raw) {
      setError("Вставьте JSON плейлиста");
      return;
    }
    setError(null);
    try {
      await importPlaylistJson(raw);
      setImportJsonText("");
      setShowImport(false);
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Не удалось импортировать JSON",
      );
    }
  };

  const handleExport = async (playlistId: string) => {
    setError(null);
    try {
      const json = await exportPlaylistJson(playlistId);
      setExportedJson(json);
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Не удалось экспортировать плейлист",
      );
    }
  };

  return (
    <section class="flex flex-col gap-5">
      <header class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 class="text-xl font-semibold text-text-primary">
            Гибридные плейлисты
          </h1>
          <p class="text-sm text-text-secondary">
            Сквозные плейлисты с треками из разных платформ и автоматическим фоллбэком
          </p>
        </div>
        <button
          type="button"
          onClick={() => setShowImport((prev) => !prev)}
          class="min-h-11 rounded-lg border border-border-subtle bg-bg-surface px-3.5 text-xs font-medium text-text-secondary hover:bg-bg-hover hover:text-text-primary"
        >
          {showImport() ? "Скрыть импорт" : "Импорт JSON"}
        </button>
      </header>

      <form
        onSubmit={(e) => {
          void handleCreate(e);
        }}
        class="flex flex-col gap-2 sm:flex-row"
      >
        <input
          type="text"
          value={title()}
          onInput={(e) => setTitle(e.currentTarget.value)}
          placeholder="Название нового гибридного плейлиста..."
          class="min-h-11 flex-1 rounded-lg border border-border-subtle bg-bg-surface px-3.5 text-sm text-text-primary placeholder:text-text-secondary focus:border-accent-primary focus:outline-none"
        />
        <button
          type="submit"
          class="min-h-11 rounded-lg bg-accent-primary px-4 text-sm font-medium text-white transition-opacity hover:opacity-90"
        >
          Создать плейлист
        </button>
      </form>

      <Show when={showImport()}>
        <form
          onSubmit={(e) => {
            void handleImport(e);
          }}
          class="flex flex-col gap-2 rounded-xl border border-border-subtle bg-bg-surface p-3.5"
        >
          <textarea
            rows={4}
            value={importJsonText()}
            onInput={(e) => setImportJsonText(e.currentTarget.value)}
            placeholder='{"version":1,"title":"Мой микс","items":[...]}'
            class="rounded-lg border border-border-subtle bg-bg-base p-2.5 font-mono text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-primary focus:outline-none"
          />
          <div class="flex justify-end gap-2">
            <button
              type="submit"
              class="min-h-10 rounded-lg bg-accent-primary px-4 text-xs font-semibold text-white hover:opacity-90"
            >
              Загрузить плейлист
            </button>
          </div>
        </form>
      </Show>

      <Show when={error()}>
        {(msg) => <p class="text-xs text-rose-400">{msg()}</p>}
      </Show>

      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
        <For
          each={libraryState.playlists}
          fallback={
            <div class="col-span-full rounded-xl border border-border-subtle bg-bg-surface px-4 py-10 text-center text-sm text-text-secondary">
              Создайте первый гибридный плейлист выше и добавьте треки из поиска или медиатеки.
            </div>
          }
        >
          {(playlist) => {
            const isSelected = () =>
              libraryState.selectedPlaylistId === playlist.id;
            return (
              <button
                type="button"
                onClick={() => {
                  setExportedJson(null);
                  void selectPlaylist(playlist.id);
                }}
                class={`flex flex-col justify-between gap-2 rounded-xl border p-4 text-left transition-colors ${
                  isSelected()
                    ? "border-accent-primary/60 bg-accent-primary/10"
                    : "border-border-subtle bg-bg-surface hover:bg-bg-hover"
                }`}
              >
                <div class="min-w-0">
                  <h2 class="truncate text-base font-medium text-text-primary">
                    {playlist.title}
                  </h2>
                  <Show when={playlist.description}>
                    {(desc) => (
                      <p class="mt-1 line-clamp-2 text-xs text-text-secondary">
                        {desc()}
                      </p>
                    )}
                  </Show>
                </div>
                <div class="font-mono text-xs text-text-secondary">
                  {playlist.itemCount} треков
                </div>
              </button>
            );
          }}
        </For>
      </div>

      <Show when={selectedPlaylist()}>
        {(active) => (
          <div class="flex flex-col gap-3 rounded-xl border border-border-subtle bg-bg-surface p-4">
            <div class="flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle pb-3">
              <div>
                <h2 class="text-base font-semibold text-text-primary">
                  {active().title}
                </h2>
                <p class="text-xs text-text-secondary">
                  Порядок воспроизведения и доступные источники для фоллбэка
                </p>
              </div>
              <div class="flex items-center gap-2">
                <button
                  type="button"
                  disabled={libraryState.playlistItems.length === 0}
                  onClick={() => {
                    const items = libraryState.playlistItems;
                    const first = items[0];
                    if (!first) return;
                    void playTracks(
                      items.map((item) => item.track),
                      0,
                      first.preferredProvider,
                    );
                  }}
                  class="min-h-10 rounded-lg bg-accent-primary px-3.5 text-xs font-semibold text-white hover:opacity-90 disabled:opacity-40"
                >
                  Играть плейлист
                </button>
                <button
                  type="button"
                  onClick={() => {
                    void handleExport(active().id);
                  }}
                  class="min-h-10 rounded-lg border border-border-subtle bg-bg-base px-3 text-xs text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                >
                  Экспорт JSON
                </button>
              </div>
            </div>

            <Show when={exportedJson()}>
              {(raw) => (
                <div class="flex flex-col gap-2 rounded-lg border border-border-subtle bg-bg-base p-3">
                  <div class="flex items-center justify-between">
                    <span class="text-xs font-medium text-text-secondary">
                      JSON плейлиста (можно скопировать для переноса)
                    </span>
                    <button
                      type="button"
                      onClick={() => setExportedJson(null)}
                      class="text-xs text-text-secondary hover:text-text-primary"
                    >
                      Закрыть
                    </button>
                  </div>
                  <textarea
                    readOnly
                    rows={5}
                    value={raw()}
                    class="rounded border border-border-subtle bg-bg-surface p-2 font-mono text-[11px] text-text-primary"
                  />
                </div>
              )}
            </Show>

            <Show
              when={libraryState.playlistItems.length > 0}
              fallback={
                <p class="py-6 text-center text-xs text-text-secondary">
                  Плейлист пока пуст. Откройте «Поиск» или «Медиатека» и выберите «+ Плейлист» напротив нужных треков.
                </p>
              }
            >
              <div class="divide-y divide-border-subtle">
                <For each={libraryState.playlistItems}>
                  {(item, index) => (
                    <div class="flex flex-wrap items-center justify-between gap-3 py-2.5">
                      <div class="flex min-w-0 flex-1 items-center gap-3">
                        <span class="w-6 shrink-0 font-mono text-xs text-text-secondary">
                          {index() + 1}.
                        </span>
                        <button
                          type="button"
                          onClick={() => {
                            const items = libraryState.playlistItems;
                            void playTracks(
                              items.map((entry) => entry.track),
                              index(),
                              item.preferredProvider,
                            );
                          }}
                          class="min-w-0 flex-1 text-left"
                        >
                          <div
                            class={`truncate text-sm font-medium ${
                              playerState.currentTrack?.id === item.track.id
                                ? "text-accent-sky"
                                : "text-text-primary hover:text-accent-sky"
                            }`}
                          >
                            {item.track.title}
                          </div>
                          <div class="truncate text-xs text-text-secondary">
                            {item.track.artistNames}
                          </div>
                        </button>
                      </div>

                      <div class="flex flex-wrap items-center gap-1.5">
                        <For each={item.track.sources}>
                          {(src) => (
                            <ProviderBadge
                              provider={src.provider}
                              available={src.isAvailable}
                              active={
                                playerState.currentTrack?.id === item.track.id
                                  ? playerState.activeProvider === src.provider
                                  : src.provider === item.preferredProvider
                              }
                              onSelect={(provider) => {
                                if (playerState.currentTrack?.id === item.track.id) {
                                  void selectTrackSource(item.track.id, provider);
                                } else {
                                  const items = libraryState.playlistItems;
                                  void playTracks(
                                    items.map((entry) => entry.track),
                                    index(),
                                    provider,
                                  );
                                }
                              }}
                            />
                          )}
                        </For>
                      </div>

                      <div class="flex items-center gap-1.5">
                        <button
                          type="button"
                          disabled={index() === 0}
                          onClick={() => {
                            void reorderPlaylistItem(
                              active().id,
                              item.id,
                              Math.max(0, index() - 1),
                            );
                          }}
                          class="min-h-9 rounded border border-border-subtle bg-bg-base px-2 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
                        >
                          ↑
                        </button>
                        <button
                          type="button"
                          disabled={
                            index() === libraryState.playlistItems.length - 1
                          }
                          onClick={() => {
                            void reorderPlaylistItem(
                              active().id,
                              item.id,
                              index() + 1,
                            );
                          }}
                          class="min-h-9 rounded border border-border-subtle bg-bg-base px-2 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
                        >
                          ↓
                        </button>
                        <button
                          type="button"
                          onClick={() => {
                            void removePlaylistItem(active().id, item.id);
                          }}
                          class="min-h-9 rounded border border-rose-500/40 bg-rose-500/10 px-2.5 text-xs text-rose-300 hover:bg-rose-500/20"
                        >
                          Удалить
                        </button>
                      </div>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </div>
        )}
      </Show>
    </section>
  );
};
