import { createSignal, For, onCleanup, Show, type Component } from "solid-js";
import { PROVIDER_META, type AuthPayload, type ProviderId } from "../api/types";
import { ProviderBadge } from "../components/ProviderBadge";
import {
  accountsState,
  connectAccount,
  disconnectAccount,
  runProviderDiagnostic,
  setPreferredProvider,
  startBrowserSignIn,
} from "../stores/accountsStore";

const ALL_PROVIDERS: ReadonlyArray<{
  id: ProviderId;
  hint: string;
  supportsHeaders?: boolean;
}> = [
  { id: "yandex", hint: "Вход через окно Яндекс ID или OAuth-токен" },
  { id: "vk", hint: "Вход через окно VK ID или токен audio" },
  {
    id: "ytmusic",
    hint: "Вход через Google-окно (куки и подпись подтянутся сами)",
    supportsHeaders: true,
  },
  { id: "spotify", hint: "OAuth PKCE (укажите Client ID) или токен" },
  { id: "soundcloud", hint: "Вход через окно SoundCloud или токен" },
  { id: "apple", hint: "Вход через music.apple.com (+ Developer JWT)" },
];

export const ConnectionsPage: Component = () => {
  const [editingProvider, setEditingProvider] =
    createSignal<ProviderId | null>(null);
  const [manualMode, setManualMode] = createSignal(false);
  const [tokenInput, setTokenInput] = createSignal("");
  const [secondaryTokenInput, setSecondaryTokenInput] = createSignal("");
  const [clientIdInput, setClientIdInput] = createSignal("");
  const [headersInput, setHeadersInput] = createSignal("");
  const [useHeadersMode, setUseHeadersMode] = createSignal(false);

  const clearSecretsInState = () => {
    setTokenInput("");
    setSecondaryTokenInput("");
    setHeadersInput("");
  };

  onCleanup(() => {
    clearSecretsInState();
  });

  const findAccount = (provider: ProviderId) =>
    accountsState.accounts.find((acc) => acc.provider === provider);

  const openPanel = (provider: ProviderId, manual: boolean) => {
    setEditingProvider(provider);
    setManualMode(manual);
    clearSecretsInState();
    setClientIdInput("");
    setUseHeadersMode(false);
  };

  const closePanel = () => {
    setEditingProvider(null);
    clearSecretsInState();
    setClientIdInput("");
  };

  const handleBrowserLogin = async (provider: ProviderId) => {
    if (provider === "spotify" || provider === "apple") {
      if (editingProvider() !== provider || manualMode()) {
        openPanel(provider, false);
        return;
      }
    }
    const clientId = clientIdInput().trim() || null;
    const devJwt = secondaryTokenInput().trim() || null;
    await startBrowserSignIn(provider, clientId, devJwt);
    clearSecretsInState();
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

  const submitManualConnect = async (
    provider: ProviderId,
    event: SubmitEvent,
  ) => {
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
    clearSecretsInState();
    if (connected) {
      closePanel();
    }
  };

  return (
    <section class="flex flex-col gap-4">
      <header>
        <h1 class="text-xl font-semibold text-text-primary">Подключения</h1>
        <p class="text-sm text-text-secondary">
          Войдите через встроенное инкогнито-окно браузера — все токены и персональные данные шифруются (ChaCha20-Poly1305) и хранятся в системном Keyring.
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
            const diagnostic = () => accountsState.diagnostics[entry.id];
            const isPreferred = () =>
              accountsState.preferredProvider === entry.id;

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
                  <div class="flex shrink-0 items-center gap-1.5">
                    <button
                      type="button"
                      aria-label={
                        isPreferred()
                          ? `Убрать ${meta().label} из предпочитаемых`
                          : `Сделать ${meta().label} предпочитаемым`
                      }
                      aria-pressed={isPreferred()}
                      title={
                        isPreferred()
                          ? "Предпочитаемый сервис по умолчанию (нажмите чтобы сбросить)"
                          : "Сделать предпочитаемым сервисом по умолчанию"
                      }
                      onClick={() => {
                        void setPreferredProvider(
                          isPreferred() ? null : entry.id,
                        );
                      }}
                      class={`inline-flex min-h-8 min-w-8 items-center justify-center rounded-md border text-sm transition-colors ${
                        isPreferred()
                          ? "border-amber-400/60 bg-amber-400/15 text-amber-300"
                          : "border-border-subtle bg-bg-base text-text-secondary hover:bg-bg-hover hover:text-amber-200"
                      }`}
                    >
                      {isPreferred() ? "★" : "☆"}
                    </button>
                    <ProviderBadge
                      provider={entry.id}
                      active={account()?.status === "active" && !isExpired()}
                    />
                  </div>
                </div>

                {/* Browser auth parameter prompt for Spotify (Client ID) / Apple (Developer JWT) */}
                <Show when={isEditing() && !manualMode()}>
                  <div class="flex flex-col gap-2 border-t border-border-subtle pt-3">
                    <Show when={entry.id === "spotify"}>
                      <input
                        type="text"
                        autocomplete="off"
                        value={clientIdInput()}
                        onInput={(e) => setClientIdInput(e.currentTarget.value)}
                        placeholder="Spotify Client ID"
                        class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-3 text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-primary focus:outline-none"
                      />
                    </Show>
                    <Show when={entry.id === "apple"}>
                      <input
                        type="password"
                        autocomplete="off"
                        value={secondaryTokenInput()}
                        onInput={(e) =>
                          setSecondaryTokenInput(e.currentTarget.value)
                        }
                        placeholder="Apple Developer JWT (опционально)"
                        class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-3 text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-primary focus:outline-none"
                      />
                    </Show>
                    <div class="flex gap-2">
                      <button
                        type="button"
                        disabled={isBusy()}
                        onClick={() => {
                          void startBrowserSignIn(
                            entry.id,
                            clientIdInput().trim() || null,
                            secondaryTokenInput().trim() || null,
                          );
                          clearSecretsInState();
                        }}
                        class="min-h-11 flex-1 rounded-lg bg-accent-primary px-3 text-xs font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-50"
                      >
                        {isBusy() ? "Ожидание входа..." : "Открыть окно входа"}
                      </button>
                      <button
                        type="button"
                        onClick={closePanel}
                        class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-3 text-xs text-text-secondary hover:bg-bg-hover"
                      >
                        Отмена
                      </button>
                    </div>
                  </div>
                </Show>

                {/* Manual fallback form */}
                <Show when={isEditing() && manualMode()}>
                  <form
                    onSubmit={(e) => {
                      void submitManualConnect(entry.id, e);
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
                        onClick={closePanel}
                        class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-3 text-xs text-text-secondary hover:bg-bg-hover"
                      >
                        Отмена
                      </button>
                    </div>
                  </form>
                </Show>

                <Show when={diagnostic()}>
                  {(diag) => (
                    <div
                      class={`rounded-lg border px-3 py-2 text-xs ${
                        diag().searchOk
                          ? "border-accent-sky/40 bg-accent-sky/10 text-text-primary"
                          : "border-rose-500/40 bg-rose-500/10 text-rose-300"
                      }`}
                    >
                      <div class="font-mono text-[11px] text-text-secondary">
                        SecretStore:{" "}
                        {diag().hasCredentials ? "найдены" : "нет"} | Токен:{" "}
                        {diag().hasAccessToken ? "да" : "нет"} | Куки:{" "}
                        {diag().hasSessionHeaders ? "да" : "нет"}
                      </div>
                      <div class="mt-1 break-words">{diag().message}</div>
                    </div>
                  )}
                </Show>

                <div class="flex flex-wrap items-center justify-between gap-2 border-t border-border-subtle pt-3">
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

                  <div class="flex flex-wrap items-center gap-2">
                    <button
                      type="button"
                      disabled={isBusy()}
                      onClick={() => {
                        void handleBrowserLogin(entry.id);
                      }}
                      class="min-h-11 rounded-lg border border-accent-primary/50 bg-accent-primary/15 px-3 text-xs font-medium text-text-primary transition-colors hover:bg-accent-primary/25 disabled:opacity-50"
                    >
                      {isBusy() ? "Вход..." : "Войти через браузер"}
                    </button>

                    <button
                      type="button"
                      onClick={() => openPanel(entry.id, true)}
                      class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-2.5 text-xs text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                    >
                      Токен
                    </button>

                    <Show when={account()}>
                      <button
                        type="button"
                        disabled={isBusy()}
                        onClick={() => {
                          void runProviderDiagnostic(entry.id);
                        }}
                        class="min-h-11 rounded-lg border border-border-subtle bg-bg-base px-2.5 text-xs text-text-secondary hover:bg-bg-hover hover:text-text-primary disabled:opacity-50"
                      >
                        Проверить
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
                    </Show>
                  </div>
                </div>
              </article>
            );
          }}
        </For>
      </div>
    </section>
  );
};
