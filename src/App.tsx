import {
  createSignal,
  For,
  Match,
  onCleanup,
  onMount,
  Show,
  Switch,
  type Component,
} from "solid-js";
import { tauriApi } from "./api/tauri";
import { AppearanceSheet } from "./components/AppearanceSheet";
import { GlassSurface } from "./components/GlassSurface";
import { LiveBackdrop } from "./components/LiveBackdrop";
import { PlayerBar } from "./components/PlayerBar";
import { ProviderBadge } from "./components/ProviderBadge";
import { Sidebar, type AppRoute } from "./components/Sidebar";
import { ArtistsPage } from "./pages/Artists";
import { ConnectionsPage } from "./pages/Connections";
import { LibraryPage } from "./pages/Library";
import { PlaylistsPage } from "./pages/Playlists";
import { SearchPage } from "./pages/Search";
import {
  applyBrowserAuthResult,
  loadAccounts,
  markSessionExpired,
} from "./stores/accountsStore";
import {
  applyLibraryIndexed,
  applyLibrarySyncFinished,
  applySyncQueueProgress,
  clearLibraryError,
  libraryState,
  loadInitialLibrary,
  selectPlaylist,
} from "./stores/libraryStore";
import {
  applyPlayerEvent,
  nextTrack,
  playbackError,
  playerState,
  playTracks,
  previousTrack,
  refreshPlayerState,
  seekTo,
  selectTrackSource,
  togglePause,
  unblockYtAudio,
  updateVolume,
  ytNeedsInteraction,
} from "./stores/playerStore";
import { initThemeEnvironment, isCoverScreen } from "./stores/themeStore";
import { hapticTap } from "./utils/haptics";

const MOBILE_TABS: ReadonlyArray<{ id: AppRoute; label: string; icon: string }> = [
  { id: "search", label: "Поиск", icon: "⌕" },
  { id: "library", label: "Треки", icon: "♪" },
  { id: "artists", label: "Артисты", icon: "✦" },
  { id: "playlists", label: "Списки", icon: "☰" },
  { id: "connections", label: "Сервисы", icon: "◈" },
];

