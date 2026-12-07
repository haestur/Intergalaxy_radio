//! Canonical domain models and IPC Data Transfer Objects (DTOs).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

/// Supported streaming music service identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    /// Spotify.
    Spotify,
    /// Apple Music.
    Apple,
    /// YouTube Music.
    Ytmusic,
    /// Yandex Music.
    Yandex,
    /// VK Music.
    Vk,
    /// SoundCloud.
    Soundcloud,
}

impl ProviderId {
    /// Returns all supported providers in canonical display order.
    #[must_use]
    pub const fn all() -> [Self; 6] {
        [
            Self::Yandex,
            Self::Vk,
            Self::Ytmusic,
            Self::Spotify,
            Self::Soundcloud,
            Self::Apple,
        ]
    }

    /// Returns the lowercase string identifier stored in SQLite.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spotify => "spotify",
            Self::Apple => "apple",
            Self::Ytmusic => "ytmusic",
            Self::Yandex => "yandex",
            Self::Vk => "vk",
            Self::Soundcloud => "soundcloud",
        }
    }

    /// Parses a provider identifier from its SQLite string representation.
    #[must_use]
    pub fn from_db_str(value: &str) -> Option<Self> {
        match value {
            "spotify" => Some(Self::Spotify),
            "apple" => Some(Self::Apple),
            "ytmusic" => Some(Self::Ytmusic),
            "yandex" => Some(Self::Yandex),
            "vk" => Some(Self::Vk),
            "soundcloud" => Some(Self::Soundcloud),
            _ => None,
        }
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Connection status of a linked streaming account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountStatus {
    /// Token is valid and ready for requests.
    Active,
    /// Session expired and requires re-authentication.
    Expired,
    /// Account disabled by user.
    Disabled,
}

impl AccountStatus {
    /// Returns the lowercase string representation stored in SQLite.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Expired => "expired",
            Self::Disabled => "disabled",
        }
    }

    /// Parses an account status from its SQLite string representation.
    #[must_use]
    pub fn from_db_str(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "expired" => Some(Self::Expired),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }
}

/// Account metadata exposed to the UI (never contains secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountDto {
    /// Unique account UUID.
    pub id: String,
    /// Streaming provider identifier.
    pub provider: ProviderId,
    /// User display name on the platform.
    pub display_name: Option<String>,
    /// Current connection status.
    pub status: AccountStatus,
    /// Unix timestamp (seconds) of the last completed library sync.
    pub last_sync_at: Option<i64>,
}

/// Authentication payload supplied when connecting a provider.
///
/// Implements a redacted [`fmt::Debug`] so tokens and cookies never appear in logs.
#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AuthPayload {
    /// OAuth 2.0 authorization code + PKCE verifier.
    #[serde(rename = "oauthCode")]
    OAuthCode {
        /// Authorization code returned by OAuth callback.
        code: String,
        /// PKCE verifier if used.
        #[serde(default)]
        code_verifier: Option<String>,
        /// Redirect URI used in the authorization request.
        #[serde(default)]
        redirect_uri: Option<String>,
        /// OAuth client ID used in PKCE token exchange.
        #[serde(default)]
        client_id: Option<String>,
    },
    /// Direct access token (and optional refresh token).
    Token {
        /// OAuth or service access token.
        access_token: String,
        /// Optional refresh token.
        refresh_token: Option<String>,
    },
    /// Session cookie / custom headers import (e.g., YouTube Music).
    SessionHeaders {
        /// Serialized cookie or header map.
        headers: HashMap<String, String>,
    },
}

impl fmt::Debug for AuthPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OAuthCode {
                redirect_uri,
                client_id,
                ..
            } => f
                .debug_struct("OAuthCode")
                .field("code", &"[REDACTED]")
                .field("code_verifier", &"[REDACTED]")
                .field("redirect_uri", redirect_uri)
                .field("has_client_id", &client_id.is_some())
                .finish(),
            Self::Token { refresh_token, .. } => f
                .debug_struct("Token")
                .field("access_token", &"[REDACTED]")
                .field("has_refresh_token", &refresh_token.is_some())
                .finish(),
            Self::SessionHeaders { headers } => f
                .debug_struct("SessionHeaders")
                .field("header_count", &headers.len())
                .field("headers", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Audio stream resolution result for playback.
///
/// Implements a redacted [`fmt::Debug`] so access tokens and auth headers are masked.
#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum StreamPayload {
    /// Direct audio URL decoded natively by `symphonia` + `rodio`.
    DirectUrl {
        /// Stream URL.
        url: String,
        /// Container or codec format (e.g., `mp3`, `aac`, `opus`, `flac`, `hls`).
        format: String,
        /// Nominal bitrate in kbps.
        bitrate_kbps: u32,
        /// Optional HTTP headers required when fetching the stream.
        headers: HashMap<String, String>,
    },
    /// DRM-protected stream played via an embedded WebView SDK controller.
    WebPlayback {
        /// Provider (`spotify` or `apple`).
        provider: ProviderId,
        /// External track URI/ID.
        external_id: String,
        /// Ephemeral access token for the WebView player SDK.
        access_token: String,
    },
}

