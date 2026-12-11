import { createStore } from "solid-js/store";
import { tauriApi } from "../api/tauri";
import type {
  AccountDto,
  AuthPayload,
  BrowserAuthResult,
  ProviderDiagnosticReport,
  ProviderId,
} from "../api/types";

export interface AccountsState {
  accounts: AccountDto[];
  preferredProvider: ProviderId | null;
  isLoading: boolean;
  connectingProvider: ProviderId | null;
  error: string | null;
  expiredProviders: ProviderId[];
  diagnostics: Partial<Record<ProviderId, ProviderDiagnosticReport>>;
}

const [accountsState, setAccountsState] = createStore<AccountsState>({
  accounts: [],
  preferredProvider: null,
  isLoading: false,
  connectingProvider: null,
  error: null,
  expiredProviders: [],
  diagnostics: {},
});

export async function loadAccounts(): Promise<void> {
  setAccountsState("isLoading", true);
  setAccountsState("error", null);
  try {
    const [accounts, preferred] = await Promise.all([
      tauriApi.listAccounts(),
      tauriApi.getPreferredProvider(),
    ]);
    setAccountsState("accounts", accounts);
    setAccountsState("preferredProvider", preferred);
  } catch (err) {
    setAccountsState("error", extractErrorMessage(err));
  } finally {
    setAccountsState("isLoading", false);
  }
}

export async function setPreferredProvider(
  provider: ProviderId | null,
): Promise<void> {
  const prev = accountsState.preferredProvider;
  setAccountsState("preferredProvider", provider);
  setAccountsState("error", null);
  try {
    const saved = await tauriApi.setPreferredProvider(provider);
    setAccountsState("preferredProvider", saved);
  } catch (err) {
    setAccountsState("preferredProvider", prev);
    setAccountsState("error", extractErrorMessage(err));
  }
}

export async function startBrowserSignIn(
  provider: ProviderId,
  clientId: string | null = null,
  developerJwt: string | null = null,
): Promise<boolean> {
  setAccountsState("connectingProvider", provider);
  setAccountsState("error", null);
  try {
    await tauriApi.startBrowserAuth(provider, clientId, developerJwt);
    return true;
  } catch (err) {
    setAccountsState("error", extractErrorMessage(err));
    setAccountsState("connectingProvider", null);
    return false;
  }
}

export function applyBrowserAuthResult(result: BrowserAuthResult): void {
  setAccountsState("connectingProvider", null);
  if (result.error) {
    setAccountsState("error", result.error);
    return;
  }
  const account = result.account;
  if (account) {
    setAccountsState("error", null);
    setAccountsState("accounts", (prev) => {
      const others = prev.filter((item) => item.provider !== account.provider);
      return [...others, account].sort((a, b) =>
        a.provider.localeCompare(b.provider),
      );
    });
    setAccountsState("expiredProviders", (prev) =>
      prev.filter((p) => p !== account.provider),
    );
  }
}

export async function connectAccount(
  provider: ProviderId,
  credentials: AuthPayload,
): Promise<AccountDto | null> {
  setAccountsState("connectingProvider", provider);
  setAccountsState("error", null);
  try {
    const account = await tauriApi.connectProvider(provider, credentials);
    setAccountsState("accounts", (prev) => {
      const others = prev.filter((item) => item.provider !== provider);
      return [...others, account].sort((a, b) =>
        a.provider.localeCompare(b.provider),
      );
    });
    setAccountsState("expiredProviders", (prev) =>
      prev.filter((p) => p !== provider),
    );
    return account;
  } catch (err) {
    setAccountsState("error", extractErrorMessage(err));
    return null;
  } finally {
    setAccountsState("connectingProvider", null);
  }
}

export async function disconnectAccount(provider: ProviderId): Promise<void> {
  setAccountsState("connectingProvider", provider);
  setAccountsState("error", null);
  try {
    await tauriApi.disconnectProvider(provider);
    setAccountsState("accounts", (prev) =>
      prev.filter((item) => item.provider !== provider),
    );
    setAccountsState("expiredProviders", (prev) =>
      prev.filter((p) => p !== provider),
    );
    setAccountsState("diagnostics", provider, undefined);
    if (accountsState.preferredProvider === provider) {
      setAccountsState("preferredProvider", null);
    }
  } catch (err) {
    setAccountsState("error", extractErrorMessage(err));
  } finally {
    setAccountsState("connectingProvider", null);
  }
}

export function markSessionExpired(provider: ProviderId): void {
  setAccountsState("expiredProviders", (prev) =>
    prev.includes(provider) ? prev : [...prev, provider],
  );
}

export async function runProviderDiagnostic(
  provider: ProviderId,
): Promise<ProviderDiagnosticReport | null> {
  setAccountsState("connectingProvider", provider);
  setAccountsState("error", null);
  try {
    const report = await tauriApi.diagnoseProvider(provider);
    setAccountsState("diagnostics", provider, report);
    return report;
  } catch (err) {
    setAccountsState("error", extractErrorMessage(err));
    return null;
  } finally {
    setAccountsState("connectingProvider", null);
  }
}

function extractErrorMessage(err: unknown): string {
  if (typeof err === "string" && err.trim().length > 0) return err;
  if (typeof err === "object" && err !== null && "message" in err) {
    const msg = (err as { message: unknown }).message;
    if (typeof msg === "string" && msg.trim().length > 0) return msg;
  }
  if (err instanceof Error && err.message.trim().length > 0) return err.message;
  return "Не удалось обновить подключение";
}

export { accountsState };
