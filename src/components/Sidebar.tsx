import { For, type Component } from "solid-js";
import type { PlaylistDto } from "../api/types";
import { hapticTap } from "../utils/haptics";
import { GlassSurface } from "./GlassSurface";

export type AppRoute = "search" | "library" | "playlists" | "artists" | "connections";

export interface SidebarProps {
  activeRoute: AppRoute;
  playlists: PlaylistDto[];
  onNavigate: (route: AppRoute) => void;
  onSelectPlaylist?: (playlistId: string) => void;
  onOpenAppearance?: () => void;
}

const NAV_ITEMS: ReadonlyArray<{ id: AppRoute; label: string; icon: string }> = [
  { id: "search", label: "Поиск", icon: "⌕" },
  { id: "library", label: "Медиатека", icon: "♪" },
  { id: "artists", label: "Артисты", icon: "✦" },
  { id: "playlists", label: "Плейлисты", icon: "☰" },
  { id: "connections", label: "Подключения", icon: "◈" },
];

export const Sidebar: Component<SidebarProps> = (props) => {
  return (
    <aside class="hidden lg:flex lg:w-64 lg:shrink-0 lg:flex-col p-3 pr-0">
      <GlassSurface
        strong
        class="flex h-full flex-col rounded-[26px]"
      >
        <div class="flex h-16 items-center gap-3 border-b border-border-subtle px-4">
          <span class="brand-ring inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-gradient-to-br from-sky-400 via-indigo-500 to-violet-600 text-xs font-bold text-white shadow-[0_0_18px_rgba(56,189,248,0.55)]">
            IR
          </span>
          <div class="min-w-0">
            <div class="truncate text-sm font-semibold tracking-tight text-text-primary">
              Межгалактическое радио
            </div>
            <div class="font-mono text-[10px] uppercase tracking-widest text-text-secondary">
              Liquid Audio Core
            </div>
          </div>
        </div>

        <nav aria-label="Основная навигация" class="flex flex-col gap-1.5 p-3">
          <For each={NAV_ITEMS}>
            {(item) => (
              <button
                type="button"
                onClick={() => {
                  hapticTap();
                  props.onNavigate(item.id);
                }}
                class={`flex min-h-11 items-center gap-3 rounded-[16px] border px-3.5 text-left text-sm font-medium transition-all ${
                  props.activeRoute === item.id
                    ? "glass-chip-active"
                    : "border-transparent text-text-secondary hover:border-border-subtle hover:bg-bg-hover/60 hover:text-text-primary"
                }`}
              >
                <span class="w-4 text-center text-sm opacity-90">{item.icon}</span>
                <span class="truncate">{item.label}</span>
              </button>
            )}
          </For>
        </nav>

        <div class="mt-1 flex-1 overflow-y-auto border-t border-border-subtle px-3 py-3">
          <div class="mb-2 px-2 text-[11px] font-semibold uppercase tracking-wider text-text-secondary">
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
                    hapticTap();
                    if (props.onSelectPlaylist) {
                      props.onSelectPlaylist(playlist.id);
                    } else {
                      props.onNavigate("playlists");
                    }
                  }}
                  class="flex min-h-10 items-center justify-between rounded-[14px] px-2.5 py-1.5 text-left text-xs text-text-secondary transition-colors hover:bg-bg-hover/60 hover:text-text-primary"
                >
                  <span class="truncate">{playlist.title}</span>
                  <span class="ml-2 rounded-[8px] bg-bg-base/40 px-1.5 py-0.5 font-mono text-[10px] text-text-secondary">
                    {playlist.itemCount}
                  </span>
                </button>
              )}
            </For>
          </div>
        </div>

        <div class="border-t border-border-subtle p-3">
          <button
            type="button"
            onClick={() => {
              hapticTap();
              props.onOpenAppearance?.();
            }}
            class="flex min-h-11 w-full items-center justify-between rounded-[16px] border border-border-subtle bg-bg-surface/40 px-3.5 text-xs font-medium text-text-primary transition-colors hover:bg-bg-hover/70"
          >
            <span>Оформление</span>
            <span class="font-mono text-[11px] text-accent-sky">Liquid ✦</span>
          </button>
        </div>
      </GlassSurface>
    </aside>
  );
};
