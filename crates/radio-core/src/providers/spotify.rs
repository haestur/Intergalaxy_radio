//! Spotify Web API v1 & Web Playback SDK provider adapter.

use std::sync::Arc;

use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;
use tracing::info;

use crate::crypto::{save_credentials, SecretStore, StoredCredentials};
use crate::error::ProviderError;
use crate::models::{
    AccountProfile, AuthPayload, ExternalArtist, ExternalTrack, ProviderId, StreamPayload,
    UserLibrarySnapshot,
};

use super::http::{
    build_http_client, decode_json, ensure_success, join_url, require_access_token,
    require_credentials,
};
use super::MusicProvider;

const DEFAULT_API_BASE: &str = "https://api.spotify.com";
const DEFAULT_ACCOUNTS_BASE: &str = "https://accounts.spotify.com";

/// Adapter for Spotify Web API v1 and Web Playback SDK streams.
pub struct SpotifyProvider {
    client: Client,
    secrets: Arc<dyn SecretStore>,
    api_base: String,
    accounts_base: String,
}

impl SpotifyProvider {
    /// Creates a production [`SpotifyProvider`] pointing to official Spotify endpoints.
    pub fn new(secrets: Arc<dyn SecretStore>) -> Result<Self, ProviderError> {
        Self::with_base_urls(secrets, DEFAULT_API_BASE, DEFAULT_ACCOUNTS_BASE)
    }

    /// Creates a [`SpotifyProvider`] with custom base URLs (for `wiremock` tests).
    pub fn with_base_urls(
        secrets: Arc<dyn SecretStore>,
        api_base: impl Into<String>,
        accounts_base: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        Ok(Self {
            client: build_http_client()?,
            secrets,
            api_base: api_base.into(),
            accounts_base: accounts_base.into(),
        })
    }

    async fn fetch_profile(&self, access_token: &str) -> Result<AccountProfile, ProviderError> {
        let url = join_url(ProviderId::Spotify, &self.api_base, "v1/me")?;
        let resp = self
            .client
            .get(url)
            .bearer_auth(access_token)
            .send()
            .await?;
        let profile: SpotifyProfile = decode_json(ProviderId::Spotify, resp).await?;
        Ok(AccountProfile {
            external_user_id: profile.id,
            display_name: profile.display_name,
        })
    }
}

