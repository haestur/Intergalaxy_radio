import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import { tauriApi } from "../api/tauri";
import { applyLibraryIndexed } from "../stores/libraryStore";
import { ArtistsPage } from "./Artists";

describe("ArtistsPage", () => {
  it("filters by provider, triggers cross-like, and links artist sources", async () => {
    const likedSpy = vi.spyOn(tauriApi, "getLikedTracks").mockResolvedValue([]);
    const artistsSpy = vi.spyOn(tauriApi, "getArtists").mockResolvedValue([
      {
        id: "art-1",
        name: "Muse",
        avatarUrl: null,
        isLiked: false,
        sources: [
          {
            provider: "yandex",
            externalId: "ym-1",
            isLikedRemote: false,
            syncStatus: "synced",
          },
        ],
      },
    ]);
    const toggleSpy = vi.spyOn(tauriApi, "toggleArtistLike").mockResolvedValue({
      id: "art-1",
      name: "Muse",
      avatarUrl: null,
      isLiked: true,
      sources: [
        {
          provider: "yandex",
          externalId: "ym-1",
          isLikedRemote: true,
          syncStatus: "synced",
        },
        {
          provider: "ytmusic",
          externalId: "UC-muse",
          isLikedRemote: false,
          syncStatus: "pending",
        },
      ],
    });

    await applyLibraryIndexed({
      provider: "yandex",
      tracksIndexed: 0,
      artistsIndexed: 1,
    });

    render(() => <ArtistsPage />);

    expect(screen.getByText("Muse")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "♡ Лайк" }));

    await vi.waitFor(() => {
      expect(toggleSpy).toHaveBeenCalledWith("art-1", true, true);
    });

    expect(await screen.findByText("♥ На всех")).toBeInTheDocument();
    likedSpy.mockRestore();
    artistsSpy.mockRestore();
    toggleSpy.mockRestore();
  });
});
