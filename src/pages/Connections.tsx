import { createSignal, For, onCleanup, Show, type Component } from "solid-js";
import { PROVIDER_META, type AuthPayload, type ProviderId } from "../api/types";
import { GlassSurface } from "../components/GlassSurface";
import { ProviderBadge } from "../components/ProviderBadge";
import {
  accountsState,
  connectAccount,
  disconnectAccount,
  runProviderDiagnostic,
  setPreferredProvider,
  startBrowserSignIn,
} from "../stores/accountsStore";
import { hapticSuccess, hapticTap } from "../utils/haptics";

interface ProviderCardConfig {
  id: ProviderId;
  hint: string;
  browserSteps: string;
  supportsHeaders?: boolean;
}

const ALL_PROVIDERS: ReadonlyArray<ProviderCardConfig> = [
  {
    id: "yandex",
    hint: "Вход через основной браузер (Яндекс ID) или вставка URL / токена",
    browserSteps:
      "Войдите в открывшемся браузере и скопируйте итоговую ссылку из адресной строки (с #access_token=...) или сам OAuth-токен сюда.",
  },
  {
    id: "vk",
    hint: "Вход через основной браузер (VK ID) — URL, токен или Copy as cURL",
    browserSteps:
      "Авторизуйтесь в основном браузере, затем вставьте сюда OAuth-ссылку (#access_token=...), токен или «Copy as cURL» запроса с vk.com.",
    supportsHeaders: true,
  },
  {
    id: "ytmusic",
    hint: "Вход через основной браузер (music.youtube.com) — вставьте Copy as cURL или Cookie",
    browserSteps:
      "Войдите на music.youtube.com в браузере, откройте DevTools → Network → любой запрос browse/next → Copy as cURL (или заголовок Cookie) и вставьте ниже.",
    supportsHeaders: true,
  },
  {
    id: "spotify",
    hint: "OAuth PKCE в основном браузере (Redirect URI: http://127.0.0.1:43821/callback)",
    browserSteps:
      "Укажите Spotify Client ID. В Spotify Developer Dashboard добавьте Redirect URI: http://127.0.0.1:43821/callback — токен вернётся автоматически.",
  },
  {
    id: "soundcloud",
    hint: "Вход через основной браузер — oauth_token или Copy as cURL",
    browserSteps:
      "Войдите на soundcloud.com в браузере и вставьте cookie oauth_token, OAuth-токен или «Copy as cURL».",
    supportsHeaders: true,
  },
  {
    id: "apple",
    hint: "Вход через music.apple.com (+ обязательный Developer JWT)",
    browserSteps:
      "Войдите на music.apple.com в браузере, скопируйте Music-User-Token (или Copy as cURL) и укажите Apple Developer JWT.",
    supportsHeaders: true,
  },
];

/**
 * Smart credential parser: accepts bare tokens, full OAuth redirect URLs
 * (`#access_token=...`), DevTools `Copy as cURL` snippets, or raw HTTP header lines.
 */
