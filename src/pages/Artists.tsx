import { createMemo, createSignal, For, Show, type Component } from "solid-js";
import {
  PROVIDER_META,
  type ArtistSyncStatus,
  type ExternalArtist,
  type ProviderId,
} from "../api/types";
import { GlassSurface } from "../components/GlassSurface";
import { ProviderBadge } from "../components/ProviderBadge";
import {
  libraryState,
  linkArtistSource,
  runSyncQueue,
  searchArtistCandidates,
  syncLibrary,
  toggleArtistLike,
} from "../stores/libraryStore";
import { hapticLongPress, hapticSuccess, hapticTap } from "../utils/haptics";

const PROVIDER_ORDER: ReadonlyArray<ProviderId> = [
  "yandex",
  "vk",
  "ytmusic",
  "spotify",
  "soundcloud",
  "apple",
];

function syncStatusLabel(status: ArtistSyncStatus): string {
  switch (status) {
    case "synced":
      return "синхр.";
    case "pending":
      return "в очереди";
    case "not_found":
      return "не найден";
    case "needs_manual_link":
      return "выбор вручную";
  }
}

export const ArtistsPage: Component = () => {
  const [selectedProvider, setSelectedProvider] = createSignal<
    ProviderId | "all"
  >("all");
  const [linkingArtistId, setLinkingArtistId] = createSignal<string | null>(
    null,
  );
  const [linkProvider, setLinkProvider] = createSignal<ProviderId>("vk");
  const [manualIdInput, setManualIdInput] = createSignal("");
  const [candidates, setCandidates] = createSignal<ExternalArtist[]>([]);
  const [searchingCandidates, setSearchingCandidates] = createSignal(false);

  const filteredArtists = createMemo(() => {
    const target = selectedProvider();
    if (target === "all") {
      return libraryState.artists;
    }
    return libraryState.artists.filter((a) =>
      a.sources.some((s) => s.provider === target),
    );
  });

  const openManualLink = (
    artistId: string,
    defaultProvider: ProviderId = "vk",
  ) => {
    setLinkingArtistId(artistId);
    setLinkProvider(defaultProvider);
    setManualIdInput("");
    setCandidates([]);
  };

  const handleFindCandidates = async (artistName: string) => {
    setSearchingCandidates(true);
    try {
      const found = await searchArtistCandidates(linkProvider(), artistName);
      setCandidates(found);
    } finally {
      setSearchingCandidates(false);
    }
  };

  return (
    <section class="flex flex-col gap-5">
      <header class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 class="chrome-text estate-heading text-2xl font-bold tracking-tight">
            Артисты
          </h1>
          <p class="chrome-text-muted text-sm">
            Кросс-сервисные подписки, статус очереди синхронизации и ручная привязка
          </p>
        </div>

        <div class="flex flex-wrap items-center gap-2">
          <button
            type="button"
            disabled={libraryState.isSyncing}
            onClick={() => {
              hapticTap();
              void syncLibrary(null);
            }}
            class="glass-lightweight min-h-10 rounded-[14px] border border-border-subtle px-3.5 text-xs font-medium text-text-primary hover:bg-bg-hover/60 disabled:opacity-50"
          >
            {libraryState.isSyncing ? "Импорт..." : "Обновить из сервисов"}
          </button>
          <button
            type="button"
            onClick={() => {
              hapticTap();
              void runSyncQueue();
            }}
            class="glass-fab min-h-10 rounded-[16px] px-4 text-xs font-semibold"
          >
            Прогнать очередь
          </button>
        </div>
      </header>

      <Show
        when={
          libraryState.syncProgress.pending > 0 ||
          libraryState.syncProgress.processing > 0 ||
          libraryState.syncProgress.failed > 0
        }
      >
        <GlassSurface
          lightweight
          class="rounded-[16px] px-4 py-2.5 font-mono text-xs text-text-primary"
        >
          Очередь кросс-лайков: ожидание={libraryState.syncProgress.pending} | в
          работе={libraryState.syncProgress.processing} | ошибки=
          {libraryState.syncProgress.failed}
        </GlassSurface>
      </Show>

      {/* Фильтр по площадкам */}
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
          Все ({libraryState.artists.length})
        </button>
        <For each={PROVIDER_ORDER}>
          {(pid) => {
            const count = () =>
              libraryState.artists.filter((a) =>
                a.sources.some((s) => s.provider === pid),
              ).length;
            return (
              <button
                type="button"
                onClick={() => {
                  hapticTap();
                  setSelectedProvider(pid);
                }}
                class={`flex min-h-10 items-center gap-1.5 rounded-[14px] border px-3 font-mono text-xs transition-all ${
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
                <span>
                  {PROVIDER_META[pid].code} ({count()})
                </span>
              </button>
            );
          }}
        </For>
      </div>

      <div class="grid grid-cols-1 gap-3.5 sm:grid-cols-2 lg:grid-cols-3">
        <For
          each={filteredArtists()}
          fallback={
            <GlassSurface class="col-span-full rounded-[24px] px-5 py-10 text-center text-sm text-text-secondary">
              Артисты появятся после подключения аккаунтов и синхронизации медиатеки.
            </GlassSurface>
          }
        >
          {(artist) => {
            const isLinking = () => linkingArtistId() === artist.id;
            return (
              <GlassSurface
                interactive
                class="flex flex-col justify-between gap-3.5 rounded-[24px] p-4"
              >
                <div class="flex flex-col gap-3">
                  <div class="flex items-center justify-between gap-2.5">
                    <div class="flex min-w-0 items-center gap-2.5">
                      <Show
                        when={artist.avatarUrl}
                        fallback={
                          <div class="brand-ring flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-gradient-to-br from-sky-500/30 to-indigo-500/30 font-mono text-xs font-bold text-text-primary">
                            {artist.name.slice(0, 2).toUpperCase()}
                          </div>
                        }
                      >
                        {(avatar) => (
                          <img
                            src={avatar()}
                            alt={artist.name}
                            loading="lazy"
                            class="brand-ring h-10 w-10 shrink-0 rounded-full object-cover"
                          />
                        )}
                      </Show>
                      <h2 class="estate-card-title truncate font-semibold text-text-primary">
                        {artist.name}
                      </h2>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        hapticLongPress();
                        void toggleArtistLike(
                          artist.id,
                          !artist.isLiked,
                          true,
                        );
                      }}
                      class={`min-h-9 shrink-0 rounded-[12px] border px-2.5 text-xs font-semibold transition-all ${
                        artist.isLiked
                          ? "glass-chip-active text-accent-sky"
                          : "border-border-subtle bg-bg-surface/50 text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                      }`}
                    >
                      {artist.isLiked ? "♥ На всех" : "♡ Лайк"}
                    </button>
                  </div>

                  <div class="flex flex-wrap gap-1.5">
                    <For each={artist.sources}>
                      {(source) => (
                        <div class="flex items-center gap-1 rounded-[10px] border border-border-subtle bg-bg-base/40 px-1.5 py-0.5">
                          <ProviderBadge
                            provider={source.provider}
                            active={source.isLikedRemote}
                            onSelect={(p) => openManualLink(artist.id, p)}
                          />
                          <span class="font-mono text-[10px] text-text-secondary">
                            {syncStatusLabel(source.syncStatus)}
                          </span>
                        </div>
                      )}
                    </For>
                  </div>
                </div>

                <div class="flex items-center justify-between border-t border-border-subtle pt-2.5">
                  <button
                    type="button"
                    onClick={() => {
                      hapticTap();
                      if (isLinking()) {
                        setLinkingArtistId(null);
                      } else {
                        openManualLink(artist.id, "vk");
                      }
                    }}
                    class="text-xs font-medium text-text-secondary transition-colors hover:text-text-primary"
                  >
                    {isLinking() ? "Закрыть привязку" : "Привязать вручную"}
                  </button>
                </div>

                <Show when={isLinking()}>
                  <div class="flex flex-col gap-2 rounded-[16px] border border-border-subtle bg-bg-base/55 p-3">
                    <div class="flex gap-2">
                      <select
                        value={linkProvider()}
                        onChange={(e) =>
                          setLinkProvider(e.currentTarget.value as ProviderId)
                        }
                        class="min-h-9 rounded-[12px] border border-border-subtle bg-bg-surface/80 px-2 text-xs text-text-primary"
                      >
                        <For each={PROVIDER_ORDER}>
                          {(pid) => (
                            <option value={pid}>
                              {PROVIDER_META[pid].label}
                            </option>
                          )}
                        </For>
                      </select>
                      <button
                        type="button"
                        disabled={searchingCandidates()}
                        onClick={() => {
                          void handleFindCandidates(artist.name);
                        }}
                        class="glass-fab min-h-9 flex-1 rounded-[12px] px-2.5 text-xs font-semibold disabled:opacity-50"
                      >
                        {searchingCandidates() ? "Поиск..." : "Найти"}
                      </button>
                    </div>

                    <Show when={candidates().length > 0}>
                      <div class="flex max-h-32 flex-col gap-1 overflow-y-auto">
                        <For each={candidates()}>
                          {(cand) => (
                            <button
                              type="button"
                              onClick={() => {
                                void linkArtistSource(
                                  artist.id,
                                  cand.provider,
                                  cand.externalId,
                                ).then(() => {
                                  hapticSuccess();
                                  setLinkingArtistId(null);
                                });
                              }}
                              class="flex items-center justify-between rounded-[10px] border border-border-subtle bg-bg-surface/60 px-2.5 py-1.5 text-left text-xs text-text-primary hover:bg-bg-hover"
                            >
                              <span class="truncate">{cand.name}</span>
                              <span class="ml-2 font-mono text-[10px] text-text-secondary">
                                {cand.externalId}
                              </span>
                            </button>
                          )}
                        </For>
                      </div>
                    </Show>

                    <div class="flex gap-2">
                      <input
                        type="text"
                        value={manualIdInput()}
                        onInput={(e) => setManualIdInput(e.currentTarget.value)}
                        placeholder="Или externalId вручную..."
                        class="min-h-9 flex-1 rounded-[12px] border border-border-subtle bg-bg-surface/70 px-2.5 text-xs text-text-primary"
                      />
                      <button
                        type="button"
                        onClick={() => {
                          const extId = manualIdInput().trim();
                          if (extId) {
                            void linkArtistSource(
                              artist.id,
                              linkProvider(),
                              extId,
                            ).then(() => {
                              hapticSuccess();
                              setLinkingArtistId(null);
                            });
                          }
                        }}
                        class="min-h-9 rounded-[12px] border border-border-subtle bg-bg-surface/70 px-3 text-xs text-text-primary hover:bg-bg-hover"
                      >
                        Ок
                      </button>
                    </div>
                  </div>
                </Show>
              </GlassSurface>
            );
          }}
        </For>
      </div>
    </section>
  );
};
