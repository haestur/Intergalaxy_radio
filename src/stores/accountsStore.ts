import { createStore } from "solid-js/store";
import { tauriApi } from "../api/tauri";
import type { AccountDto, AuthPayload, ProviderId } from "../api/types";

export interface AccountsState {
  accounts: AccountDto[];
  isLoading: boolean;
  connectingProvider: ProviderId | null;
  error: string | null;
  expiredProviders: ProviderId[];
}

const [accountsState, setAccountsState] = createStore<AccountsState>({
  accounts: [],
  isLoading: false,
  connectingProvider: null,
  error: null,
  expiredProviders: [],
});

export async function loadAccounts(): Promise<void> {
  setAccountsState("isLoading", true);
  setAccountsState("error", null);
  try {
    const accounts = await tauriApi.listAccounts();
    setAccountsState("accounts", accounts);
  } catch (err) {
    setAccountsState("error", extractErrorMessage(err));
  } finally {
    setAccountsState("isLoading", false);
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

function extractErrorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  if (typeof err === "object" && err !== null && "message" in err) {
    const msg = (err as { message: unknown }).message;
    if (typeof msg === "string") return msg;
  }
  return "Не удалось обновить подключение";
}

export { accountsState };
