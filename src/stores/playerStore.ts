import { createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { tauriApi } from "../api/tauri";
import type { CanonicalTrack, PlayerStateDto, ProviderId } from "../api/types";

const initialState: PlayerStateDto = {
  status: "stopped",
  currentTrack: null,
  activeProvider: null,
  queueTrackIds: [],
  queueTracks: [],
  currentIndex: null,
  positionMs: 0,
  volume: 1,
  fallbackNotice: null,
  activeStreamUrl: null,
  webPlayback: null,
};

const [playerState, setPlayerState] = createStore<PlayerStateDto>(initialState);
const [playbackError, setPlaybackError] = createSignal<string | null>(null);

let audioEl: HTMLAudioElement | null = null;
let loadedStreamUrl: string | null = null;
let loadedPlaybackKey: string | null = null;
let lastProgressSyncMs = 0;

function extractErrorMessage(err: unknown): string {
  if (err && typeof err === "object" && "message" in err) {
    const msg = (err as { message?: unknown }).message;
    if (typeof msg === "string" && msg.length > 0) {
      return msg;
    }
  }
  if (err instanceof Error) {
    return err.message;
  }
  return "Не удалось запустить воспроизведение";
}

function getAudioElement(): HTMLAudioElement | null {
  if (typeof Audio === "undefined") {
    return null;
  }
  if (audioEl) {
    return audioEl;
  }

  const el = new Audio();
  el.preload = "auto";

  el.addEventListener("timeupdate", () => {
    if (!loadedStreamUrl) return;
    const posMs = Math.max(0, Math.floor(el.currentTime * 1000));
    setPlayerState("positionMs", posMs);
    const now = Date.now();
    if (now - lastProgressSyncMs >= 950) {
      lastProgressSyncMs = now;
      void tauriApi.reportPlayerProgress(posMs, false).catch(() => {});
    }
  });

  el.addEventListener("ended", () => {
    if (!loadedStreamUrl) return;
    const finalMs = Number.isFinite(el.duration)
      ? Math.max(0, Math.floor(el.duration * 1000))
      : playerState.positionMs;
    void tauriApi
      .reportPlayerProgress(finalMs, true)
      .then((next) => {
        applyPlayerEvent(next);
      })
      .catch(() => {});
  });

  el.addEventListener("error", () => {
    const failedUrl = loadedStreamUrl;
    if (!failedUrl) return;
    const code = el.error?.code;
    const suffix = code ? ` (код ${code})` : "";
    const baseMsg = `Ошибка воспроизведения аудиопотока${suffix}`;
    setPlaybackError(baseMsg);
    void tauriApi
      .getAudioDiagnostic()
      .then((diag) => {
        if (diag && loadedStreamUrl === failedUrl) {
          setPlaybackError(`${baseMsg} [${diag}]`);
        }
      })
      .catch(() => {});
  });

  audioEl = el;
  return el;
}

function syncAudioElement(next: PlayerStateDto): void {
  const el = getAudioElement();
  if (!el) return;

  const streamUrl = next.activeStreamUrl ?? null;
  if (!streamUrl || next.status === "stopped") {
    if (loadedStreamUrl !== null || loadedPlaybackKey !== null) {
      el.pause();
      el.removeAttribute("src");
      el.load();
      loadedStreamUrl = null;
      loadedPlaybackKey = null;
    }
    return;
  }

  el.volume = Math.min(1, Math.max(0, next.volume));
  const playbackKey = `${next.currentTrack?.id ?? ""}|${next.activeProvider ?? ""}|${streamUrl}`;

  if (loadedPlaybackKey !== playbackKey || loadedStreamUrl !== streamUrl) {
    loadedStreamUrl = streamUrl;
    loadedPlaybackKey = playbackKey;
    lastProgressSyncMs = 0;
    el.pause();
    el.removeAttribute("src");
    el.load();
    el.src = streamUrl;
    if (next.positionMs > 0) {
      el.currentTime = next.positionMs / 1000;
    }
    if (next.status === "playing" || next.status === "buffering") {
      void Promise.resolve(el.play()).catch(() => {});
    }
    return;
  }

  const currentPosMs = Math.floor(el.currentTime * 1000);
  if (Math.abs(next.positionMs - currentPosMs) > 2000) {
    el.currentTime = next.positionMs / 1000;
  }

  if (next.status === "playing" && el.paused) {
    void Promise.resolve(el.play()).catch(() => {});
  } else if (next.status === "paused" && !el.paused) {
    el.pause();
  }
}

export function applyPlayerEvent(next: PlayerStateDto): void {
  setPlayerState({
    ...next,
    queueTracks: next.queueTracks ?? [],
    activeStreamUrl: next.activeStreamUrl ?? null,
    webPlayback: next.webPlayback ?? null,
  });
  syncAudioElement(next);
}

export async function refreshPlayerState(): Promise<void> {
  const next = await tauriApi.getPlayerState();
  applyPlayerEvent(next);
}

export async function playTracks(
  tracks: CanonicalTrack[],
  startIndex: number,
  preferredProvider: ProviderId | null = null,
): Promise<void> {
  if (tracks.length === 0) return;
  setPlaybackError(null);
  try {
    const next = await tauriApi.playTracks(
      tracks,
      startIndex,
      preferredProvider,
    );
    applyPlayerEvent(next);
  } catch (err) {
    setPlaybackError(extractErrorMessage(err));
  }
}

export async function playQueue(
  trackIds: string[],
  startIndex: number,
  preferredProvider: ProviderId | null = null,
): Promise<void> {
  if (trackIds.length === 0) return;
  setPlaybackError(null);
  try {
    const next = await tauriApi.playQueue(
      trackIds,
      startIndex,
      preferredProvider,
    );
    applyPlayerEvent(next);
  } catch (err) {
    setPlaybackError(extractErrorMessage(err));
  }
}

export async function selectTrackSource(
  trackId: string,
  provider: ProviderId,
): Promise<void> {
  setPlaybackError(null);
  try {
    const next = await tauriApi.selectPlayerSource(trackId, provider);
    applyPlayerEvent(next);
  } catch (err) {
    setPlaybackError(extractErrorMessage(err));
  }
}

export async function togglePause(): Promise<void> {
  setPlaybackError(null);
  try {
    const next = await tauriApi.togglePlayerPause();
    applyPlayerEvent(next);
  } catch (err) {
    setPlaybackError(extractErrorMessage(err));
  }
}

export async function nextTrack(): Promise<void> {
  setPlaybackError(null);
  try {
    const next = await tauriApi.nextPlayerTrack();
    applyPlayerEvent(next);
  } catch (err) {
    setPlaybackError(extractErrorMessage(err));
  }
}

export async function previousTrack(): Promise<void> {
  setPlaybackError(null);
  try {
    const next = await tauriApi.previousPlayerTrack();
    applyPlayerEvent(next);
  } catch (err) {
    setPlaybackError(extractErrorMessage(err));
  }
}

export async function seekTo(positionMs: number): Promise<void> {
  const clamped = Math.max(0, Math.round(positionMs));
  setPlayerState("positionMs", clamped);
  if (audioEl && loadedStreamUrl) {
    audioEl.currentTime = clamped / 1000;
  }
  try {
    const next = await tauriApi.seekPlayer(clamped);
    applyPlayerEvent(next);
  } catch (err) {
    setPlaybackError(extractErrorMessage(err));
  }
}

export async function updateVolume(volume: number): Promise<void> {
  const clamped = Math.min(1, Math.max(0, volume));
  setPlayerState("volume", clamped);
  if (audioEl) {
    audioEl.volume = clamped;
  }
  try {
    const updated = await tauriApi.setPlayerVolume(clamped);
    applyPlayerEvent(updated);
  } catch {
    // Stage 1 preview fallback if IPC is unavailable outside Tauri.
  }
}

export { playerState, playbackError };
