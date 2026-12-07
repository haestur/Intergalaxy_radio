import { createStore } from "solid-js/store";
import { tauriApi } from "../api/tauri";
import type { AccountDto, ProviderId } from "../api/types";

export interface AccountsState {
  accounts: AccountDto[];
  isLoading: boolean;
  expiredProviders: ProviderId[];
}

const [accountsState, setAccountsState] = createStore<AccountsState>({
  accounts: [],
  isLoading: false,
  expiredProviders: [],
});

export async function loadAccounts(): Promise<void> {
  setAccountsState("isLoading", true);
  try {
    const accounts = await tauriApi.listAccounts();
    setAccountsState("accounts", accounts);
  } finally {
    setAccountsState("isLoading", false);
  }
}

export function markSessionExpired(provider: ProviderId): void {
  setAccountsState("expiredProviders", (prev) =>
    prev.includes(provider) ? prev : [...prev, provider],
  );
}

export { accountsState };