impl fmt::Debug for StreamPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DirectUrl {
                format,
                bitrate_kbps,
                headers,
                ..
            } => f
                .debug_struct("DirectUrl")
                .field("url", &"[REDACTED]")
                .field("format", format)
                .field("bitrate_kbps", bitrate_kbps)
                .field("header_count", &headers.len())
                .finish(),
            Self::WebPlayback {
                provider,
                external_id,
                ..
            } => f
                .debug_struct("WebPlayback")
                .field("provider", provider)
                .field("external_id", external_id)
                .field("access_token", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Availability metadata for a track on a single provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackSourceInfo {
    /// Provider hosting this source.
    pub provider: ProviderId,
    /// Provider-specific track ID.
    pub external_id: String,
    /// Human-readable quality label (e.g., `flac`, `mp3_320`, `opus_160`).
    pub stream_quality: Option<String>,
    /// Whether the source is currently playable.
    pub is_available: bool,
}

/// Deduplicated canonical track aggregated across streaming providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanonicalTrack {
    /// Canonical UUIDv4 identifier.
    pub id: String,
    /// Optional 12-character ISRC code.
    pub isrc: Option<String>,
    /// Display title.
    pub title: String,
    /// Comma-separated or formatted artist names.
    pub artist_names: String,
    /// Track duration in milliseconds.
    pub duration_ms: u64,
    /// Optional artwork URL.
    pub cover_url: Option<String>,
    /// Whether the track is liked locally.
    pub is_liked: bool,
    /// All known provider sources for this track.
    pub sources: Vec<TrackSourceInfo>,
}

/// Synchronization status of an artist link on a single provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtistSyncStatus {
    /// Artist is linked and remote like status matches.
    Synced,
    /// Background like/unlike job is pending in `sync_queue`.
    Pending,
    /// Automatic matching found no confident candidate.
    NotFound,
    /// Ambiguous match requires manual user selection.
    NeedsManualLink,
}

impl ArtistSyncStatus {
    /// Returns the database string representation for `artist_sources.sync_status`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Synced => "synced",
            Self::Pending => "pending",
            Self::NotFound => "not_found",
            Self::NeedsManualLink => "needs_manual_link",
        }
    }
}

/// Artist link and remote like state for a single provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistSourceInfo {
    /// Streaming provider.
    pub provider: ProviderId,
    /// Provider-specific artist ID.
    pub external_id: String,
    /// Whether the artist is liked/followed on the remote provider.
    pub is_liked_remote: bool,
    /// Synchronization status.
    pub sync_status: ArtistSyncStatus,
}

/// Canonical artist aggregated across streaming providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanonicalArtist {
    /// Canonical UUIDv4 identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Optional avatar URL.
    pub avatar_url: Option<String>,
    /// Whether the artist is liked locally.
    pub is_liked: bool,
    /// Provider links and remote like status.
    pub sources: Vec<ArtistSourceInfo>,
}

/// Hybrid playlist summary DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistDto {
    /// Playlist UUIDv4.
    pub id: String,
    /// Playlist title.
    pub title: String,
    /// Optional playlist description.
    pub description: Option<String>,
    /// Optional cover URL.
    pub cover_url: Option<String>,
    /// Creation timestamp (Unix seconds).
    pub created_at: i64,
    /// Last update timestamp (Unix seconds).
    pub updated_at: i64,
    /// Number of tracks in the playlist.
    pub item_count: u32,
}

/// Single track entry inside a hybrid playlist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistItemDto {
    /// Playlist item UUIDv4.
    pub id: String,
    /// Parent playlist ID.
    pub playlist_id: String,
    /// Preferred provider to attempt first during playback.
    pub preferred_provider: ProviderId,
    /// Zero-based position inside the playlist.
    pub position: u32,
    /// Timestamp when the item was added (Unix seconds).
    pub added_at: i64,
    /// Canonical track payload.
    pub track: CanonicalTrack,
}

/// Track candidate submitted when adding a track to a playlist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackCandidateDto {
    /// Optional existing canonical track ID.
    pub track_id: Option<String>,
    /// Optional ISRC code.
    pub isrc: Option<String>,
    /// Track title.
    pub title: String,
    /// Artist display string.
    pub artist_names: String,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Optional cover image URL.
    pub cover_url: Option<String>,
    /// External provider ID for the candidate.
    pub external_id: String,
    /// Optional quality label.
    pub stream_quality: Option<String>,
    /// Additional provider sources merged onto this track candidate.
    #[serde(default)]
    pub extra_sources: Vec<TrackSourceInfo>,
}

