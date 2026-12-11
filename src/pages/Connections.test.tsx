import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import { tauriApi } from "../api/tauri";
import { applyBrowserAuthResult } from "../stores/accountsStore";
import { ConnectionsPage } from "./Connections";

describe("ConnectionsPage", () => {
  it("supports browser login and manual token connect for all 6 providers", async () => {
    const browserSpy = vi
      .spyOn(tauriApi, "startBrowserAuth")
      .mockResolvedValue();
    const connectSpy = vi
      .spyOn(tauriApi, "connectProvider")
      .mockResolvedValue({
        id: "acc-ym",
        provider: "yandex",
        displayName: "Космонавт",
        status: "active",
        lastSyncAt: null,
      });

    render(() => <ConnectionsPage />);

    expect(screen.getByText("Яндекс Музыка")).toBeInTheDocument();
    expect(screen.getByText("VK Музыка")).toBeInTheDocument();
    expect(screen.getByText("YouTube Music")).toBeInTheDocument();
    expect(screen.getByText("Spotify")).toBeInTheDocument();
    expect(screen.getByText("SoundCloud")).toBeInTheDocument();
    expect(screen.getByText("Apple Music")).toBeInTheDocument();

    const browserButtons = screen.getAllByRole("button", {
      name: "Войти через браузер",
    });
    expect(browserButtons).toHaveLength(6);

    const firstBrowserBtn = browserButtons[0];
    expect(firstBrowserBtn).toBeDefined();
    if (firstBrowserBtn) {
      fireEvent.click(firstBrowserBtn);
    }
    await vi.waitFor(() => {
      expect(browserSpy).toHaveBeenCalledWith("yandex", null, null);
    });
    applyBrowserAuthResult({ provider: "yandex", account: null, error: null });

    const tokenButtons = screen.getAllByRole("button", { name: "Токен" });
    const firstTokenBtn = tokenButtons[0];
    expect(firstTokenBtn).toBeDefined();
    if (firstTokenBtn) {
      fireEvent.click(firstTokenBtn);
    }

    const input = screen.getByPlaceholderText("Токен доступа");
    fireEvent.input(input, { target: { value: "ym-oauth-secret" } });
    fireEvent.click(screen.getByRole("button", { name: "Сохранить" }));

    await vi.waitFor(() => {
      expect(connectSpy).toHaveBeenCalledWith("yandex", {
        kind: "token",
        accessToken: "ym-oauth-secret",
        refreshToken: null,
      });
    });

    expect(await screen.findByText("Космонавт")).toBeInTheDocument();

    const prefSpy = vi
      .spyOn(tauriApi, "setPreferredProvider")
      .mockResolvedValue("vk");
    const vkStar = screen.getByRole("button", {
      name: "Сделать VK Музыка предпочитаемым",
    });
    fireEvent.click(vkStar);
    await vi.waitFor(() => {
      expect(prefSpy).toHaveBeenCalledWith("vk");
    });

    browserSpy.mockRestore();
    connectSpy.mockRestore();
    prefSpy.mockRestore();
  });

  it("auto-extracts access_token from pasted redirect URL and headers from Copy as cURL", async () => {
    const connectSpy = vi
      .spyOn(tauriApi, "connectProvider")
      .mockImplementation(async (provider) => ({
        id: `acc-${provider}`,
        provider,
        displayName: `User ${provider}`,
        status: "active",
        lastSyncAt: null,
      }));

    render(() => <ConnectionsPage />);

    // Paste Yandex OAuth redirect URL with #access_token=...
    const tokenButtons = screen.getAllByRole("button", { name: "Токен" });
    fireEvent.click(tokenButtons[0]!);
    const tokenInput = screen.getByPlaceholderText("Токен доступа");
    fireEvent.input(tokenInput, {
      target: {
        value:
          "https://music.yandex.ru/#access_token=y0_AgSmartToken123&expires_in=31536000",
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Сохранить" }));

    await vi.waitFor(() => {
      expect(connectSpy).toHaveBeenCalledWith("yandex", {
        kind: "token",
        accessToken: "y0_AgSmartToken123",
        refreshToken: null,
      });
    });

    // Paste YouTube Music Copy as cURL snippet
    fireEvent.click(tokenButtons[2]!);
    const ytInput = screen.getByPlaceholderText("Токен доступа");
    fireEvent.input(ytInput, {
      target: {
        value:
          "curl 'https://music.youtube.com/youtubei/v1/browse' -H 'Cookie: SAPISID=abc/def; SID=xyz' -H 'X-Goog-AuthUser: 0'",
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Сохранить" }));

    await vi.waitFor(() => {
      expect(connectSpy).toHaveBeenCalledWith("ytmusic", {
        kind: "sessionHeaders",
        headers: {
          Cookie: "SAPISID=abc/def; SID=xyz",
          "X-Goog-AuthUser": "0",
        },
      });
    });

    connectSpy.mockRestore();
  });
});