#[async_trait]
impl MusicProvider for SpotifyProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Spotify
    }

    async fn authenticate(&self, payload: AuthPayload) -> Result<AccountProfile, ProviderError> {
        let (access_token, refresh_token, client_id) = match payload {
            AuthPayload::Token {
                access_token,
                refresh_token,
            } => (access_token, refresh_token, None),
            AuthPayload::OAuthCode {
                code,
                code_verifier,
                redirect_uri,
                client_id,
            } => {
                let token_url = join_url(ProviderId::Spotify, &self.accounts_base, "api/token")?;
                let mut params = vec![
                    ("grant_type", "authorization_code".to_owned()),
                    ("code", code),
                ];
                if let Some(cid) = client_id.as_ref().filter(|s| !s.trim().is_empty()) {
                    params.push(("client_id", cid.clone()));
                }
                if let Some(verifier) = code_verifier {
                    params.push(("code_verifier", verifier));
                }
                if let Some(uri) = redirect_uri {
                    params.push(("redirect_uri", uri));
                }
                let resp = self.client.post(token_url).form(&params).send().await?;
                let token_res: SpotifyTokenResponse =
                    decode_json(ProviderId::Spotify, resp).await?;
                (token_res.access_token, token_res.refresh_token, client_id)
            }
            AuthPayload::SessionHeaders { .. } => {
                return Err(ProviderError::AuthExpired {
                    provider: ProviderId::Spotify,
                });
            }
        };

        let profile = self.fetch_profile(&access_token).await?;
        let creds = StoredCredentials {
            access_token: Some(access_token),
            refresh_token,
            external_user_id: Some(profile.external_user_id.clone()),
            client_id,
            ..StoredCredentials::default()
        };
        save_credentials(self.secrets.as_ref(), ProviderId::Spotify, &creds)
            .await
            .map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Spotify,
                details: format!("secret save failed: {err}"),
            })?;

        info!(provider = "spotify", "authenticated spotify account");
        Ok(profile)
    }

    async fn refresh_session(&self) -> Result<(), ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Spotify).await?;
        let refresh = creds
            .refresh_token
            .clone()
            .filter(|r| !r.trim().is_empty())
            .ok_or(ProviderError::AuthExpired {
                provider: ProviderId::Spotify,
            })?;

        let token_url = join_url(ProviderId::Spotify, &self.accounts_base, "api/token")?;
        let mut params = vec![
            ("grant_type", "refresh_token".to_owned()),
            ("refresh_token", refresh),
        ];
        if let Some(cid) = creds.client_id.as_ref().filter(|s| !s.trim().is_empty()) {
            params.push(("client_id", cid.clone()));
        }
        let resp = self.client.post(token_url).form(&params).send().await?;
        let token_res: SpotifyTokenResponse = decode_json(ProviderId::Spotify, resp).await?;

        creds.access_token = Some(token_res.access_token);
        if let Some(new_refresh) = token_res.refresh_token {
            creds.refresh_token = Some(new_refresh);
        }
        save_credentials(self.secrets.as_ref(), ProviderId::Spotify, &creds)
            .await
            .map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Spotify,
                details: format!("secret update failed: {err}"),
            })
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalTrack>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Spotify).await?;
        let token = require_access_token(ProviderId::Spotify, &creds)?;
        let mut url = join_url(ProviderId::Spotify, &self.api_base, "v1/search")?;
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("type", "track")
            .append_pair("limit", &limit.clamp(1, 50).to_string());

        let resp = self.client.get(url).bearer_auth(token).send().await?;
        let parsed: SpotifySearchTracksResponse = decode_json(ProviderId::Spotify, resp).await?;
        Ok(parsed
            .tracks
            .map(|p| {
                p.items
                    .into_iter()
                    .flatten()
                    .filter(|t| t.id.as_deref().is_some_and(|id| !id.is_empty()))
                    .map(Into::into)
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalArtist>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Spotify).await?;
        let token = require_access_token(ProviderId::Spotify, &creds)?;
        let mut url = join_url(ProviderId::Spotify, &self.api_base, "v1/search")?;
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("type", "artist")
            .append_pair("limit", &limit.clamp(1, 50).to_string());

        let resp = self.client.get(url).bearer_auth(token).send().await?;
        let parsed: SpotifySearchArtistsResponse = decode_json(ProviderId::Spotify, resp).await?;
        Ok(parsed
            .artists
            .map(|p| p.items.into_iter().flatten().map(Into::into).collect())
            .unwrap_or_default())
    }

    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Spotify).await?;
        let token = require_access_token(ProviderId::Spotify, &creds)?;
        let url = join_url(
            ProviderId::Spotify,
            &self.api_base,
            &format!("v1/tracks/{external_id}"),
        )?;
        let resp = self.client.get(url).bearer_auth(token).send().await?;
        let track: SpotifyTrackItem = decode_json(ProviderId::Spotify, resp).await?;
        if track.is_playable == Some(false) {
            return Err(ProviderError::StreamUnavailable {
                provider: ProviderId::Spotify,
                reason: "track is not playable in current region".to_owned(),
            });
        }
        Ok(StreamPayload::WebPlayback {
            provider: ProviderId::Spotify,
            external_id: track.id.unwrap_or_else(|| external_id.to_owned()),
            access_token: token.to_owned(),
        })
    }

    async fn set_track_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Spotify).await?;
        let token = require_access_token(ProviderId::Spotify, &creds)?;
        let mut url = join_url(ProviderId::Spotify, &self.api_base, "v1/me/tracks")?;
        url.query_pairs_mut().append_pair("ids", external_id);

        let req = if liked {
            self.client.put(url)
        } else {
            self.client.delete(url)
        };
        let resp = req.bearer_auth(token).send().await?;
        ensure_success(ProviderId::Spotify, resp).await.map(|_| ())
    }

    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Spotify).await?;
        let token = require_access_token(ProviderId::Spotify, &creds)?;
        let mut url = join_url(ProviderId::Spotify, &self.api_base, "v1/me/following")?;
        url.query_pairs_mut()
            .append_pair("type", "artist")
            .append_pair("ids", external_id);

        let req = if liked {
            self.client.put(url)
        } else {
            self.client.delete(url)
        };
        let resp = req.bearer_auth(token).send().await?;
        ensure_success(ProviderId::Spotify, resp).await.map(|_| ())
    }

    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Spotify).await?;
        let token = require_access_token(ProviderId::Spotify, &creds)?;

        let mut liked_tracks = Vec::new();
        let mut next_tracks_url: Option<String> = {
            let mut u = join_url(ProviderId::Spotify, &self.api_base, "v1/me/tracks")?;
            u.query_pairs_mut().append_pair("limit", "50");
            Some(u.to_string())
        };
        for _ in 0..10 {
            let Some(url_str) = next_tracks_url.take() else {
                break;
            };
            let tracks_resp = self.client.get(&url_str).bearer_auth(token).send().await?;
            let saved_tracks: SpotifySavedTracksResponse =
                decode_json(ProviderId::Spotify, tracks_resp).await?;
            for entry in saved_tracks.items {
                if let Some(track_item) = entry.track {
                    if track_item.id.as_deref().is_some_and(|id| !id.is_empty()) {
                        let mut track: ExternalTrack = track_item.into();
                        track.is_liked = true;
                        liked_tracks.push(track);
                    }
                }
            }
            next_tracks_url = saved_tracks.next;
        }

        let mut liked_artists = Vec::new();
        let mut next_artists_url: Option<String> = {
            let mut u = join_url(ProviderId::Spotify, &self.api_base, "v1/me/following")?;
            u.query_pairs_mut()
                .append_pair("type", "artist")
                .append_pair("limit", "50");
            Some(u.to_string())
        };
        for _ in 0..10 {
            let Some(url_str) = next_artists_url.take() else {
                break;
            };
            let artists_resp = self.client.get(&url_str).bearer_auth(token).send().await?;
            let followed_artists: SpotifySearchArtistsResponse =
                decode_json(ProviderId::Spotify, artists_resp).await?;
            if let Some(paging) = followed_artists.artists {
                for artist in paging.items.into_iter().flatten() {
                    liked_artists.push(artist.into());
                }
                next_artists_url = paging.next;
            }
        }

        Ok(UserLibrarySnapshot {
            liked_tracks,
            liked_artists,
        })
    }
}

