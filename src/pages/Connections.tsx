import { For, type Component } from "solid-js";
import { PROVIDER_META, type ProviderId } from "../api/types";
import { ProviderBadge } from "../components/ProviderBadge";
import { accountsState } from "../stores/accountsStore";

const ALL_PROVIDERS: ReadonlyArray<ProviderId> = [
  "yandex",
  "vk",
  "ytmusic",
  "spotify",
  "soundcloud",
  "apple",
];

export const ConnectionsPage: Component = () => {
  const findAccount = (provider: ProviderId) =>
    accountsState.accounts.find((acc) => acc.provider === provider);

  return (
    <section class="flex flex-col gap-4">
      <header>
        <h1 class="text-xl font-semibold text-text-primary">Подключения</h1>
        <p class="text-sm text-text-secondary">
          Управление 6 стриминговыми платформами. Токены хранятся только в системном Keyring / Keystore.
        </p>
      </header>

      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
        <For each={ALL_PROVIDERS}>
          {(provider) => {
            const meta = () => PROVIDER_META[provider];
            const account = () => findAccount(provider);
            return (
              <article class="flex flex-col justify-between gap-4 rounded-xl border border-border-subtle bg-bg-surface p-4">
                <div class="flex items-start justify-between gap-3">
                  <div>
                    <h2 class="text-base font-medium text-text-primary">
                      {meta().label}
                    </h2>
                    <p class="mt-1 text-xs text-text-secondary">
                      {account()?.displayName ?? "Не подключен"}
                    </p>
                  </div>
                  <ProviderBadge
                    provider={provider}
                    active={account()?.status === "active"}
                  />
                </div>

                <div class="flex items-center justify-between border-t border-border-subtle pt-3">
                  <span class="font-mono text-xs text-text-secondary">
                    {account()?.status ?? "disconnected"}
                  </span>
                  <button
                    type="button"
                    disabled
                    title="Авторизация провайдеров добавляется на этапе 2"
                    class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-3 text-xs font-medium text-text-secondary opacity-70"
                  >
                    Этап 2
                  </button>
                </div>
              </article>
            );
          }}
        </For>
      </div>
    </section>
  );
};