/// Payload emitted via `library://indexed` after importing a provider's library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryIndexedEvent {
    /// Provider whose library was indexed.
    pub provider: ProviderId,
    /// Number of tracks linked or persisted from this provider snapshot.
    pub tracks_indexed: usize,
    /// Number of artists linked or persisted from this provider snapshot.
    pub artists_indexed: usize,
}

/// Portable JSON payload for exporting and importing hybrid playlists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedPlaylist {
    /// Export schema version (`1`).
    pub version: u32,
    /// Playlist title.
    pub title: String,
    /// Optional playlist description.
    pub description: Option<String>,
    /// Ordered playlist track items.
    pub items: Vec<ExportedPlaylistItem>,
}

/// Single exported track item inside [`ExportedPlaylist`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedPlaylistItem {
    /// Preferred provider to attempt first during playback.
    pub preferred_provider: ProviderId,
    /// Optional ISRC code.
    pub isrc: Option<String>,
    /// Track title.
    pub title: String,
    /// Formatted artist names.
    pub artist_names: String,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Optional cover image URL.
    pub cover_url: Option<String>,
    /// All known provider sources for this track.
    pub sources: Vec<TrackSourceInfo>,
}

/// Progress snapshot emitted via `sync://queue-updated`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncQueueProgressEvent {
    /// Number of queued tasks waiting to execute.
    pub pending: usize,
    /// Number of tasks currently executing.
    pub processing: usize,
    /// Number of tasks that failed after max retries.
    pub failed: usize,
}

/// Operation kind queued in `sync_queue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncTaskType {
    /// Propagate an artist like to another provider.
    LikeArtist,
    /// Propagate an artist unlike to another provider.
    UnlikeArtist,
    /// Propagate a track like to another provider.
    LikeTrack,
    /// Propagate a track unlike to another provider.
    UnlikeTrack,
}

impl SyncTaskType {
    /// Database column representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LikeArtist => "like_artist",
            Self::UnlikeArtist => "unlike_artist",
            Self::LikeTrack => "like_track",
            Self::UnlikeTrack => "unlike_track",
        }
    }

    /// Parses a database `task_type` string.
    #[must_use]
    pub fn from_db_str(value: &str) -> Option<Self> {
        match value {
            "like_artist" => Some(Self::LikeArtist),
            "unlike_artist" => Some(Self::UnlikeArtist),
            "like_track" => Some(Self::LikeTrack),
            "unlike_track" => Some(Self::UnlikeTrack),
            _ => None,
        }
    }
}

/// Persistent row from `sync_queue`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncQueueTask {
    /// Auto-increment task ID.
    pub id: i64,
    /// Task kind.
    pub task_type: SyncTaskType,
    /// Target entity ID (artist or track UUID).
    pub entity_id: String,
    /// Target streaming provider.
    pub target_provider: ProviderId,
    /// Retry counter (`0..=MAX_SYNC_RETRIES`).
    pub retry_count: u32,
}

/// Diagnostic status of a single provider during aggregated search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSearchDiagnostic {
    /// Queried provider.
    pub provider: ProviderId,
    /// Whether the provider search succeeded without error.
    pub ok: bool,
    /// Number of raw tracks returned by this provider.
    pub tracks_count: usize,
    /// Number of raw artists returned by this provider.
    pub artists_count: usize,
    /// Sanitized error message if the search failed.
    pub error: Option<String>,
}

/// Safe non-secret diagnostic report for a single provider connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDiagnosticReport {
    /// Checked provider.
    pub provider: ProviderId,
    /// Whether encrypted credentials exist in `SecretStore`.
    pub has_credentials: bool,
    /// Whether an OAuth/API access token is stored.
    pub has_access_token: bool,
    /// Whether browser session headers/cookies are stored.
    pub has_session_headers: bool,
    /// Whether a live test search succeeded.
    pub search_ok: bool,
    /// Number of tracks returned by the test search (`"test"`).
    pub sample_tracks_count: usize,
    /// Diagnostic summary or exact sanitized error message.
    pub message: String,
}

/// Aggregated search results combining local FTS5 hits and online matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResultDto {
    /// Tracks matched from local SQLite FTS5.
    pub local_tracks: Vec<CanonicalTrack>,
    /// Deduplicated tracks fetched from online providers.
    pub online_tracks: Vec<CanonicalTrack>,
    /// Artists matched locally or online.
    pub artists: Vec<CanonicalArtist>,
    /// Per-provider diagnostic summary for online search.
    #[serde(default)]
    pub provider_diagnostics: Vec<ProviderSearchDiagnostic>,
}

/// Playback transport status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaybackStatus {
    /// Nothing loaded or playback stopped.
    Stopped,
    /// Fetching or buffering next audio stream.
    Buffering,
    /// Actively playing audio.
    Playing,
    /// Playback paused.
    Paused,
}

