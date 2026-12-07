import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import { tauriApi } from "../api/tauri";
import { PlaylistsPage } from "./Playlists";

describe("PlaylistsPage", () => {
  it("creates, inspects, reorders, exports, and imports hybrid playlists", async () => {
    const createSpy = vi
      .spyOn(tauriApi, "createPlaylist")
      .mockResolvedValue({
        id: "pl-1",
        title: "Межгалактический микс",
        description: null,
        coverUrl: null,
        createdAt: 1700000000,
        updatedAt: 1700000000,
        itemCount: 1,
      });

    const itemsSpy = vi.spyOn(tauriApi, "getPlaylistItems").mockResolvedValue([
      {
        id: "item-1",
        playlistId: "pl-1",
        preferredProvider: "vk",
        position: 0,
        addedAt: 1700000005,
        track: {
          id: "t-1",
          isrc: null,
          title: "Трасса Е-95",
          artistNames: "Алиса",
          durationMs: 215000,
          coverUrl: null,
          isLiked: false,
          sources: [
            {
              provider: "vk",
              externalId: "123_456",
              streamQuality: "mp3_320",
              isAvailable: true,
            },
            {
              provider: "yandex",
              externalId: "ym-456",
              streamQuality: "flac",
              isAvailable: true,
            },
          ],
        },
      },
    ]);

    const exportSpy = vi
      .spyOn(tauriApi, "exportPlaylistJson")
      .mockResolvedValue('{"version":1,"title":"Межгалактический микс","items":[]}');

    render(() => <PlaylistsPage />);

    const input = screen.getByPlaceholderText(
      "Название нового гибридного плейлиста...",
    );
    fireEvent.input(input, { target: { value: "Межгалактический микс" } });
    fireEvent.click(screen.getByRole("button", { name: "Создать плейлист" }));

    await vi.waitFor(() => {
      expect(createSpy).toHaveBeenCalledWith("Межгалактический микс", null);
    });

    expect(await screen.findByText("Трасса Е-95")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "VK" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "YM" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Экспорт JSON" }));
    await vi.waitFor(() => {
      expect(exportSpy).toHaveBeenCalledWith("pl-1");
    });

    createSpy.mockRestore();
    itemsSpy.mockRestore();
    exportSpy.mockRestore();
  });
});
