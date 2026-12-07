import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import type { PlayerStateDto } from "../api/types";
import { PlayerBar } from "./PlayerBar";

const sampleState: PlayerStateDto = {
  status: "playing",
  currentTrack: {
    id: "tr_1",
    isrc: null,
    title: "Black Dog",
    artistNames: "SAMURAI",
    durationMs: 264_000,
    coverUrl: null,
    isLiked: false,
    sources: [
      {
        provider: "yandex",
        externalId: "ym_1",
        streamQuality: "lossy_320",
        isAvailable: true,
      },
    ],
  },
  activeProvider: "yandex",
  queueTrackIds: ["tr_1"],
  queueTracks: [],
  currentIndex: 0,
  positionMs: 65_000,
  volume: 0.75,
  fallbackNotice: "Источник VK недоступен, переключено на YM",
  activeStreamUrl: null,
  webPlayback: null,
};

describe("PlayerBar", () => {
  it("renders track info, fallback notice, timestamps, and invokes controls", () => {
    const onTogglePause = vi.fn();
    const onPrevious = vi.fn();
    const onNext = vi.fn();
    const onSeek = vi.fn();
    const onVolumeChange = vi.fn();

    render(() => (
      <PlayerBar
        state={sampleState}
        onTogglePause={onTogglePause}
        onPrevious={onPrevious}
        onNext={onNext}
        onSeek={onSeek}
        onVolumeChange={onVolumeChange}
      />
    ));

    expect(screen.getAllByText("Black Dog").length).toBeGreaterThan(0);
    expect(
      screen.getByText("Источник VK недоступен, переключено на YM"),
    ).toBeInTheDocument();
    expect(screen.getByText("1:05")).toBeInTheDocument();
    expect(screen.getByText("4:24")).toBeInTheDocument();

    const pauseButtons = screen.getAllByRole("button", { name: "Пауза" });
    pauseButtons[0]?.click();
    expect(onTogglePause).toHaveBeenCalledTimes(1);

    screen.getByRole("button", { name: "Назад" }).click();
    expect(onPrevious).toHaveBeenCalledTimes(1);

    screen.getByRole("button", { name: "Далее" }).click();
    expect(onNext).toHaveBeenCalledTimes(1);

    const seekInput = screen.getByRole("slider", {
      name: "Позиция воспроизведения",
    });
    fireEvent.input(seekInput, { target: { value: "120000" } });
    expect(onSeek).toHaveBeenCalledWith(120_000);
  });
});
