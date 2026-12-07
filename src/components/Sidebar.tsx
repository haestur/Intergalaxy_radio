import { For, type Component } from "solid-js";
import type { PlaylistDto } from "../api/types";

export type AppRoute = "search" | "library" | "playlists" | "artists" | "connections";

export interface SidebarProps {
  activeRoute: AppRoute;
  playlists: PlaylistDto[];
  onNavigate: (route: AppRoute) => void;
  onSelectPlaylist?: (playlistId: string) => void;
}

const NAV_ITEMS: ReadonlyArray<{ id: AppRoute; label: string }> = [
  { id: "search", label: "Поиск" },
  { id: "library", label: "Медиатека" },
  { id: "artists", label: "Артисты" },
  { id: "playlists", label: "Плейлисты" },
  { id: "connections", label: "Подключения" },
];

export const Sidebar: Component<SidebarProps> = (props) => {
  return (
    <aside class="hidden lg:flex lg:w-60 lg:shrink-0 lg:flex-col border-r border-border-subtle bg-bg-surface">
      <div class="flex h-14 items-center gap-2.5 border-b border-border-subtle px-4">
        <span class="inline-flex h-2.5 w-2.5 rounded-full bg-accent-sky shadow-[0_0_10px_#38BDF8]" />
        <span class="truncate text-sm font-semibold tracking-tight text-text-primary">
          Межгалактическое радио
        </span>
      </div>

      <nav aria-label="Основная навигация" class="flex flex-col gap-1 p-3">
        <For each={NAV_ITEMS}>
          {(item) => (
            <button
              type="button"
              onClick={() => props.onNavigate(item.id)}
              class={`flex min-h-11 items-center rounded-lg px-3 text-left text-sm font-medium transition-colors ${
                props.activeRoute === item.id
                  ? "bg-accent-primary/15 text-text-primary ring-1 ring-accent-primary/40"
                  : "text-text-secondary hover:bg-bg-hover hover:text-text-primary"
              }`}
            >
              {item.label}
            </button>
          )}
        </For>
      </nav>

      <div class="mt-2 flex-1 overflow-y-auto border-t border-border-subtle px-3 py-3">
        <div class="mb-2 px-2 text-xs font-medium uppercase tracking-wider text-text-secondary">
          Гибридные плейлисты
        </div>
        <div class="flex flex-col gap-1">
          <For
            each={props.playlists}
            fallback={
              <p class="px-2 py-1 text-xs text-text-secondary">
                Плейлистов пока нет
              </p>
            }
          >
            {(playlist) => (
              <button
                type="button"
                onClick={() => {
                  if (props.onSelectPlaylist) {
                    props.onSelectPlaylist(playlist.id);
                  } else {
                    props.onNavigate("playlists");
                  }
                }}
                class="flex min-h-10 items-center justify-between rounded-md px-2 py-1.5 text-left text-xs text-text-secondary transition-colors hover:bg-bg-hover hover:text-text-primary"
              >
                <span class="truncate">{playlist.title}</span>
                <span class="ml-2 font-mono text-[11px] text-text-secondary">
                  {playlist.itemCount}
                </span>
              </button>
            )}
          </For>
        </div>
      </div>
    </aside>
  );
};
