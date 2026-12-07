import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import { tauriApi } from "../api/tauri";
import { ConnectionsPage } from "./Connections";

describe("ConnectionsPage", () => {
  it("renders all 6 providers and connects Yandex account via IPC wrapper", async () => {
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

    const connectButtons = screen.getAllByRole("button", {
      name: "Подключить",
    });
    expect(connectButtons).toHaveLength(6);

    const firstButton = connectButtons[0];
    expect(firstButton).toBeDefined();
    if (firstButton) {
      fireEvent.click(firstButton);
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
    connectSpy.mockRestore();
  });
});
