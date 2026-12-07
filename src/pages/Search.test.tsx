import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import { tauriApi } from "../api/tauri";
import { SearchPage } from "./Search";

describe("SearchPage", () => {
  it("runs aggregated online + local search and renders deduplicated results", async () => {
    const searchSpy = vi.spyOn(tauriApi, "searchLibrary").mockResolvedValue({
      localTracks: [],
      onlineTracks: [
        {
          id: "canon-1",
          isrc: "USRC17607839",
          title: "Starlight",
          artistNames: "Muse",
          durationMs: 240000,
          coverUrl: null,
          isLiked: true,
          sources: [
            {
              provider: "yandex",
              externalId: "ym-1",
              streamQuality: "flac",
              isAvailable: true,
            },
            {
              provider: "spotify",
              externalId: "sp-1",
              streamQuality: "ogg_320",
              isAvailable: true,
            },
          ],
        },
      ],
      artists: [
        {
          id: "art-1",
          name: "Muse",
          avatarUrl: null,
          isLiked: false,
          sources: [
            {
              provider: "yandex",
              externalId: "ym-a1",
              isLikedRemote: false,
              syncStatus: "synced",
            },
          ],
        },
      ],
      providerDiagnostics: [
        {
          provider: "yandex",
          ok: true,
          tracksCount: 1,
          artistsCount: 1,
          error: null,
        },
      ],
    });

    render(() => <SearchPage />);

    const input = screen.getByPlaceholderText("Трек, артист или ISRC...");
    fireEvent.input(input, { target: { value: "Starlight" } });
    fireEvent.click(screen.getByRole("button", { name: "Найти" }));

    await vi.waitFor(() => {
      expect(searchSpy).toHaveBeenCalledWith("Starlight", true);
    });

    expect(await screen.findByText("Starlight")).toBeInTheDocument();
    expect(screen.getAllByText("Muse").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByRole("button", { name: "YM" }).length).toBeGreaterThanOrEqual(1);
    expect(screen.getByRole("button", { name: "SP" })).toBeInTheDocument();
    searchSpy.mockRestore();
  });
});
