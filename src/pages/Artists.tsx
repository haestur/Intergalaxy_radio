import { For, type Component } from "solid-js";
import { ProviderBadge } from "../components/ProviderBadge";
import { libraryState } from "../stores/libraryStore";

export const ArtistsPage: Component = () => {
  return (
    <section class="flex flex-col gap-4">
      <header>
        <h1 class="text-xl font-semibold text-text-primary">Артисты</h1>
        <p class="text-sm text-text-secondary">
          Кросс-сервисные подписки и статус синхронизации лайков
        </p>
      </header>

      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
        <For
          each={libraryState.artists}
          fallback={
            <div class="col-span-full rounded-xl border border-border-subtle bg-bg-surface px-4 py-10 text-center text-sm text-text-secondary">
              Артисты появятся после подключения аккаунтов и синхронизации медиатеки.
            </div>
          }
        >
          {(artist) => (
            <article class="flex flex-col gap-3 rounded-xl border border-border-subtle bg-bg-surface p-4">
              <div class="flex items-center justify-between gap-2">
                <h2 class="truncate text-base font-medium text-text-primary">
                  {artist.name}
                </h2>
                <span class="font-mono text-xs text-accent-sky">
                  {artist.isLiked ? "LIKED" : "LOCAL"}
                </span>
              </div>
              <div class="flex flex-wrap gap-1.5">
                <For each={artist.sources}>
                  {(source) => (
                    <ProviderBadge
                      provider={source.provider}
                      active={source.isLikedRemote}
                    />
                  )}
                </For>
              </div>
            </article>
          )}
        </For>
      </div>
    </section>
  );
};
