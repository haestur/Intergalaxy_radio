import { createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { extractAppErrorMessage, tauriApi } from "../api/tauri";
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
const [ytNeedsInteraction, setYtNeedsInteraction] = createSignal(false);

let audioEl: HTMLAudioElement | null = null;
let loadedStreamUrl: string | null = null;
let loadedPlaybackKey: string | null = null;
let pendingAudioSeekSec: number | null = null;
let lastProgressSyncMs = 0;
let lastAppliedTrackKey: string | null = null;
let lastReportedFailureKey: string | null = null;

let ytIframe: HTMLIFrameElement | null = null;
let ytOrigin: string | null = null;
let ytBridgeReady = false;
let ytEmbedBasePromise: Promise<string | null> | null = null;
let ytListenerAttached = false;
let loadedYtKey: string | null = null;
let lastYtStatus: string | null = null;
let lastYtVolume: number | null = null;
let lastYtReportedPosMs = 0;
let lastYtProgressSyncMs = 0;
let latestDesiredYtState: PlayerStateDto | null = null;

function extractErrorMessage(err: unknown): string {
  return extractAppErrorMessage(err, "Не удалось запустить воспроизведение");
}

function triggerRuntimeFallback(provider: ProviderId, reason: string): void {
  const trackId = playerState.currentTrack?.id ?? "";
  const failureKey = `${trackId}|${provider}`;
  if (lastReportedFailureKey === failureKey) {
    setPlaybackError(reason);
    return;
  }
  lastReportedFailureKey = failureKey;
  stopOutputsBeforeSwitch();
  void tauriApi
    .reportPlaybackError(provider, reason)
    .then((next) => {
      applyPlayerEvent(next);
    })
    .catch((err) => {
      setPlaybackError(`${reason} — ${extractErrorMessage(err)}`);
    });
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

  el.addEventListener("loadedmetadata", () => {
    if (pendingAudioSeekSec !== null && loadedStreamUrl) {
      const target = pendingAudioSeekSec;
      pendingAudioSeekSec = null;
      try {
        el.currentTime = target;
      } catch {
        // Ignore seek failure if stream is non-seekable.
      }
    }
  });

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
    if (!failedUrl || el.getAttribute("src") !== failedUrl) return;
    const code = el.error?.code;
    const suffix = code ? ` (код ${code})` : "";
    const baseMsg = `Ошибка воспроизведения аудиопотока${suffix}`;
    const activeProv = playerState.activeProvider;
    const hasAltSource =
      (playerState.currentTrack?.sources.filter((s) => s.isAvailable).length ?? 0) > 1;

    if (activeProv && hasAltSource) {
      triggerRuntimeFallback(activeProv, baseMsg);
      return;
    }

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

function ytErrorDescription(code: number): string {
  switch (code) {
    case 2:
      return "неверный идентификатор трека YouTube";
    case 5:
      return "ошибка HTML5-плеера YouTube";
    case 100:
      return "видео YouTube удалено или недоступно";
    case 101:
    case 150:
    case 153:
      return `встроенное воспроизведение YouTube запрещено (код ${code})`;
    case -2:
      return "не удалось загрузить YouTube IFrame API";
    default:
      return `код ${code}`;
  }
}

function sendYtCommand(payload: Record<string, unknown>): void {
  const win = ytIframe?.contentWindow;
  if (!win || !ytOrigin) return;
  win.postMessage({ ns: "ig-yt", ...payload }, ytOrigin);
}

function ensureYtMessageListener(): void {
  if (ytListenerAttached || typeof window === "undefined") return;
  ytListenerAttached = true;

  window.addEventListener("message", (ev: MessageEvent) => {
    if (ytOrigin && ev.origin !== ytOrigin) return;
    if (ytIframe && ev.source !== ytIframe.contentWindow) return;
    const data = ev.data as Record<string, unknown> | null;
    if (!data || data.ns !== "ig-yt" || typeof data.event !== "string") return;

    if (data.event === "ready") {
      ytBridgeReady = true;
      if (latestDesiredYtState) {
        syncYtWebPlayback(latestDesiredYtState);
      }
      return;
    }

    // Handle bridge load errors and autoplay blocks BEFORE checking `loadedYtKey`!
    if (data.event === "error") {
      const code =
        typeof data.code === "number" && Number.isFinite(data.code)
          ? data.code
          : -1;
      const reason = `YouTube WebPlayback: ${ytErrorDescription(code)}`;
      setYtNeedsInteraction(false);
      triggerRuntimeFallback("ytmusic", reason);
      return;
    }

    if (data.event === "autoplayBlocked") {
      setYtNeedsInteraction(true);
      setPlaybackError(
        "WebView заблокировал автозапуск YouTube — нажмите «Разблокировать звук» в плеере",
      );
      return;
    }

    if (!loadedYtKey) return;

    if (data.event === "progress" || data.event === "state") {
      const ytState =
        typeof data.ytState === "number" && Number.isFinite(data.ytState)
          ? data.ytState
          : null;
      if (ytState === 1) {
        setYtNeedsInteraction(false);
      }
      // Ignore UNSTARTED (-1), BUFFERING (3), and CUED (5) when currentTime is 0
      // so initial buffering does not clobber seek positions.
      const currentSec =
        typeof data.currentTime === "number" && Number.isFinite(data.currentTime)
          ? data.currentTime
          : 0;
      if (
        data.event === "state" &&
        currentSec <= 0.1 &&
        (ytState === -1 || ytState === 3 || ytState === 5)
      ) {
        return;
      }

      const posMs = Math.max(0, Math.floor(currentSec * 1000));
      lastYtReportedPosMs = posMs;
      setPlayerState("positionMs", posMs);
      const now = Date.now();
      if (now - lastYtProgressSyncMs >= 950) {
        lastYtProgressSyncMs = now;
        void tauriApi.reportPlayerProgress(posMs, false).catch(() => {});
      }
      return;
    }

    if (data.event === "ended") {
      const durSec =
        typeof data.duration === "number" && Number.isFinite(data.duration)
          ? data.duration
          : lastYtReportedPosMs / 1000;
      const finalMs = Math.max(0, Math.floor(durSec * 1000));
      loadedYtKey = null;
      lastYtStatus = null;
      setYtNeedsInteraction(false);
      void tauriApi
        .reportPlayerProgress(finalMs, true)
        .then((next) => {
          applyPlayerEvent(next);
        })
        .catch(() => {});
    }
  });
}

function getYtEmbedBaseCached(): Promise<string | null> {
  if (!ytEmbedBasePromise) {
    ytEmbedBasePromise = tauriApi
      .getYtEmbedBase()
      .then((url) => {
        if (!url) {
          ytEmbedBasePromise = null;
          return null;
        }
        return url;
      })
      .catch(() => {
        ytEmbedBasePromise = null;
        return null;
      });
  }
  return ytEmbedBasePromise;
}

function ensureYtIframe(baseUrl: string): HTMLIFrameElement | null {
  if (typeof document === "undefined" || !document.body) return null;
  ensureYtMessageListener();

  if (ytIframe) {
    return ytIframe;
  }

  try {
    ytOrigin = new URL(baseUrl).origin;
  } catch {
    return null;
  }

  const iframe = document.createElement("iframe");
  iframe.id = "ig-yt-web-player";
  iframe.setAttribute("referrerpolicy", "strict-origin-when-cross-origin");
  iframe.setAttribute("allow", "autoplay; encrypted-media; fullscreen");
  iframe.style.position = "fixed";
  iframe.style.right = "0";
  iframe.style.bottom = "0";
  iframe.style.width = "240px";
  iframe.style.height = "200px";
  iframe.style.opacity = "0.001";
  iframe.style.pointerEvents = "none";
  iframe.style.border = "0";
  iframe.style.zIndex = "-1";
  iframe.tabIndex = -1;
  iframe.setAttribute("aria-hidden", "true");
  ytBridgeReady = false;
  iframe.src = baseUrl;
  document.body.appendChild(iframe);
  ytIframe = iframe;
  return iframe;
}

function stopYtWebPlayback(): void {
  latestDesiredYtState = null;
  setYtNeedsInteraction(false);
  if (loadedYtKey !== null) {
    loadedYtKey = null;
    lastYtStatus = null;
    lastYtReportedPosMs = 0;
    sendYtCommand({ cmd: "stop" });
  }
}

export function unblockYtAudio(): void {
  setYtNeedsInteraction(false);
  setPlaybackError(null);
  sendYtCommand({ cmd: "volume", volume: playerState.volume });
  sendYtCommand({ cmd: "play" });
}

function syncYtWebPlayback(next: PlayerStateDto): void {
  const wp = next.webPlayback ?? null;
  if (!wp || wp.provider !== "ytmusic" || next.status === "stopped") {
    stopYtWebPlayback();
    return;
  }

  latestDesiredYtState = next;
  const ytKey = `${next.currentTrack?.id ?? ""}|ytmusic|${wp.externalId}`;

  if (!ytIframe) {
    void getYtEmbedBaseCached().then((baseUrl) => {
      if (!baseUrl) return;
      const latest = latestDesiredYtState;
      if (
        !latest ||
        latest.status === "stopped" ||
        latest.webPlayback?.provider !== "ytmusic"
      ) {
        return;
      }
      const created = ensureYtIframe(baseUrl);
      if (created && ytBridgeReady) {
        syncYtWebPlayback(latest);
      }
    });
    return;
  }

  if (!ytBridgeReady) {
    return;
  }

  if (loadedYtKey !== ytKey) {
    loadedYtKey = ytKey;
    lastYtStatus = next.status;
    lastYtVolume = next.volume;
    lastYtReportedPosMs = next.positionMs;
    lastYtProgressSyncMs = 0;
    setYtNeedsInteraction(false);
    sendYtCommand({
      cmd: "load",
      videoId: wp.externalId,
      startSeconds: Math.max(0, next.positionMs / 1000),
      volume: next.volume,
      autoplay: next.status === "playing" || next.status === "buffering",
    });
    return;
  }

  if (lastYtVolume !== next.volume) {
    lastYtVolume = next.volume;
    sendYtCommand({ cmd: "volume", volume: next.volume });
  }

  if (Math.abs(next.positionMs - lastYtReportedPosMs) > 2500) {
    lastYtReportedPosMs = next.positionMs;
    sendYtCommand({
      cmd: "seek",
      positionSec: Math.max(0, next.positionMs / 1000),
    });
  }

  if (next.status !== lastYtStatus) {
    lastYtStatus = next.status;
    if (next.status === "paused") {
      sendYtCommand({ cmd: "pause" });
    } else if (next.status === "playing") {
      sendYtCommand({ cmd: "play" });
    }
  }
}

function disposeAudioElement(): void {
  const el = audioEl;
  loadedStreamUrl = null;
  loadedPlaybackKey = null;
  pendingAudioSeekSec = null;
  lastProgressSyncMs = 0;
  if (!el) return;
  el.pause();
  el.removeAttribute("src");
  el.load();
}

function stopOutputsBeforeSwitch(): void {
  disposeAudioElement();
  stopYtWebPlayback();
}

function syncAudioElement(next: PlayerStateDto): void {
  const el = getAudioElement();
  if (!el) return;

  const streamUrl = next.activeStreamUrl ?? null;
  if (!streamUrl || next.status === "stopped") {
    if (loadedStreamUrl !== null || loadedPlaybackKey !== null) {
      disposeAudioElement();
    }
    return;
  }

  el.volume = Math.min(1, Math.max(0, next.volume));
  const playbackKey = `${next.currentTrack?.id ?? ""}|${next.activeProvider ?? ""}|${streamUrl}`;

  if (loadedPlaybackKey !== playbackKey || loadedStreamUrl !== streamUrl) {
    disposeAudioElement();
    loadedStreamUrl = streamUrl;
    loadedPlaybackKey = playbackKey;
    el.src = streamUrl;
    if (next.positionMs > 0) {
      if (el.readyState >= 1) {
        el.currentTime = next.positionMs / 1000;
      } else {
        pendingAudioSeekSec = next.positionMs / 1000;
      }
    }
    if (next.status === "playing" || next.status === "buffering") {
      void Promise.resolve(el.play()).catch(() => {});
    }
    return;
  }

  const currentPosMs = Math.floor(el.currentTime * 1000);
  if (Math.abs(next.positionMs - currentPosMs) > 2500 && el.readyState >= 1) {
    el.currentTime = next.positionMs / 1000;
  }

  if (next.status === "playing" && el.paused) {
    void Promise.resolve(el.play()).catch(() => {});
  } else if (next.status === "paused" && !el.paused) {
    el.pause();
  }
}

export function applyPlayerEvent(next: PlayerStateDto): void {
  const trackKey = `${next.currentTrack?.id ?? ""}|${next.activeProvider ?? ""}`;
  if (trackKey !== lastAppliedTrackKey) {
    lastAppliedTrackKey = trackKey;
    lastReportedFailureKey = null;
    setPlaybackError(null);
    setYtNeedsInteraction(false);
  } else if (next.status === "stopped") {
    setYtNeedsInteraction(false);
  }

  setPlayerState({
    ...next,
    queueTracks: next.queueTracks ?? [],
    activeStreamUrl: next.activeStreamUrl ?? null,
    webPlayback: next.webPlayback ?? null,
  });
  syncAudioElement(next);
  syncYtWebPlayback(next);
}

export async function refreshPlayerState(): Promise<void> {
  const next = await tauriApi.getPlayerState();
  applyPlayerEvent(next);
}

export async function playTracks(
  tracks: CanonicalTrack[],
  startIndex: number,
  preferredProvider: ProviderId | null = null,
  perTrackPreferences: Record<string, ProviderId> | null = null,
): Promise<void> {
  if (tracks.length === 0) return;
  setPlaybackError(null);
  lastReportedFailureKey = null;
  stopOutputsBeforeSwitch();
  try {
    const next = await tauriApi.playTracks(
      tracks,
      startIndex,
      preferredProvider,
      perTrackPreferences,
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
  lastReportedFailureKey = null;
  stopOutputsBeforeSwitch();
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
  lastReportedFailureKey = null;
  stopOutputsBeforeSwitch();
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
  lastReportedFailureKey = null;
  stopOutputsBeforeSwitch();
  try {
    const next = await tauriApi.nextPlayerTrack();
    applyPlayerEvent(next);
  } catch (err) {
    setPlaybackError(extractErrorMessage(err));
  }
}

export async function previousTrack(): Promise<void> {
  setPlaybackError(null);
  lastReportedFailureKey = null;
  stopOutputsBeforeSwitch();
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
    if (audioEl.readyState >= 1) {
      audioEl.currentTime = clamped / 1000;
    } else {
      pendingAudioSeekSec = clamped / 1000;
    }
  }
  if (loadedYtKey) {
    lastYtReportedPosMs = clamped;
    sendYtCommand({ cmd: "seek", positionSec: clamped / 1000 });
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
  if (loadedYtKey) {
    lastYtVolume = clamped;
    sendYtCommand({ cmd: "volume", volume: clamped });
  }
  try {
    const updated = await tauriApi.setPlayerVolume(clamped);
    applyPlayerEvent(updated);
  } catch {
    // Preview fallback if IPC is unavailable outside Tauri.
  }
}

export { playerState, playbackError, ytNeedsInteraction };
