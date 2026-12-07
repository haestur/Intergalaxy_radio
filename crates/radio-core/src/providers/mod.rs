//! Streaming provider trait and isolated provider adapters.
//!
//! Each streaming service lives in its own module and must not depend on any
//! other provider module.

use async_trait::async_trait;

use crate::error::ProviderError;
use crate::models::{
    AccountProfile, AuthPayload, ExternalArtist, ExternalTrack, ProviderId, StreamPayload,
    UserLibrarySnapshot,
};

/// Unified async interface implemented by all 6 music streaming adapters.
#[async_trait]
pub trait MusicProvider: Send + Sync {
    /// Returns the provider identifier implemented by this adapter.
    fn id(&self) -> ProviderId;

    /// Authenticates or exchanges credentials and returns the user profile.
    async fn authenticate(&self, payload: AuthPayload) -> Result<AccountProfile, ProviderError>;

    /// Refreshes an expired access token using stored credentials.
    async fn refresh_session(&self) -> Result<(), ProviderError>;

    /// Searches tracks on this provider.
    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalTrack>, ProviderError>;

    /// Searches artists on this provider.
    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalArtist>, ProviderError>;

    /// Resolves a playable stream payload for a provider-specific track ID.
    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError>;

    /// Sets or removes a remote like on a track.
    async fn set_track_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError>;

    /// Sets or removes a remote like/follow on an artist.
    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError>;

    /// Fetches the user's liked tracks and artists snapshot for initial indexing.
    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError>;
}
