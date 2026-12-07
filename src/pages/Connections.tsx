import { createSignal, For, Show, type Component } from "solid-js";
import { PROVIDER_META, type AuthPayload, type ProviderId } from "../api/types";
import { ProviderBadge } from "../components/ProviderBadge";
import {
  accountsState,
  connectAccount,
  disconnectAccount,
} from "../stores/accountsStore";

const ALL_PROVIDERS: ReadonlyArray<{
  id: ProviderId;
  hint: string;
  supportsHeaders?: boolean;
}> = [
  { id: "yandex", hint: "OAuth-токен Яндекс ID" },
  { id: "vk", hint: "OAuth-токен VK с правами audio" },
  {
    id: "ytmusic",
    hint: "OAuth-токен или Cookie/Authorization заголовки",
    supportsHeaders: true,
  },
  { id: "spotify", hint: "OAuth-токен Spotify (Premium для Web Playback)" },
  { id: "soundcloud", hint: "OAuth-токен SoundCloud" },
  { id: "apple", hint: "Music User Token (и Developer JWT)" },
];

export const ConnectionsPage: Component = () => {
  const [editingProvider, setEditingProvider] =
    createSignal<ProviderId | null>(null);
  const [tokenInput, setTokenInput] = createSignal("");
  const [secondaryTokenInput, setSecondaryTokenInput] = createSignal("");
  const [headersInput, setHeadersInput] = createSignal("");
  const [useHeadersMode, setUseHeadersMode] = createSignal(false);

  const findAccount = (provider: ProviderId) =>
    accountsState.accounts.find((acc) => acc.provider === provider);

  const openConnectForm = (provider: ProviderId) => {
    setEditingProvider(provider);
    setTokenInput("");
    setSecondaryTokenInput("");
    setHeadersInput("");
    setUseHeadersMode(false);
  };

  const closeConnectForm = () => {
    setEditingProvider(null);
    setTokenInput("");
    setSecondaryTokenInput("");
    setHeadersInput("");
  };

  const parseHeaders = (raw: string): Record<string, string> => {
    const result: Record<string, string> = {};
    for (const line of raw.split(/\r?\n/)) {
      const idx = line.indexOf(":");
      if (idx > 0) {
        const key = line.slice(0, idx).trim();
        const val = line.slice(idx + 1).trim();
        if (key && val) {
          result[key] = val;
        }
      }
    }
    return result;
  };

  const submitConnect = async (provider: ProviderId, event: SubmitEvent) => {
    event.preventDefault();
    let payload: AuthPayload;
    if (useHeadersMode()) {
      const headers = parseHeaders(headersInput());
      if (Object.keys(headers).length === 0) return;
      payload = { kind: "sessionHeaders", headers };
    } else {
      const token = tokenInput().trim();
      if (!token) return;
      const secondary = secondaryTokenInput().trim();
      payload = {
        kind: "token",
        accessToken: token,
        refreshToken: secondary ? secondary : null,
      };
    }

    const connected = await connectAccount(provider, payload);
    if (connected) {
      closeConnectForm();
    }
  };

  return (
    <section class="flex flex-col gap-4">
      <header>
        <h1 class="text-xl font-semibold text-text-primary">Подключения</h1>
        <p class="text-sm text-text-secondary">
          Управление 6 стриминговыми платформами. Секреты сохраняются только в системном Keyring / Keystore.
        </p>
      </header>

      <Show when={accountsState.error}>
        {(err) => (
          <div
            role="alert"
            class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-4 py-3 text-xs text-rose-300"
          >
            {err()}
          </div>
        )}
      </Show>

      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
        <For each={ALL_PROVIDERS}>
          {(entry) => {
            const meta = () => PROVIDER_META[entry.id];
            const account = () => findAccount(entry.id);
            const isEditing = () => editingProvider() === entry.id;
            const isBusy = () => accountsState.connectingProvider === entry.id;
            const isExpired = () =>
              account()?.status === "expired" ||
              accountsState.expiredProviders.includes(entry.id);

            return (
              <article class="flex flex-col justify-between gap-4 rounded-xl border border-border-subtle bg-bg-surface p-4">
                <div class="flex items-start justify-between gap-3">
                  <div class="min-w-0">
                    <h2 class="text-base font-medium text-text-primary">
                      {meta().label}
                    </h2>
                    <p class="mt-1 truncate text-xs text-text-secondary">
                      {account()?.displayName ?? entry.hint}
                    </p>
                  </div>
                  <ProviderBadge
                    provider={entry.id}
                    active={account()?.status === "active" && !isExpired()}
                  />
                </div>

                <Show when={isEditing()}>
                  <form
                    onSubmit={(e) => {
                      void submitConnect(entry.id, e);
                    }}
                    class="flex flex-col gap-2 border-t border-border-subtle pt-3"
                  >
                    <Show when={entry.supportsHeaders}>
                      <label class="flex items-center gap-2 text-xs text-text-secondary">
                        <input
                          type="checkbox"
                          checked={useHeadersMode()}
                          onChange={(e) =>
                            setUseHeadersMode(e.currentTarget.checked)
                          }
                        />
                        Импорт сессионных заголовков
                      </label>
                    </Show>

                    <Show
                      when={useHeadersMode()}
                      fallback={
                        <>
                          <input
                            type="password"
                            autocomplete="off"
                            value={tokenInput()}
                            onInput={(e) => setTokenInput(e.currentTarget.value)}
                            placeholder="Токен доступа"
                            class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-3 text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-primary focus:outline-none"
                          />
                          <Show when={entry.id === "apple" || entry.id === "spotify"}>
                            <input
                              type="password"
                              autocomplete="off"
                              value={secondaryTokenInput()}
                              onInput={(e) =>
                                setSecondaryTokenInput(e.currentTarget.value)
                              }
                              placeholder={
                                entry.id === "apple"
                                  ? "Developer JWT (опционально)"
                                  : "Refresh token (опционально)"
                              }
                              class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-3 text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-primary focus:outline-none"
                            />
                          </Show>
                        </>
                      }
                    >
                      <textarea
                        rows={3}
                        value={headersInput()}
                        onInput={(e) => setHeadersInput(e.currentTarget.value)}
                        placeholder={"Cookie: ...\nAuthorization: ..."}
                        class="rounded-lg border border-border-subtle bg-bg-base p-2.5 font-mono text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-primary focus:outline-none"
                      />
                    </Show>

                    <div class="flex gap-2">
                      <button
                        type="submit"
                        disabled={isBusy()}
                        class="min-h-11 flex-1 rounded-lg bg-accent-primary px-3 text-xs font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-50"
                      >
                        {isBusy() ? "Проверка..." : "Сохранить"}
                      </button>
                      <button
                        type="button"
                        onClick={closeConnectForm}
                        class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-3 text-xs text-text-secondary hover:bg-bg-hover"
                      >
                        Отмена
                      </button>
                    </div>
                  </form>
                </Show>

                <div class="flex items-center justify-between border-t border-border-subtle pt-3">
                  <span
                    class={`font-mono text-xs ${
                      isExpired()
                        ? "text-amber-400"
                        : account()?.status === "active"
                          ? "text-accent-sky"
                          : "text-text-secondary"
                    }`}
                  >
                    {isExpired()
                      ? "expired"
                      : (account()?.status ?? "disconnected")}
                  </span>

                  <Show
                    when={account()}
                    fallback={
                      <button
                        type="button"
                        onClick={() => openConnectForm(entry.id)}
                        class="min-h-11 rounded-lg border border-accent-primary/50 bg-accent-primary/15 px-3 text-xs font-medium text-text-primary transition-colors hover:bg-accent-primary/25"
                      >
                        Подключить
                      </button>
                    }
                  >
                    <div class="flex gap-2">
                      <button
                        type="button"
                        onClick={() => openConnectForm(entry.id)}
                        class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-3 text-xs text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                      >
                        Обновить
                      </button>
                      <button
                        type="button"
                        disabled={isBusy()}
                        onClick={() => {
                          void disconnectAccount(entry.id);
                        }}
                        class="min-h-11 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 text-xs text-rose-300 hover:bg-rose-500/20 disabled:opacity-50"
                      >
                        Отключить
                      </button>
                    </div>
                  </Show>
                </div>
              </article>
            );
          }}
        </For>
      </div>
    </section>
  );
};