export const App: Component = () => {
  const [route, setRoute] = createSignal<AppRoute>("library");
  const [appearanceOpen, setAppearanceOpen] = createSignal(false);

  onMount(() => {
    const cleanupTheme = initThemeEnvironment();

    void Promise.all([
      loadAccounts(),
      loadInitialLibrary(),
      refreshPlayerState(),
    ]);

    let disposed = false;
    const unlistenFns: Array<() => void> = [];
    const registerListener = (promise: Promise<() => void>) => {
      void promise.then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlistenFns.push(fn);
        }
      });
    };

    registerListener(tauriApi.onPlayerStateChanged(applyPlayerEvent));
    registerListener(
      tauriApi.onSessionExpired((evt) => markSessionExpired(evt.provider)),
    );
    registerListener(tauriApi.onBrowserAuthCompleted(applyBrowserAuthResult));
    registerListener(
      tauriApi.onLibraryIndexed((evt) => {
        void applyLibraryIndexed(evt);
        void loadAccounts();
      }),
    );
    registerListener(
      tauriApi.onLibrarySyncFinished((evt) => {
        applyLibrarySyncFinished(evt);
      }),
    );
    registerListener(
      tauriApi.onSyncQueueUpdated((evt) => {
        void applySyncQueueProgress(evt);
      }),
    );

    onCleanup(() => {
      disposed = true;
      cleanupTheme();
      for (const unlisten of unlistenFns) {
        unlisten();
      }
    });
  });

  return (
    <div class="relative flex h-dvh flex-col overflow-hidden text-text-primary">
      <LiveBackdrop />

      {/* Cover Screen Compact Mode (height < 480px, Estate Design System §9) */}
      <Show
        when={!isCoverScreen()}
        fallback={
          <div class="relative z-10 flex h-full flex-col gap-2 p-2.5">
            <div class="flex h-[30px] items-center justify-between px-1">
              <span class="chrome-text truncate text-xs font-semibold">
                {playerState.currentTrack?.title ?? "Межгалактическое радио"}
              </span>
              <Show when={playerState.activeProvider}>
                {(prov) => <ProviderBadge provider={prov()} active />}
              </Show>
            </div>

            <div class="grid flex-1 grid-cols-2 gap-2">
              <GlassSurface interactive class="flex flex-col justify-between rounded-[20px] p-3">
                <span class="font-mono text-[10px] uppercase text-text-secondary">
                  Плеер
                </span>
                <button
                  type="button"
                  onClick={() => {
                    hapticTap();
                    void togglePause();
                  }}
                  class="glass-fab min-h-10 rounded-[14px] px-3 text-xs font-semibold"
                >
                  {playerState.status === "playing" ? "Пауза" : "Играть"}
                </button>
              </GlassSurface>

              <GlassSurface interactive class="flex flex-col justify-between rounded-[20px] p-3">
                <span class="font-mono text-[10px] uppercase text-text-secondary">
                  Переключение
                </span>
                <div class="flex gap-1.5">
                  <button
                    type="button"
                    onClick={() => {
                      hapticTap();
                      void previousTrack();
                    }}
                    class="min-h-10 flex-1 rounded-[14px] border border-border-subtle bg-bg-surface/60 text-xs"
                  >
                    ⏮
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      hapticTap();
                      void nextTrack();
                    }}
                    class="min-h-10 flex-1 rounded-[14px] border border-border-subtle bg-bg-surface/60 text-xs"
                  >
                    ⏭
                  </button>
                </div>
              </GlassSurface>

              <For each={libraryState.likedTracks.slice(0, 2)}>
                {(track, idx) => (
                  <GlassSurface
                    interactive
                    class="flex flex-col justify-between rounded-[20px] p-3"
                  >
                    <button
                      type="button"
                      onClick={() => {
                        hapticTap();
                        void playTracks(libraryState.likedTracks, idx(), null);
                      }}
                      class="flex h-full flex-col justify-between text-left"
                    >
                      <div class="estate-card-title line-clamp-2 font-semibold text-text-primary">
                        {track.title}
                      </div>
                      <div class="truncate text-[11px] text-text-secondary">
                        {track.artistNames}
                      </div>
                    </button>
                  </GlassSurface>
                )}
              </For>
            </div>
          </div>
        }
      >
        <div class="relative z-10 flex min-h-0 flex-1">
          <Sidebar
            activeRoute={route()}
            playlists={libraryState.playlists}
            onNavigate={setRoute}
            onSelectPlaylist={(playlistId) => {
              void selectPlaylist(playlistId);
              setRoute("playlists");
            }}
            onOpenAppearance={() => setAppearanceOpen(true)}
          />

          <main class="min-w-0 flex-1 overflow-y-auto px-3 pb-4 pt-3 sm:px-6 sm:pt-5">
            {/* Mobile compact glass header with Appearance button */}
            <div class="mb-3 flex items-center justify-between lg:hidden">
              <div class="flex items-center gap-2.5">
                <span class="brand-ring inline-flex h-8 w-8 items-center justify-center rounded-full bg-gradient-to-br from-sky-400 via-indigo-500 to-violet-600 text-[11px] font-bold text-white shadow-[0_0_16px_rgba(56,189,248,0.5)]">
                  IR
                </span>
                <span class="chrome-text text-sm font-semibold tracking-tight">
                  Межгалактическое радио
                </span>
              </div>
              <button
                type="button"
                aria-label="Оформление"
                onClick={() => {
                  hapticTap();
                  setAppearanceOpen(true);
                }}
                class="glass-lightweight inline-flex min-h-10 items-center gap-1.5 rounded-[14px] border border-border-subtle px-3 text-xs font-medium text-text-primary"
              >
                <span>✦</span>
                <span>Стиль</span>
              </button>
            </div>

            {/* Global dismissible library error toast */}
            <Show when={libraryState.error}>
              {(errMsg) => (
                <div
                  role="alert"
                  class="mb-4 flex items-center justify-between gap-3 rounded-[18px] border border-rose-400/40 bg-rose-500/15 px-4 py-2.5 text-xs text-rose-100 backdrop-blur-md"
                >
                  <span>{errMsg()}</span>
                  <button
                    type="button"
                    onClick={() => clearLibraryError()}
                    class="rounded-[10px] border border-rose-300/30 px-2 py-0.5 text-[11px] hover:bg-rose-500/20"
                  >
                    Скрыть
                  </button>
                </div>
              )}
            </Show>

            <div class="estate-enter">
              <Switch fallback={<LibraryPage />}>
                <Match when={route() === "search"}>
                  <SearchPage />
                </Match>
                <Match when={route() === "library"}>
                  <LibraryPage />
                </Match>
                <Match when={route() === "playlists"}>
                  <PlaylistsPage />
                </Match>
                <Match when={route() === "artists"}>
                  <ArtistsPage />
                </Match>
                <Match when={route() === "connections"}>
                  <ConnectionsPage />
                </Match>
              </Switch>
            </div>
          </main>

          {/* Desktop Right Playback Queue Panel */}
          <aside class="hidden xl:flex xl:w-76 xl:shrink-0 xl:flex-col p-3 pl-0">
            <GlassSurface strong class="flex h-full flex-col rounded-[26px] p-4">
              <div class="flex items-center justify-between">
                <h2 class="text-xs font-semibold uppercase tracking-wider text-text-secondary">
                  Очередь воспроизведения
                </h2>
                <span class="rounded-[8px] bg-bg-base/45 px-2 py-0.5 font-mono text-[11px] text-text-secondary">
                  {playerState.queueTracks?.length ?? 0}
                </span>
              </div>
              <div class="mt-3 flex-1 space-y-2 overflow-y-auto pr-0.5">
                <For
                  each={playerState.queueTracks ?? []}
                  fallback={
                    <p class="text-xs leading-relaxed text-text-secondary">
                      Выберите трек или плейлист, чтобы сформировать единую межсервисную очередь.
                    </p>
                  }
                >
                  {(track, index) => {
                    const isCurrent = () => playerState.currentIndex === index();
                    return (
                      <button
                        type="button"
                        onClick={() => {
                          hapticTap();
                          void playTracks(
                            playerState.queueTracks ?? [],
                            index(),
                            null,
                          );
                        }}
                        class={`flex w-full flex-col gap-1.5 rounded-[16px] border px-3 py-2.5 text-left transition-all ${
                          isCurrent()
                            ? "glass-chip-active"
                            : "border-border-subtle bg-bg-surface/40 hover:bg-bg-hover/60"
                        }`}
                      >
                        <div
                          class={`truncate text-xs font-semibold ${
                            isCurrent() ? "text-accent-sky" : "text-text-primary"
                          }`}
                        >
                          {track.title}
                        </div>
                        <div class="flex items-center justify-between gap-2">
                          <span class="truncate text-[11px] text-text-secondary">
                            {track.artistNames}
                          </span>
                          <div class="flex shrink-0 gap-1">
                            <For each={track.sources}>
                              {(src) => (
                                <ProviderBadge
                                  provider={src.provider}
                                  active={
                                    isCurrent() &&
                                    playerState.activeProvider === src.provider
                                  }
                                />
                              )}
                            </For>
                          </div>
                        </div>
                      </button>
                    );
                  }}
                </For>
              </div>
            </GlassSurface>
          </aside>
        </div>

        <PlayerBar
          state={playerState}
          error={playbackError()}
          ytNeedsInteraction={ytNeedsInteraction()}
          onUnblockYt={unblockYtAudio}
          onSelectSource={(trackId, provider) => {
            void selectTrackSource(trackId, provider);
          }}
          onTogglePause={() => {
            void togglePause();
          }}
          onPrevious={() => {
            void previousTrack();
          }}
          onNext={() => {
            void nextTrack();
          }}
          onSeek={(ms) => {
            void seekTo(ms);
          }}
          onVolumeChange={(v) => {
            void updateVolume(v);
          }}
        />

        {/* Mobile bottom frosted navigation (56px, all 5 screens accessible) */}
        <nav
          aria-label="Мобильная навигация"
          class="relative z-20 px-2 pb-2 lg:hidden"
        >
          <GlassSurface
            strong
            lightweight
            class="grid h-14 grid-cols-5 rounded-[20px] px-1"
          >
            <For each={MOBILE_TABS}>
              {(tab) => (
                <button
                  type="button"
                  onClick={() => {
                    hapticTap();
                    setRoute(tab.id);
                  }}
                  class={`flex min-h-11 flex-col items-center justify-center gap-0.5 rounded-[14px] text-[11px] font-medium transition-all ${
                    route() === tab.id
                      ? "text-accent-sky"
                      : "text-text-secondary hover:text-text-primary"
                  }`}
                >
                  <span class="text-sm leading-none">{tab.icon}</span>
                  <span class="truncate">{tab.label}</span>
                </button>
              )}
            </For>
          </GlassSurface>
        </nav>
      </Show>

      <AppearanceSheet
        open={appearanceOpen()}
        onClose={() => setAppearanceOpen(false)}
      />
    </div>
  );
};

export default App;
