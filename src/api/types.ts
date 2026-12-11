export type ProviderId =
  | "spotify"
  | "apple"
  | "ytmusic"
  | "yandex"
  | "vk"
  | "soundcloud";

export type AccountStatus = "active" | "expired" | "disabled";

export type ArtistSyncStatus =
  | "synced"
  | "pending"
  | "not_found"
  | "needs_manual_link";

export type PlaybackStatus = "stopped" | "buffering" | "playing" | "paused";

export type AuthPayload =
  | {
      kind: "oauthCode";
      code: string;
      codeVerifier: string | null;
      redirectUri: string | null;
      clientId: string | null;
    }
  | {
      kind: "token";
      accessToken: string;
      refreshToken: string | null;
    }
  | {
      kind: "sessionHeaders";
      headers: Record<string, string>;
    };

export interface AccountDto {
  id: string;
  provider: ProviderId;
  displayName: string | null;
  status: AccountStatus;
  lastSyncAt: number | null;
}

export interface TrackSourceInfo {
  provider: ProviderId;
  externalId: string;
  streamQuality: string | null;
  isAvailable: boolean;
}

export interface CanonicalTrack {
  id: string;
  isrc: string | null;
  title: string;
  artistNames: string;
  durationMs: number;
  coverUrl: string | null;
  isLiked: boolean;
  sources: TrackSourceInfo[];
}

export interface ArtistSourceInfo {
  provider: ProviderId;
  externalId: string;
  isLikedRemote: boolean;
  syncStatus: ArtistSyncStatus;
}

export interface CanonicalArtist {
  id: string;
  name: string;
  avatarUrl: string | null;
  isLiked: boolean;
  sources: ArtistSourceInfo[];
}

export interface ExternalArtist {
  provider: ProviderId;
  externalId: string;
  name: string;
  avatarUrl: string | null;
  sampleTitles: string[];
}

export interface PlaylistDto {
  id: string;
  title: string;
  description: string | null;
  coverUrl: string | null;
  createdAt: number;
  updatedAt: number;
  itemCount: number;
}

export interface PlaylistItemDto {
  id: string;
  playlistId: string;
  preferredProvider: ProviderId;
  position: number;
  addedAt: number;
  track: CanonicalTrack;
}

export interface TrackCandidateDto {
  trackId: string | null;
  isrc: string | null;
  title: string;
  artistNames: string;
  durationMs: number;
  coverUrl: string | null;
  externalId: string;
  streamQuality: string | null;
  extraSources: TrackSourceInfo[];
}

export interface ProviderSearchDiagnostic {
  provider: ProviderId;
  ok: boolean;
  tracksCount: number;
  artistsCount: number;
  error: string | null;
}

export interface ProviderDiagnosticReport {
  provider: ProviderId;
  hasCredentials: boolean;
  hasAccessToken: boolean;
  hasSessionHeaders: boolean;
  searchOk: boolean;
  sampleTracksCount: number;
  message: string;
}

export interface SearchResultDto {
  localTracks: CanonicalTrack[];
  onlineTracks: CanonicalTrack[];
  artists: CanonicalArtist[];
  providerDiagnostics?: ProviderSearchDiagnostic[];
}

export interface WebPlaybackInfo {
  provider: ProviderId;
  externalId: string;
  accessToken: string;
}

export interface PlayerStateDto {
  status: PlaybackStatus;
  currentTrack: CanonicalTrack | null;
  activeProvider: ProviderId | null;
  queueTrackIds: string[];
  queueTracks?: CanonicalTrack[];
  currentIndex: number | null;
  positionMs: number;
  volume: number;
  fallbackNotice: string | null;
  activeStreamUrl?: string | null;
  webPlayback?: WebPlaybackInfo | null;
}

export interface AppError {
  code: string;
  message: string;
  provider: ProviderId | null;
}

export interface SyncQueueProgressEvent {
  pending: number;
  processing: number;
  failed: number;
}

export interface LibraryIndexedEvent {
  provider: ProviderId;
  tracksIndexed: number;
  artistsIndexed: number;
}

export interface LibrarySyncFinishedEvent {
  succeeded: number;
  failed: number;
  expired: number;
  error: string | null;
}

export interface SessionExpiredEvent {
  provider: ProviderId;
  reason: string;
}

export interface BrowserAuthResult {
  provider: ProviderId;
  account: AccountDto | null;
  error: string | null;
}

export const PROVIDER_META: Record<
  ProviderId,
  {
    code: string;
    label: string;
    accentClass: string;
    badgeBg: string;
    badgeFg: string;
  }
> = {
  yandex: {
    code: "YM",
    label: "Яндекс Музыка",
    accentClass: "text-amber-300",
    badgeBg: "#FACC15",
    badgeFg: "#0F172A",
  },
  vk: {
    code: "VK",
    label: "VK Музыка",
    accentClass: "text-blue-400",
    badgeBg: "#0077FF",
    badgeFg: "#FFFFFF",
  },
  ytmusic: {
    code: "YT",
    label: "YouTube Music",
    accentClass: "text-rose-400",
    badgeBg: "#FF0033",
    badgeFg: "#FFFFFF",
  },
  spotify: {
    code: "SP",
    label: "Spotify",
    accentClass: "text-emerald-400",
    badgeBg: "#1DB954",
    badgeFg: "#082F49",
  },
  soundcloud: {
    code: "SC",
    label: "SoundCloud",
    accentClass: "text-orange-400",
    badgeBg: "#FF5500",
    badgeFg: "#FFFFFF",
  },
  apple: {
    code: "AM",
    label: "Apple Music",
    accentClass: "text-pink-400",
    badgeBg: "#FA233B",
    badgeFg: "#FFFFFF",
  },
};
