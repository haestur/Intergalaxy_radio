import { createMemo, createSignal, For, Show, type Component } from "solid-js";
import {
  PROVIDER_META,
  type ArtistSyncStatus,
  type ExternalArtist,
  type ProviderId,
} from "../api/types";
import { ProviderBadge } from "../components/ProviderBadge";
import {
  libraryState,
  linkArtistSource,
  runSyncQueue,
  searchArtistCandidates,
  syncLibrary,
  toggleArtistLike,
} from "../stores/libraryStore";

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
    <section class="flex flex-col gap-4">
      <header class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 class="text-xl font-semibold text-text-primary">Артисты</h1>
          <p class="text-sm text-text-secondary">
            Кросс-сервисные подписки, статус очереди синхронизации и ручная привязка
          </p>
        </div>

        <div class="flex flex-wrap items-center gap-2">
          <button
            type="button"
            disabled={libraryState.isSyncing}
            onClick={() => {
              void syncLibrary(null);
            }}
            class="min-h-10 rounded-lg border border-border-subtle bg-bg-surface px-3 text-xs text-text-secondary hover:bg-bg-hover hover:text-text-primary disabled:opacity-50"
          >
            {libraryState.isSyncing ? "Импорт..." : "Обновить из сервисов"}
          </button>
          <button
            type="button"
            onClick={() => {
              void runSyncQueue();
            }}
            class="min-h-10 rounded-lg border border-accent-primary/50 bg-accent-primary/15 px-3 text-xs font-medium text-text-primary hover:bg-accent-primary/25"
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
        <div class="rounded-lg border border-border-subtle bg-bg-surface px-3.5 py-2 font-mono text-xs text-text-secondary">
          Очередь кросс-лайков: ожидание={libraryState.syncProgress.pending} | в
          работе={libraryState.syncProgress.processing} | ошибки=
          {libraryState.syncProgress.failed}
        </div>
      </Show>

      {/* Фильтр по площадкам */}
      <div class="flex flex-wrap gap-2">
        <button
          type="button"
          onClick={() => setSelectedProvider("all")}
          class={`min-h-10 rounded-lg border px-3 text-xs font-medium transition-colors ${
            selectedProvider() === "all"
              ? "border-accent-primary bg-accent-primary/20 text-text-primary"
              : "border-border-subtle bg-bg-surface text-text-secondary hover:bg-bg-hover hover:text-text-primary"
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
                onClick={() => setSelectedProvider(pid)}
                class={`rounded-lg border px-3 py-1.5 font-mono text-xs transition-colors ${
                  selectedProvider() === pid
                    ? "border-accent-sky bg-accent-sky/15 text-accent-sky"
                    : "border-border-subtle bg-bg-surface text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                }`}
              >
                {PROVIDER_META[pid].code} ({count()})
              </button>
            );
          }}
        </For>
      </div>

      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
        <For
          each={filteredArtists()}
          fallback={
            <div class="col-span-full rounded-xl border border-border-subtle bg-bg-surface px-4 py-10 text-center text-sm text-text-secondary">
              Артисты появятся после подключения аккаунтов и синхронизации медиатеки.
            </div>
          }
        >
          {(artist) => {
            const isLinking = () => linkingArtistId() === artist.id;
            return (
              <article class="flex flex-col justify-between gap-3 rounded-xl border border-border-subtle bg-bg-surface p-4">
                <div class="flex flex-col gap-2">
                  <div class="flex items-center justify-between gap-2">
                    <h2 class="truncate text-base font-medium text-text-primary">
                      {artist.name}
                    </h2>
                    <button
                      type="button"
                      onClick={() => {
                        void toggleArtistLike(
                          artist.id,
                          !artist.isLiked,
                          true,
                        );
                      }}
                      class={`min-h-9 shrink-0 rounded-lg border px-2.5 text-xs font-medium transition-colors ${
                        artist.isLiked
                          ? "border-accent-primary/60 bg-accent-primary/20 text-accent-sky"
                          : "border-border-subtle bg-bg-base text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                      }`}
                    >
                      {artist.isLiked ? "♥ На всех" : "♡ Лайк"}
                    </button>
                  </div>

                  <div class="flex flex-wrap gap-1.5">
                    <For each={artist.sources}>
                      {(source) => (
                        <div class="flex items-center gap-1 rounded border border-border-subtle bg-bg-base px-1.5 py-0.5">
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

                <div class="flex items-center justify-between border-t border-border-subtle pt-2">
                  <button
                    type="button"
                    onClick={() => {
                      if (isLinking()) {
                        setLinkingArtistId(null);
                      } else {
                        openManualLink(artist.id, "vk");
                      }
                    }}
                    class="text-xs text-text-secondary hover:text-text-primary"
                  >
                    {isLinking() ? "Закрыть привязку" : "Привязать вручную"}
                  </button>
                </div>

                <Show when={isLinking()}>
                  <div class="flex flex-col gap-2 rounded-lg border border-border-subtle bg-bg-base p-2.5">
                    <div class="flex gap-2">
                      <select
                        value={linkProvider()}
                        onChange={(e) =>
                          setLinkProvider(e.currentTarget.value as ProviderId)
                        }
                        class="min-h-9 rounded border border-border-subtle bg-bg-surface px-2 text-xs text-text-primary"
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
                        class="min-h-9 flex-1 rounded bg-accent-primary px-2.5 text-xs font-medium text-white hover:opacity-90 disabled:opacity-50"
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
                                ).then(() => setLinkingArtistId(null));
                              }}
                              class="flex items-center justify-between rounded border border-border-subtle bg-bg-surface px-2 py-1 text-left text-xs text-text-primary hover:bg-bg-hover"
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
                        class="min-h-9 flex-1 rounded border border-border-subtle bg-bg-surface px-2 text-xs text-text-primary"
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
                            ).then(() => setLinkingArtistId(null));
                          }
                        }}
                        class="min-h-9 rounded border border-border-subtle bg-bg-surface px-2.5 text-xs text-text-primary hover:bg-bg-hover"
                      >
                        Ок
                      </button>
                    </div>
                  </div>
                </Show>
              </article>
            );
          }}
        </For>
      </div>
    </section>
  );
};