function parseSmartCredentialInput(
  rawInput: string,
  secondary: string,
  forceHeaders: boolean,
): AuthPayload | null {
  const raw = rawInput.trim();
  if (!raw) return null;

  // 1. Detect OAuth redirect URL with `#access_token=...` or `?access_token=...`
  if (!forceHeaders && /^https?:\/\//i.test(raw)) {
    try {
      const parsed = new URL(raw);
      const hashParams = new URLSearchParams(parsed.hash.replace(/^#/, ""));
      const queryParams = parsed.searchParams;
      const extracted =
        hashParams.get("access_token") ?? queryParams.get("access_token");
      if (extracted && extracted.trim().length > 0) {
        return {
          kind: "token",
          accessToken: extracted.trim(),
          refreshToken: secondary || null,
        };
      }
    } catch {
      // Fall through to other formats.
    }
  }

  // 2. Detect DevTools `Copy as cURL` command
  if (/^\s*curl\s+/i.test(raw)) {
    const headers: Record<string, string> = {};
    const headerRegex =
      /(?:-H|--header)\s+(?:'([^']+)'|"([^"]+)")/gi;
    for (const match of raw.matchAll(headerRegex)) {
      const line = match[1] ?? match[2] ?? "";
      const colon = line.indexOf(":");
      if (colon > 0) {
        const key = line.slice(0, colon).trim();
        const val = line.slice(colon + 1).trim();
        if (key && val) {
          headers[key] = val;
        }
      }
    }
    const cookieRegex = /(?:-b|--cookie)\s+(?:'([^']+)'|"([^"]+)")/i;
    const cookieMatch = raw.match(cookieRegex);
    const cookieVal = (cookieMatch?.[1] ?? cookieMatch?.[2] ?? "").trim();
    if (cookieVal && !headers.Cookie && !headers.cookie) {
      headers.Cookie = cookieVal;
    }
    if (secondary && !headers.Authorization && !headers.authorization) {
      headers.Authorization = secondary.toLowerCase().startsWith("bearer ")
        ? secondary
        : `Bearer ${secondary}`;
    }
    if (Object.keys(headers).length > 0) {
      return { kind: "sessionHeaders", headers };
    }
  }

  // 3. Explicit headers mode or multi-line `Header: Value` block
  if (
    forceHeaders ||
    (/^(?:cookie|authorization|x-goog-authuser|music-user-token)\s*:/im.test(
      raw,
    ) &&
      raw.includes(":"))
  ) {
    const headers: Record<string, string> = {};
    for (const line of raw.split(/\r?\n/)) {
      const idx = line.indexOf(":");
      if (idx > 0) {
        const key = line.slice(0, idx).trim();
        const val = line.slice(idx + 1).trim();
        if (key && val) {
          headers[key] = val;
        }
      }
    }
    if (Object.keys(headers).length === 0 && raw.includes("=")) {
      headers.Cookie = raw;
    }
    if (Object.keys(headers).length > 0) {
      return { kind: "sessionHeaders", headers };
    }
    return null;
  }

  // 4. Plain token fallback (also supports raw cookie strings with SAPISID/remixnsid)
  if (
    /(?:^|;\s*)(?:SAPISID|__Secure-3PAPISID|remixnsid|remixsid|oauth_token)=/i.test(
      raw,
    )
  ) {
    return { kind: "sessionHeaders", headers: { Cookie: raw } };
  }

  return {
    kind: "token",
    accessToken: raw,
    refreshToken: secondary || null,
  };
}