#[derive(Debug, Deserialize)]
struct SpotifyProfile {
    id: String,
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct SpotifyTokenResponse {
    access_token: String,
    refresh_token: Option<String>,
}

impl std::fmt::Debug for SpotifyTokenResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpotifyTokenResponse")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct SpotifySearchTracksResponse {
    tracks: Option<SpotifyPaging<SpotifyTrackItem>>,
}

#[derive(Debug, Deserialize)]
struct SpotifySearchArtistsResponse {
    artists: Option<SpotifyPaging<SpotifyArtistItem>>,
}

#[derive(Debug, Deserialize)]
struct SpotifySavedTracksResponse {
    #[serde(default)]
    items: Vec<SpotifySavedTrackEntry>,
    next: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SpotifySavedTrackEntry {
    track: Option<SpotifyTrackItem>,
}

#[derive(Debug, Deserialize)]
struct SpotifyPaging<T> {
    #[serde(default = "Vec::new")]
    items: Vec<Option<T>>,
    next: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SpotifyTrackItem {
    id: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    duration_ms: u64,
    is_playable: Option<bool>,
    #[serde(default)]
    artists: Vec<SpotifySimpleArtist>,
    album: Option<SpotifySimpleAlbum>,
    external_ids: Option<SpotifyExternalIds>,
}

#[derive(Debug, Deserialize)]
struct SpotifySimpleArtist {
    name: String,
}

#[derive(Debug, Deserialize)]
struct SpotifySimpleAlbum {
    images: Vec<SpotifyImage>,
}

#[derive(Debug, Deserialize)]
struct SpotifyImage {
    url: String,
}

#[derive(Debug, Deserialize)]
struct SpotifyExternalIds {
    isrc: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SpotifyArtistItem {
    id: String,
    name: String,
    images: Option<Vec<SpotifyImage>>,
}

impl From<SpotifyTrackItem> for ExternalTrack {
    fn from(item: SpotifyTrackItem) -> Self {
        let artist_names = item
            .artists
            .into_iter()
            .map(|a| a.name)
            .collect::<Vec<_>>()
            .join(", ");
        let cover_url = item
            .album
            .and_then(|album| album.images.into_iter().next())
            .map(|img| img.url);
        let isrc = item.external_ids.and_then(|ids| ids.isrc);
        Self {
            provider: ProviderId::Spotify,
            external_id: item.id.unwrap_or_default(),
            isrc,
            title: item.name,
            artist_names,
            duration_ms: item.duration_ms,
            cover_url,
            stream_quality: Some("ogg_320".to_owned()),
            is_liked: false,
        }
    }
}

impl From<SpotifyArtistItem> for ExternalArtist {
    fn from(item: SpotifyArtistItem) -> Self {
        let avatar_url = item
            .images
            .and_then(|imgs| imgs.into_iter().next())
            .map(|img| img.url);
        Self {
            provider: ProviderId::Spotify,
            external_id: item.id,
            name: item.name,
            avatar_url,
            sample_titles: Vec::new(),
        }
    }
}
