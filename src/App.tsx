import {
  createSignal,
  For,
  Match,
  onCleanup,
  onMount,
  Switch,
  type Component,
} from "solid-js";
import { tauriApi } from "./api/tauri";
import { PlayerBar } from "./components/PlayerBar";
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
  applySyncQueueProgress,
  libraryState,
  loadInitialLibrary,
  selectPlaylist,
} from "./stores/libraryStore";
import {
  applyPlayerEvent,
  playerState,
  refreshPlayerState,
  updateVolume,
} from "./stores/playerStore";

const MOBILE_TABS: ReadonlyArray<{ id: AppRoute; label: string }> = [
  { id: "search", label: "Поиск" },
  { id: "library", label: "Медиатека" },
  { id: "playlists", label: "Плейлисты" },
  { id: "connections", label: "Сервисы" },
];

export const App: Component = () => {
  const [route, setRoute] = createSignal<AppRoute>("library");

  onMount(() => {
    void Promise.all([
      loadAccounts(),
      loadInitialLibrary(),
      refreshPlayerState(),
    ]);

    const unlistenFns: Array<() => void> = [];
    void tauriApi.onPlayerStateChanged(applyPlayerEvent).then((fn) => {
      unlistenFns.push(fn);
    });
    void tauriApi
      .onSessionExpired((evt) => markSessionExpired(evt.provider))
      .then((fn) => {
        unlistenFns.push(fn);
      });
    void tauriApi
      .onBrowserAuthCompleted(applyBrowserAuthResult)
      .then((fn) => {
        unlistenFns.push(fn);
      });
    void tauriApi
      .onLibraryIndexed((evt) => {
        void applyLibraryIndexed(evt);
        void loadAccounts();
      })
      .then((fn) => {
        unlistenFns.push(fn);
      });
    void tauriApi
      .onSyncQueueUpdated((evt) => {
        void applySyncQueueProgress(evt);
      })
      .then((fn) => {
        unlistenFns.push(fn);
      });

    onCleanup(() => {
      for (const unlisten of unlistenFns) {
        unlisten();
      }
    });
  });

  return (
    <div class="flex h-dvh flex-col bg-bg-base text-text-primary">
      <div class="flex min-h-0 flex-1">
        <Sidebar
          activeRoute={route()}
          playlists={libraryState.playlists}
          onNavigate={setRoute}
          onSelectPlaylist={(playlistId) => {
            void selectPlaylist(playlistId);
            setRoute("playlists");
          }}
        />

        <main class="min-w-0 flex-1 overflow-y-auto p-4 sm:p-6">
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
        </main>

        <aside class="hidden xl:flex xl:w-72 xl:shrink-0 xl:flex-col border-l border-border-subtle bg-bg-surface p-4">
          <h2 class="text-xs font-medium uppercase tracking-wider text-text-secondary">
            Очередь воспроизведения
          </h2>
          <p class="mt-3 text-xs text-text-secondary">
            Выберите трек или плейлист, чтобы сформировать единую межсервисную очередь.
          </p>
        </aside>
      </div>

      <PlayerBar
        state={playerState}
        onVolumeChange={(v) => {
          void updateVolume(v);
        }}
      />

      {/* Mobile bottom navigation (56px, 4 tabs) */}
      <nav
        aria-label="Мобильная навигация"
        class="grid h-14 grid-cols-4 border-t border-border-subtle bg-bg-surface lg:hidden"
      >
        <For each={MOBILE_TABS}>
          {(tab) => (
            <button
              type="button"
              onClick={() => setRoute(tab.id)}
              class={`flex min-h-11 items-center justify-center text-xs font-medium transition-colors ${
                route() === tab.id
                  ? "text-accent-sky"
                  : "text-text-secondary hover:text-text-primary"
              }`}
            >
              {tab.label}
            </button>
          )}
        </For>
      </nav>
    </div>
  );
};

export default App;
