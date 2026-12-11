import { createSignal, For, Show, type Component } from "solid-js";
import { extractAppErrorMessage } from "../api/tauri";
import type { ProviderId } from "../api/types";
import { GlassSurface } from "../components/GlassSurface";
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
import { hapticSuccess, hapticTap } from "../utils/haptics";

export const PlaylistsPage: Component = () => {
  const [title, setTitle] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  const [showImport, setShowImport] = createSignal(false);
  const [importJsonText, setImportJsonText] = createSignal("");
  const [exportedJson, setExportedJson] = createSignal<string | null>(null);

  const selectedPlaylist = () =>
    libraryState.playlists.find((p) => p.id === libraryState.selectedPlaylistId) ??
    null;

  const buildPerTrackPreferences = (): Record<string, ProviderId> => {
    const map: Record<string, ProviderId> = {};
    for (const entry of libraryState.playlistItems) {
      map[entry.track.id] = entry.preferredProvider;
    }
    return map;
  };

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
      hapticSuccess();
      setTitle("");
    } catch (err) {
      setError(extractAppErrorMessage(err, "Не удалось создать плейлист"));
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
      hapticSuccess();
      setImportJsonText("");
      setShowImport(false);
    } catch (err) {
      setError(extractAppErrorMessage(err, "Не удалось импортировать JSON"));
    }
  };

  const handleExport = async (playlistId: string) => {
    setError(null);
    try {
      const json = await exportPlaylistJson(playlistId);
      setExportedJson(json);
      hapticTap();
    } catch (err) {
      setError(
        extractAppErrorMessage(err, "Не удалось экспортировать плейлист"),
      );
    }
  };

  return (
    <section class="flex flex-col gap-5">
      <header class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 class="chrome-text estate-heading text-2xl font-bold tracking-tight">
            Гибридные плейлисты
          </h1>
          <p class="chrome-text-muted text-sm">
            Сквозные плейлисты с треками из разных платформ и автоматическим фоллбэком
          </p>
        </div>
        <button
          type="button"
          onClick={() => {
            hapticTap();
            setShowImport((prev) => !prev);
          }}
          class="glass-lightweight min-h-11 rounded-[16px] border border-border-subtle px-4 text-xs font-medium text-text-primary transition-colors hover:bg-bg-hover/60"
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
          class="glass-lightweight min-h-12 flex-1 rounded-[18px] border border-border-subtle px-4 text-sm text-text-primary placeholder:text-text-secondary focus:border-accent-sky focus:outline-none"
        />
        <button
          type="submit"
          class="glass-fab min-h-12 rounded-[18px] px-5 text-sm font-semibold transition-all"
        >
          Создать плейлист
        </button>
      </form>

      <Show when={showImport()}>
        <GlassSurface class="rounded-[22px] p-4">
          <form
            onSubmit={(e) => {
              void handleImport(e);
            }}
            class="flex flex-col gap-2.5"
          >
            <textarea
              rows={4}
              value={importJsonText()}
              onInput={(e) => setImportJsonText(e.currentTarget.value)}
              placeholder='{"version":1,"title":"Мой микс","items":[...]}'
              class="rounded-[14px] border border-border-subtle bg-bg-base/60 p-3 font-mono text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-sky focus:outline-none"
            />
            <div class="flex justify-end gap-2">
              <button
                type="submit"
                class="glass-fab min-h-10 rounded-[14px] px-4 text-xs font-semibold"
              >
                Загрузить плейлист
              </button>
            </div>
          </form>
        </GlassSurface>
      </Show>

      <Show when={error()}>
        {(msg) => (
          <div class="rounded-[16px] border border-rose-400/45 bg-rose-500/15 px-4 py-2.5 text-xs text-rose-100">
            {msg()}
          </div>
        )}
      </Show>

      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
        <For
          each={libraryState.playlists}
          fallback={
            <GlassSurface class="col-span-full rounded-[24px] px-5 py-10 text-center text-sm text-text-secondary">
              Создайте первый гибридный плейлист выше и добавьте треки из поиска или медиатеки.
            </GlassSurface>
          }
        >
          {(playlist) => {
            const isSelected = () =>
              libraryState.selectedPlaylistId === playlist.id;
            return (
              <GlassSurface
                interactive
                class={`rounded-[24px] transition-all ${
                  isSelected() ? "ring-2 ring-accent-sky/70" : ""
                }`}
              >
                <button
                  type="button"
                  onClick={() => {
                    hapticTap();
                    setExportedJson(null);
                    void selectPlaylist(playlist.id);
                  }}
                  class="flex h-full w-full flex-col justify-between gap-3 p-5 text-left"
                >
                  <div class="min-w-0">
                    <h2 class="estate-card-title truncate font-semibold text-text-primary">
                      {playlist.title}
                    </h2>
                    <Show when={playlist.description}>
                      {(desc) => (
                        <p class="estate-card-subtitle mt-1 line-clamp-2 text-text-secondary">
                          {desc()}
                        </p>
                      )}
                    </Show>
                  </div>
                  <div class="font-mono text-xs text-accent-sky">
                    {playlist.itemCount} треков
                  </div>
                </button>
              </GlassSurface>
            );
          }}
        </For>
      </div>

      <Show when={selectedPlaylist()}>
        {(active) => (
          <GlassSurface class="flex flex-col gap-3 rounded-[26px] p-5">
            <div class="flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle pb-3.5">
              <div>
                <h2 class="estate-heading text-lg font-semibold text-text-primary">
                  {active().title}
                </h2>
                <p class="text-xs text-text-secondary">
                  Каждый трек запускается с выбранного сервиса, а при сбое срабатывает авто-фоллбэк
                </p>
              </div>
              <div class="flex items-center gap-2">
                <button
                  type="button"
                  disabled={libraryState.playlistItems.length === 0}
                  onClick={() => {
                    hapticTap();
                    const items = libraryState.playlistItems;
                    const first = items[0];
                    if (!first) return;
                    void playTracks(
                      items.map((item) => item.track),
                      0,
                      first.preferredProvider,
                      buildPerTrackPreferences(),
                    );
                  }}
                  class="glass-fab min-h-10 rounded-[16px] px-4 text-xs font-semibold disabled:opacity-40"
                >
                  Играть плейлист
                </button>
                <button
                  type="button"
                  onClick={() => {
                    void handleExport(active().id);
                  }}
                  class="min-h-10 rounded-[14px] border border-border-subtle bg-bg-surface/50 px-3 text-xs text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                >
                  Экспорт JSON
                </button>
              </div>
            </div>

            <Show when={exportedJson()}>
              {(raw) => (
                <div class="flex flex-col gap-2 rounded-[18px] border border-border-subtle bg-bg-base/60 p-3">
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
                    class="rounded-[12px] border border-border-subtle bg-bg-surface/60 p-2 font-mono text-[11px] text-text-primary"
                  />
                </div>
              )}
            </Show>

            <Show
              when={libraryState.playlistItems.length > 0}
              fallback={
                <p class="py-8 text-center text-xs text-text-secondary">
                  Плейлист пока пуст. Откройте «Поиск» или «Медиатека» и выберите «+ Плейлист» напротив нужных треков.
                </p>
              }
            >
              <div class="divide-y divide-border-subtle/70">
                <For each={libraryState.playlistItems}>
                  {(item, index) => (
                    <div class="flex flex-wrap items-center justify-between gap-3 py-3">
                      <div class="flex min-w-0 flex-1 items-center gap-3">
                        <span class="w-6 shrink-0 font-mono text-xs text-text-secondary">
                          {index() + 1}.
                        </span>
                        <button
                          type="button"
                          onClick={() => {
                            hapticTap();
                            const items = libraryState.playlistItems;
                            void playTracks(
                              items.map((entry) => entry.track),
                              index(),
                              item.preferredProvider,
                              buildPerTrackPreferences(),
                            );
                          }}
                          class="min-w-0 flex-1 text-left"
                        >
                          <div
                            class={`estate-card-title truncate font-medium ${
                              playerState.currentTrack?.id === item.track.id
                                ? "text-accent-sky"
                                : "text-text-primary hover:text-accent-sky"
                            }`}
                          >
                            {item.track.title}
                          </div>
                          <div class="estate-card-subtitle truncate text-text-secondary">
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
                                    buildPerTrackPreferences(),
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
                            hapticTap();
                            void reorderPlaylistItem(
                              active().id,
                              item.id,
                              Math.max(0, index() - 1),
                            );
                          }}
                          class="min-h-9 rounded-[10px] border border-border-subtle bg-bg-surface/50 px-2.5 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
                        >
                          ↑
                        </button>
                        <button
                          type="button"
                          disabled={
                            index() === libraryState.playlistItems.length - 1
                          }
                          onClick={() => {
                            hapticTap();
                            void reorderPlaylistItem(
                              active().id,
                              item.id,
                              index() + 1,
                            );
                          }}
                          class="min-h-9 rounded-[10px] border border-border-subtle bg-bg-surface/50 px-2.5 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
                        >
                          ↓
                        </button>
                        <button
                          type="button"
                          onClick={() => {
                            hapticTap();
                            void removePlaylistItem(active().id, item.id);
                          }}
                          class="min-h-9 rounded-[10px] border border-rose-400/40 bg-rose-500/12 px-2.5 text-xs text-rose-200 hover:bg-rose-500/20"
                        >
                          Удалить
                        </button>
                      </div>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </GlassSurface>
        )}
      </Show>
    </section>
  );
};
