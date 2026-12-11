import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AccountDto,
  AuthPayload,
  BrowserAuthResult,
  CanonicalArtist,
  CanonicalTrack,
  ExternalArtist,
  LibraryIndexedEvent,
  LibrarySyncFinishedEvent,
  PlayerStateDto,
  PlaylistDto,
  PlaylistItemDto,
  ProviderDiagnosticReport,
  ProviderId,
  SearchResultDto,
  SessionExpiredEvent,
  SyncQueueProgressEvent,
  TrackCandidateDto,
} from "./types";

function hasTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** Extracts a human-readable message from Tauri `AppError` payloads, `Error`, or strings. */
export function extractAppErrorMessage(err: unknown, fallback: string): string {
  if (typeof err === "string" && err.trim().length > 0) {
    return err;
  }
  if (err && typeof err === "object" && "message" in err) {
    const msg = (err as { message?: unknown }).message;
    if (typeof msg === "string" && msg.trim().length > 0) {
      return msg;
    }
  }
  if (err instanceof Error && err.message.trim().length > 0) {
    return err.message;
  }
  return fallback;
}

export const tauriApi = {
  async getPreferredProvider(): Promise<ProviderId | null> {
    if (!hasTauriRuntime()) return null;
    return invoke<ProviderId | null>("provider_get_preferred");
  },

  async setPreferredProvider(
    provider: ProviderId | null,
  ): Promise<ProviderId | null> {
    if (!hasTauriRuntime()) return provider;
    return invoke<ProviderId | null>("provider_set_preferred", { provider });
  },

  async listAccounts(): Promise<AccountDto[]> {
    if (!hasTauriRuntime()) return [];
    return invoke<AccountDto[]>("provider_list_accounts");
  },

  async connectProvider(
    provider: ProviderId,
    credentials: AuthPayload,
  ): Promise<AccountDto> {
    return invoke<AccountDto>("provider_connect", { provider, credentials });
  },

  async disconnectProvider(provider: ProviderId): Promise<void> {
    if (!hasTauriRuntime()) return;
    return invoke<void>("provider_disconnect", { provider });
  },

  async startBrowserAuth(
    provider: ProviderId,
    clientId: string | null = null,
    developerJwt: string | null = null,
  ): Promise<void> {
    return invoke<void>("provider_start_browser_auth", {
      provider,
      clientId,
      developerJwt,
    });
  },

  async diagnoseProvider(
    provider: ProviderId,
  ): Promise<ProviderDiagnosticReport> {
    if (!hasTauriRuntime()) {
      return {
        provider,
        hasCredentials: false,
        hasAccessToken: false,
        hasSessionHeaders: false,
        searchOk: false,
        sampleTracksCount: 0,
        message: "Tauri runtime не обнаружен",
      };
    }
    return invoke<ProviderDiagnosticReport>("provider_diagnose", { provider });
  },

  async searchLibrary(query: string, includeOnline: boolean): Promise<SearchResultDto> {
    if (!hasTauriRuntime()) {
      return {
        localTracks: [],
        onlineTracks: [],
        artists: [],
        providerDiagnostics: [],
      };
    }
    return invoke<SearchResultDto>("library_search", { query, includeOnline });
  },

  async getLikedTracks(limit = 100, offset = 0): Promise<CanonicalTrack[]> {
    if (!hasTauriRuntime()) return [];
    return invoke<CanonicalTrack[]>("library_get_liked_tracks", { limit, offset });
  },

  async getArtists(): Promise<CanonicalArtist[]> {
    if (!hasTauriRuntime()) return [];
    return invoke<CanonicalArtist[]>("library_get_artists");
  },

  async listPlaylists(): Promise<PlaylistDto[]> {
    if (!hasTauriRuntime()) return [];
    return invoke<PlaylistDto[]>("playlist_list");
  },

  async createPlaylist(title: string, description: string | null): Promise<PlaylistDto> {
    return invoke<PlaylistDto>("playlist_create", { title, description });
  },

  async syncLibrary(provider: ProviderId | null = null): Promise<void> {
    if (!hasTauriRuntime()) return;
    return invoke<void>("provider_sync_library", { provider });
  },

  async toggleTrackLike(trackId: string, liked: boolean): Promise<CanonicalTrack> {
    return invoke<CanonicalTrack>("track_toggle_like", { trackId, liked });
  },

  async toggleArtistLike(
    artistId: string,
    liked: boolean,
    syncAllProviders = true,
  ): Promise<CanonicalArtist> {
    return invoke<CanonicalArtist>("artist_toggle_like", {
      artistId,
      liked,
      syncAllProviders,
    });
  },

  async linkArtistSource(
    artistId: string,
    provider: ProviderId,
    externalId: string,
  ): Promise<CanonicalArtist> {
    return invoke<CanonicalArtist>("artist_link_source", {
      artistId,
      provider,
      externalId,
    });
  },

  async searchArtistCandidates(
    provider: ProviderId,
    query: string,
  ): Promise<ExternalArtist[]> {
    if (!hasTauriRuntime()) return [];
    return invoke<ExternalArtist[]>("artist_search_candidates", {
      provider,
      query,
    });
  },

  async runSyncQueue(): Promise<SyncQueueProgressEvent> {
    if (!hasTauriRuntime()) {
      return { pending: 0, processing: 0, failed: 0 };
    }
    return invoke<SyncQueueProgressEvent>("sync_queue_run");
  },

  async getPlaylistItems(playlistId: string): Promise<PlaylistItemDto[]> {
    if (!hasTauriRuntime()) return [];
    return invoke<PlaylistItemDto[]>("playlist_get_items", { playlistId });
  },

  async addTrackToPlaylist(
    playlistId: string,
    track: TrackCandidateDto,
    preferredProvider: ProviderId,
  ): Promise<PlaylistItemDto> {
    return invoke<PlaylistItemDto>("playlist_add_track", {
      playlistId,
      track,
      preferredProvider,
    });
  },

  async removePlaylistItem(playlistId: string, itemId: string): Promise<void> {
    return invoke<void>("playlist_remove_item", { playlistId, itemId });
  },

  async reorderPlaylistItem(
    playlistId: string,
    itemId: string,
    newPosition: number,
  ): Promise<void> {
    return invoke<void>("playlist_reorder_item", {
      playlistId,
      itemId,
      newPosition,
    });
  },

  async exportPlaylistJson(playlistId: string): Promise<string> {
    return invoke<string>("playlist_export_json", { playlistId });
  },

  async importPlaylistJson(rawJson: string): Promise<PlaylistDto> {
    return invoke<PlaylistDto>("playlist_import_json", { rawJson });
  },

  async getPlayerState(): Promise<PlayerStateDto> {
    if (!hasTauriRuntime()) {
      return {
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
    }
    return invoke<PlayerStateDto>("player_get_state");
  },

  async playQueue(
    trackIds: string[],
    startIndex: number,
    preferredProvider: ProviderId | null = null,
  ): Promise<PlayerStateDto> {
    return invoke<PlayerStateDto>("player_play_queue", {
      trackIds,
      startIndex,
      preferredProvider,
    });
  },

  async playTracks(
    tracks: CanonicalTrack[],
    startIndex: number,
    preferredProvider: ProviderId | null = null,
    perTrackPreferences: Record<string, ProviderId> | null = null,
  ): Promise<PlayerStateDto> {
    return invoke<PlayerStateDto>("player_play_tracks", {
      tracks,
      startIndex,
      preferredProvider,
      perTrackPreferences,
    });
  },

  async selectPlayerSource(
    trackId: string,
    provider: ProviderId,
  ): Promise<PlayerStateDto> {
    return invoke<PlayerStateDto>("player_select_source", {
      trackId,
      provider,
    });
  },

  async togglePlayerPause(): Promise<PlayerStateDto> {
    return invoke<PlayerStateDto>("player_toggle_pause");
  },

  async nextPlayerTrack(): Promise<PlayerStateDto> {
    return invoke<PlayerStateDto>("player_next");
  },

  async previousPlayerTrack(): Promise<PlayerStateDto> {
    return invoke<PlayerStateDto>("player_previous");
  },

  async seekPlayer(positionMs: number): Promise<PlayerStateDto> {
    return invoke<PlayerStateDto>("player_seek", {
      positionMs: Math.max(0, Math.round(positionMs)),
    });
  },

  async reportPlayerProgress(
    positionMs: number,
    finished: boolean,
  ): Promise<PlayerStateDto> {
    return invoke<PlayerStateDto>("player_report_progress", {
      positionMs: Math.max(0, Math.round(positionMs)),
      finished,
    });
  },

  async reportPlaybackError(
    provider: ProviderId,
    reason: string,
  ): Promise<PlayerStateDto> {
    return invoke<PlayerStateDto>("player_report_playback_error", {
      provider,
      reason,
    });
  },

  async setPlayerVolume(volume: number): Promise<PlayerStateDto> {
    return invoke<PlayerStateDto>("player_set_volume", { volume });
  },

  async getAudioDiagnostic(): Promise<string | null> {
    if (!hasTauriRuntime()) return null;
    return invoke<string | null>("player_get_audio_diagnostic");
  },

  async getYtEmbedBase(): Promise<string | null> {
    if (!hasTauriRuntime()) return null;
    return invoke<string>("player_get_yt_embed_base");
  },

  async onPlayerStateChanged(
    handler: (payload: PlayerStateDto) => void,
  ): Promise<UnlistenFn> {
    if (!hasTauriRuntime()) return () => {};
    return listen<PlayerStateDto>("player://state-changed", (event) => {
      handler(event.payload);
    });
  },

  async onSyncQueueUpdated(
    handler: (payload: SyncQueueProgressEvent) => void,
  ): Promise<UnlistenFn> {
    if (!hasTauriRuntime()) return () => {};
    return listen<SyncQueueProgressEvent>("sync://queue-updated", (event) => {
      handler(event.payload);
    });
  },

  async onLibraryIndexed(
    handler: (payload: LibraryIndexedEvent) => void,
  ): Promise<UnlistenFn> {
    if (!hasTauriRuntime()) return () => {};
    return listen<LibraryIndexedEvent>("library://indexed", (event) => {
      handler(event.payload);
    });
  },

  async onLibrarySyncFinished(
    handler: (payload: LibrarySyncFinishedEvent) => void,
  ): Promise<UnlistenFn> {
    if (!hasTauriRuntime()) return () => {};
    return listen<LibrarySyncFinishedEvent>("library://sync-finished", (event) => {
      handler(event.payload);
    });
  },

  async onSessionExpired(
    handler: (payload: SessionExpiredEvent) => void,
  ): Promise<UnlistenFn> {
    if (!hasTauriRuntime()) return () => {};
    return listen<SessionExpiredEvent>("auth://session-expired", (event) => {
      handler(event.payload);
    });
  },

  async onBrowserAuthCompleted(
    handler: (payload: BrowserAuthResult) => void,
  ): Promise<UnlistenFn> {
    if (!hasTauriRuntime()) return () => {};
    return listen<BrowserAuthResult>("auth://browser-completed", (event) => {
      handler(event.payload);
    });
  },
};
