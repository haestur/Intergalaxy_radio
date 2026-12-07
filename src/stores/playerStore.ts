import { createStore } from "solid-js/store";
import { tauriApi } from "../api/tauri";
import type { PlayerStateDto } from "../api/types";

const initialState: PlayerStateDto = {
  status: "stopped",
  currentTrack: null,
  activeProvider: null,
  queueTrackIds: [],
  currentIndex: null,
  positionMs: 0,
  volume: 1,
  fallbackNotice: null,
};

const [playerState, setPlayerState] = createStore<PlayerStateDto>(initialState);

export async function refreshPlayerState(): Promise<void> {
  const next = await tauriApi.getPlayerState();
  setPlayerState(next);
}

export async function updateVolume(volume: number): Promise<void> {
  const clamped = Math.min(1, Math.max(0, volume));
  setPlayerState("volume", clamped);
  try {
    const updated = await tauriApi.setPlayerVolume(clamped);
    setPlayerState(updated);
  } catch {
    // Stage 1 preview fallback if IPC is unavailable outside Tauri.
  }
}

export function applyPlayerEvent(next: PlayerStateDto): void {
  setPlayerState(next);
}

export { playerState };