export const ConnectionsPage: Component = () => {
  const [editingProvider, setEditingProvider] =
    createSignal<ProviderId | null>(null);
  const [manualMode, setManualMode] = createSignal(false);
  const [browserLaunchedFor, setBrowserLaunchedFor] =
    createSignal<ProviderId | null>(null);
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
    setBrowserLaunchedFor(null);
    clearSecretsInState();
    setClientIdInput("");
    setUseHeadersMode(false);
  };

  const closePanel = () => {
    setEditingProvider(null);
    setBrowserLaunchedFor(null);
    clearSecretsInState();
    setClientIdInput("");
  };

  const handleBrowserLogin = async (provider: ProviderId) => {
    hapticTap();
    if (provider === "spotify" || provider === "apple") {
      if (editingProvider() !== provider || manualMode()) {
        openPanel(provider, false);
        return;
      }
    }
    const clientId =
      provider === "spotify" ? clientIdInput().trim() || null : null;
    const devJwt =
      provider === "apple" ? secondaryTokenInput().trim() || null : null;
    const launched = await startBrowserSignIn(provider, clientId, devJwt);
    if (launched && provider !== "spotify") {
      setBrowserLaunchedFor(provider);
      setEditingProvider(provider);
      setManualMode(true);
      setUseHeadersMode(provider === "ytmusic");
    }
    clearSecretsInState();
  };

  const submitManualConnect = async (
    provider: ProviderId,
    event: SubmitEvent,
  ) => {
    event.preventDefault();
    const raw = useHeadersMode() ? headersInput() : tokenInput();
    const secondary = secondaryTokenInput().trim();
    const payload = parseSmartCredentialInput(
      raw,
      secondary,
      useHeadersMode(),
    );
    if (!payload) return;

    const connected = await connectAccount(provider, payload);
    clearSecretsInState();
    if (connected) {
      hapticSuccess();
      closePanel();
    }
  };

  return (
    <section class="flex flex-col gap-5">
      <header class="flex flex-col gap-1">
        <h1 class="chrome-text estate-heading text-2xl font-bold tracking-tight">
          Подключения
        </h1>
        <p class="chrome-text-muted text-sm">
          Авторизация открывается в основном браузере вашего устройства — все токены и куки шифруются (ChaCha20-Poly1305) в системном хранилище.
        </p>
      </header>

      <Show when={accountsState.error}>
        {(err) => (
          <div
            role="alert"
            class="rounded-[18px] border border-rose-400/45 bg-rose-500/15 px-4 py-3 text-xs text-rose-100 backdrop-blur-md"
          >
            {err()}
          </div>
        )}
      </Show>

      <div class="grid grid-cols-1 gap-3.5 sm:grid-cols-2 lg:grid-cols-3">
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
              <GlassSurface
                interactive
                class="flex flex-col justify-between gap-4 rounded-[26px] p-5"
              >
                <div class="flex items-start justify-between gap-3">
                  <div class="flex min-w-0 items-center gap-3">
                    <div
                      class="brand-ring flex h-11 w-11 shrink-0 items-center justify-center rounded-full font-mono text-xs font-bold shadow-md"
                      style={{
                        "background-color": meta().badgeBg,
                        color: meta().badgeFg,
                      }}
                    >
                      {meta().code}
                    </div>
                    <div class="min-w-0">
                      <h2 class="estate-card-title truncate font-semibold text-text-primary">
                        {meta().label}
                      </h2>
                      <p class="estate-card-subtitle mt-0.5 truncate text-text-secondary">
                        {account()?.displayName ?? entry.hint}
                      </p>
                    </div>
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
                        hapticTap();
                        void setPreferredProvider(
                          isPreferred() ? null : entry.id,
                        );
                      }}
                      class={`inline-flex min-h-9 min-w-9 items-center justify-center rounded-[12px] border text-sm transition-all ${
                        isPreferred()
                          ? "border-amber-400/70 bg-amber-400/20 text-amber-300 shadow-[0_0_12px_rgba(251,191,36,0.3)]"
                          : "border-border-subtle bg-bg-surface/50 text-text-secondary hover:bg-bg-hover hover:text-amber-200"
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

                {/* System browser parameter prompt for Spotify (Client ID) / Apple (Developer JWT) */}
                <Show when={isEditing() && !manualMode()}>
                  <div class="flex flex-col gap-2.5 border-t border-border-subtle pt-3">
                    <p class="text-[11px] leading-relaxed text-text-secondary">
                      {entry.browserSteps}
                    </p>
                    <Show when={entry.id === "spotify"}>
                      <input
                        type="text"
                        autocomplete="off"
                        value={clientIdInput()}
                        onInput={(e) => setClientIdInput(e.currentTarget.value)}
                        placeholder="Spotify Client ID"
                        class="min-h-11 rounded-[14px] border border-border-subtle bg-bg-base/60 px-3 text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-sky focus:outline-none"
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
                        placeholder="Apple Developer JWT (обязательно)"
                        class="min-h-11 rounded-[14px] border border-border-subtle bg-bg-base/60 px-3 text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-sky focus:outline-none"
                      />
                    </Show>
                    <div class="flex gap-2">
                      <button
                        type="button"
                        disabled={isBusy()}
                        onClick={() => {
                          void handleBrowserLogin(entry.id);
                        }}
                        class="glass-fab min-h-11 flex-1 rounded-[16px] px-3 text-xs font-semibold disabled:opacity-50"
                      >
                        {isBusy() ? "Ожидание браузера..." : "Открыть в браузере"}
                      </button>
                      <button
                        type="button"
                        onClick={closePanel}
                        class="min-h-11 rounded-[14px] border border-border-subtle bg-bg-surface/50 px-3 text-xs text-text-secondary hover:bg-bg-hover"
                      >
                        Отмена
                      </button>
                    </div>
                  </div>
                </Show>

                {/* Manual / Smart Paste form (auto-opens after launching system browser for non-PKCE services) */}
                <Show when={isEditing() && manualMode()}>
                  <form
                    onSubmit={(e) => {
                      void submitManualConnect(entry.id, e);
                    }}
                    class="flex flex-col gap-2.5 border-t border-border-subtle pt-3"
                  >
                    <Show when={browserLaunchedFor() === entry.id}>
                      <div class="rounded-[14px] border border-accent-sky/40 bg-accent-sky/12 px-3 py-2 text-[11px] leading-relaxed text-text-primary">
                        Основной браузер открыт. {entry.browserSteps}
                      </div>
                    </Show>

                    <Show when={entry.supportsHeaders}>
                      <label class="flex cursor-pointer items-center gap-2 text-xs text-text-secondary">
                        <input
                          type="checkbox"
                          checked={useHeadersMode()}
                          onChange={(e) =>
                            setUseHeadersMode(e.currentTarget.checked)
                          }
                          class="accent-sky-400"
                        />
                        Импорт заголовков / Copy as cURL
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
                            class="min-h-11 rounded-[14px] border border-border-subtle bg-bg-base/60 px-3 text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-sky focus:outline-none"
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
                                  ? "Developer JWT (обязательно)"
                                  : "Refresh token (опционально)"
                              }
                              class="min-h-11 rounded-[14px] border border-border-subtle bg-bg-base/60 px-3 text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-sky focus:outline-none"
                            />
                          </Show>
                        </>
                      }
                    >
                      <textarea
                        rows={3}
                        value={headersInput()}
                        onInput={(e) => setHeadersInput(e.currentTarget.value)}
                        placeholder={
                          "Вставьте «Copy as cURL» или строки:\nCookie: ...\nAuthorization: ..."
                        }
                        class="rounded-[14px] border border-border-subtle bg-bg-base/60 p-2.5 font-mono text-xs text-text-primary placeholder:text-text-secondary focus:border-accent-sky focus:outline-none"
                      />
                    </Show>

                    <div class="flex gap-2">
                      <button
                        type="submit"
                        disabled={isBusy()}
                        class="glass-fab min-h-11 flex-1 rounded-[16px] px-3 text-xs font-semibold disabled:opacity-50"
                      >
                        {isBusy() ? "Проверка..." : "Сохранить"}
                      </button>
                      <button
                        type="button"
                        onClick={closePanel}
                        class="min-h-11 rounded-[14px] border border-border-subtle bg-bg-surface/50 px-3 text-xs text-text-secondary hover:bg-bg-hover"
                      >
                        Отмена
                      </button>
                    </div>
                  </form>
                </Show>

                <Show when={diagnostic()}>
                  {(diag) => (
                    <div
                      class={`rounded-[16px] border px-3 py-2 text-xs ${
                        diag().searchOk
                          ? "border-accent-sky/45 bg-accent-sky/12 text-text-primary"
                          : "border-rose-400/45 bg-rose-500/12 text-rose-200"
                      }`}
                    >
                      <div class="font-mono text-[10px] text-text-secondary">
                        SecretStore:{" "}
                        {diag().hasCredentials ? "да" : "нет"} | Токен:{" "}
                        {diag().hasAccessToken ? "да" : "нет"} | Куки:{" "}
                        {diag().hasSessionHeaders ? "да" : "нет"}
                      </div>
                      <div class="mt-1 break-words">{diag().message}</div>
                    </div>
                  )}
                </Show>

                <div class="flex flex-wrap items-center justify-between gap-2 border-t border-border-subtle pt-3">
                  <span
                    class={`rounded-[10px] px-2 py-0.5 font-mono text-[11px] font-medium ${
                      isExpired()
                        ? "bg-amber-400/15 text-amber-300"
                        : account()?.status === "active"
                          ? "bg-accent-sky/15 text-accent-sky"
                          : "bg-bg-base/40 text-text-secondary"
                    }`}
                  >
                    {isExpired()
                      ? "expired"
                      : (account()?.status ?? "disconnected")}
                  </span>

                  <div class="flex flex-wrap items-center gap-1.5">
                    <button
                      type="button"
                      disabled={isBusy()}
                      onClick={() => {
                        void handleBrowserLogin(entry.id);
                      }}
                      class="glass-chip-active min-h-11 rounded-[14px] border px-3 text-xs font-medium transition-all hover:brightness-110 disabled:opacity-50"
                    >
                      {isBusy() ? "Вход..." : "Войти через браузер"}
                    </button>

                    <button
                      type="button"
                      onClick={() => {
                        hapticTap();
                        openPanel(entry.id, true);
                      }}
                      class="min-h-11 rounded-[14px] border border-border-subtle bg-bg-surface/50 px-2.5 text-xs text-text-secondary hover:bg-bg-hover hover:text-text-primary"
                    >
                      Токен
                    </button>

                    <Show when={account()}>
                      <button
                        type="button"
                        disabled={isBusy()}
                        onClick={() => {
                          hapticTap();
                          void runProviderDiagnostic(entry.id);
                        }}
                        class="min-h-11 rounded-[14px] border border-border-subtle bg-bg-surface/50 px-2.5 text-xs text-text-secondary hover:bg-bg-hover hover:text-text-primary disabled:opacity-50"
                      >
                        Проверить
                      </button>
                      <button
                        type="button"
                        disabled={isBusy()}
                        onClick={() => {
                          hapticTap();
                          void disconnectAccount(entry.id);
                        }}
                        class="min-h-11 rounded-[14px] border border-rose-400/40 bg-rose-500/12 px-3 text-xs text-rose-200 hover:bg-rose-500/20 disabled:opacity-50"
                      >
                        Отключить
                      </button>
                    </Show>
                  </div>
                </div>
              </GlassSurface>
            );
          }}
        </For>
      </div>
    </section>
  );
};