/// DRM WebView playback instruction for Spotify Web Playback SDK and Apple MusicKit JS.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPlaybackInfo {
    /// DRM streaming provider (`spotify` or `apple`).
    pub provider: ProviderId,
    /// Provider-specific track ID to load in the WebView SDK.
    pub external_id: String,
    /// Ephemeral playback token passed directly to the official WebView SDK.
    pub access_token: String,
}

impl fmt::Debug for WebPlaybackInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebPlaybackInfo")
            .field("provider", &self.provider)
            .field("external_id", &self.external_id)
            .field("access_token", &"[REDACTED]")
            .finish()
    }
}

/// Unified player state broadcast to the UI via `player://state-changed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerStateDto {
    /// Current transport status.
    pub status: PlaybackStatus,
    /// Active track if a queue item is selected.
    pub current_track: Option<CanonicalTrack>,
    /// Provider currently serving the active stream.
    pub active_provider: Option<ProviderId>,
    /// Ordered list of track IDs in the active queue.
    pub queue_track_ids: Vec<String>,
    /// Ordered canonical tracks currently in the queue.
    #[serde(default)]
    pub queue_tracks: Vec<CanonicalTrack>,
    /// Index of the current track in `queue_track_ids`.
    pub current_index: Option<usize>,
    /// Playback position in milliseconds.
    pub position_ms: u64,
    /// Normalized output volume (`0.0..=1.0`).
    pub volume: f32,
    /// Optional notice when fallback switched to another provider.
    pub fallback_notice: Option<String>,
    /// Local loopback proxy URL when audio is rendered by the WebView audio element.
    #[serde(default)]
    pub active_stream_url: Option<String>,
    /// Optional WebView DRM playback payload for Spotify or Apple Music.
    #[serde(default)]
    pub web_playback: Option<WebPlaybackInfo>,
}

impl Default for PlayerStateDto {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::Stopped,
            current_track: None,
            active_provider: None,
            queue_track_ids: Vec::new(),
            queue_tracks: Vec::new(),
            current_index: None,
            position_ms: 0,
            volume: 1.0,
            fallback_notice: None,
            active_stream_url: None,
            web_playback: None,
        }
    }
}

/// Authenticated user profile returned by a provider adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProfile {
    /// Provider-local user ID.
    pub external_user_id: String,
    /// User display name.
    pub display_name: Option<String>,
}

/// Raw track record returned by an individual provider adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalTrack {
    /// Source provider.
    pub provider: ProviderId,
    /// Provider-specific track ID.
    pub external_id: String,
    /// Optional ISRC code.
    pub isrc: Option<String>,
    /// Track title.
    pub title: String,
    /// Formatted artist names.
    pub artist_names: String,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Optional cover URL.
    pub cover_url: Option<String>,
    /// Optional stream quality label.
    pub stream_quality: Option<String>,
    /// Whether the user liked this track on the provider.
    pub is_liked: bool,
}

/// Raw artist record returned by an individual provider adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalArtist {
    /// Source provider.
    pub provider: ProviderId,
    /// Provider-specific artist ID.
    pub external_id: String,
    /// Artist name.
    pub name: String,
    /// Optional avatar URL.
    pub avatar_url: Option<String>,
    /// Sample track/album titles for cross-provider catalog verification.
    pub sample_titles: Vec<String>,
}

/// Snapshot of a user's library fetched from a single provider.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserLibrarySnapshot {
    /// Liked tracks from the provider.
    pub liked_tracks: Vec<ExternalTrack>,
    /// Followed/liked artists from the provider.
    pub liked_artists: Vec<ExternalArtist>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_and_stream_payloads_serialize_in_camel_case() {
        let raw = r#"{"kind":"token","accessToken":"abc","refreshToken":"def"}"#;
        let parsed: AuthPayload = serde_json::from_str(raw).expect("parse token auth");
        assert!(matches!(parsed, AuthPayload::Token { .. }));

        let oauth_raw = concat!(
            r#"{"kind":"oauthCode","code":"c1","#,
            r#""codeVerifier":"v1","redirectUri":"http://localhost"}"#
        );
        let parsed_oauth: AuthPayload = serde_json::from_str(oauth_raw).expect("parse oauth auth");
        assert!(matches!(parsed_oauth, AuthPayload::OAuthCode { .. }));

        let stream = StreamPayload::WebPlayback {
            provider: ProviderId::Spotify,
            external_id: "track-1".to_owned(),
            access_token: "tok".to_owned(),
        };
        let json = serde_json::to_string(&stream).expect("serialize stream");
        assert!(json.contains("\"type\":\"webPlayback\""));
        assert!(json.contains("\"externalId\":\"track-1\""));
        assert!(json.contains("\"accessToken\":\"tok\""));
    }
}
