//! Apple Music API v1 & MusicKit JS provider adapter.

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

const DEFAULT_API_BASE: &str = "https://api.music.apple.com";

/// Adapter for Apple Music API v1 and MusicKit JS Widevine DRM streams.
pub struct AppleMusicProvider {
    client: Client,
    secrets: Arc<dyn SecretStore>,
    api_base: String,
}

impl AppleMusicProvider {
    /// Creates a production [`AppleMusicProvider`] pointing to `api.music.apple.com`.
    pub fn new(secrets: Arc<dyn SecretStore>) -> Result<Self, ProviderError> {
        Self::with_base_url(secrets, DEFAULT_API_BASE)
    }

    /// Creates an [`AppleMusicProvider`] with a custom base URL (for `wiremock` tests).
    pub fn with_base_url(
        secrets: Arc<dyn SecretStore>,
        api_base: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        Ok(Self {
            client: build_http_client()?,
            secrets,
            api_base: api_base.into(),
        })
    }

    fn apply_auth(
        req: reqwest::RequestBuilder,
        creds: &StoredCredentials,
    ) -> Result<reqwest::RequestBuilder, ProviderError> {
        let user_token = require_access_token(ProviderId::Apple, creds)?;
        let mut builder = req.header("Music-User-Token", user_token);
        if let Some(dev_jwt) = creds
            .refresh_token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            builder = builder.bearer_auth(dev_jwt);
        }
        Ok(builder)
    }
}

#[async_trait]
impl MusicProvider for AppleMusicProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Apple
    }

    async fn authenticate(&self, payload: AuthPayload) -> Result<AccountProfile, ProviderError> {
        let (user_token, developer_jwt) = match payload {
            AuthPayload::Token {
                access_token,
                refresh_token,
            } => (access_token, refresh_token),
            AuthPayload::SessionHeaders { headers } => {
                let user_token = headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("music-user-token"))
                    .map(|(_, v)| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
                    .ok_or(ProviderError::AuthExpired {
                        provider: ProviderId::Apple,
                    })?;
                let dev_jwt = headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                    .map(|(_, v)| {
                        let trimmed = v.trim();
                        if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
                            trimmed[7..].trim().to_owned()
                        } else {
                            trimmed.to_owned()
                        }
                    })
                    .filter(|v| !v.is_empty());
                (user_token, dev_jwt)
            }
            AuthPayload::OAuthCode { .. } => {
                return Err(ProviderError::AuthExpired {
                    provider: ProviderId::Apple,
                });
            }
        };

        let creds = StoredCredentials {
            access_token: Some(user_token),
            refresh_token: developer_jwt,
            ..StoredCredentials::default()
        };

        let url = join_url(ProviderId::Apple, &self.api_base, "v1/me/storefront")?;
        let req = Self::apply_auth(self.client.get(url), &creds)?;
        let resp = req.send().await?;
        let storefront_res: AppleStorefrontResponse = decode_json(ProviderId::Apple, resp).await?;
        let storefront_id = storefront_res
            .data
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| "us".to_owned());

        let mut updated_creds = creds;
        updated_creds.external_user_id = Some(storefront_id.clone());
        save_credentials(self.secrets.as_ref(), ProviderId::Apple, &updated_creds)
            .await
            .map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Apple,
                details: format!("secret save failed: {err}"),
            })?;

        info!(provider = "apple", "authenticated apple music");
        Ok(AccountProfile {
            external_user_id: storefront_id.clone(),
            display_name: Some(format!("Apple Music ({storefront_id})")),
        })
    }

    async fn refresh_session(&self) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Apple).await?;
        let _ = require_access_token(ProviderId::Apple, &creds)?;
        Ok(())
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalTrack>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Apple).await?;
        let storefront = creds.external_user_id.as_deref().unwrap_or("us");
        let mut url = join_url(
            ProviderId::Apple,
            &self.api_base,
            &format!("v1/catalog/{storefront}/search"),
        )?;
        url.query_pairs_mut()
            .append_pair("term", query)
            .append_pair("types", "songs")
            .append_pair("limit", &limit.clamp(1, 25).to_string());

        let req = Self::apply_auth(self.client.get(url), &creds)?;
        let resp = req.send().await?;
        let parsed: AppleCatalogSearchResponse = decode_json(ProviderId::Apple, resp).await?;
        Ok(parsed
            .results
            .songs
            .map(|s| s.data.into_iter().map(Into::into).collect())
            .unwrap_or_default())
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalArtist>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Apple).await?;
        let storefront = creds.external_user_id.as_deref().unwrap_or("us");
        let mut url = join_url(
            ProviderId::Apple,
            &self.api_base,
            &format!("v1/catalog/{storefront}/search"),
        )?;
        url.query_pairs_mut()
            .append_pair("term", query)
            .append_pair("types", "artists")
            .append_pair("limit", &limit.clamp(1, 25).to_string());

        let req = Self::apply_auth(self.client.get(url), &creds)?;
        let resp = req.send().await?;
        let parsed: AppleCatalogSearchResponse = decode_json(ProviderId::Apple, resp).await?;
        Ok(parsed
            .results
            .artists
            .map(|a| a.data.into_iter().map(Into::into).collect())
            .unwrap_or_default())
    }

    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Apple).await?;
        let user_token = require_access_token(ProviderId::Apple, &creds)?;
        Ok(StreamPayload::WebPlayback {
            provider: ProviderId::Apple,
            external_id: external_id.to_owned(),
            access_token: user_token.to_owned(),
        })
    }

    async fn set_track_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Apple).await?;
        let url = join_url(
            ProviderId::Apple,
            &self.api_base,
            &format!("v1/me/ratings/songs/{external_id}"),
        )?;
        let req = if liked {
            let body = serde_json::json!({
                "type": "rating",
                "attributes": { "value": 1 }
            });
            Self::apply_auth(self.client.put(url), &creds)?.json(&body)
        } else {
            Self::apply_auth(self.client.delete(url), &creds)?
        };
        let resp = req.send().await?;
        ensure_success(ProviderId::Apple, resp).await.map(|_| ())
    }

    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Apple).await?;
        let url = join_url(
            ProviderId::Apple,
            &self.api_base,
            &format!("v1/me/ratings/artists/{external_id}"),
        )?;
        let req = if liked {
            let body = serde_json::json!({
                "type": "rating",
                "attributes": { "value": 1 }
            });
            Self::apply_auth(self.client.put(url), &creds)?.json(&body)
        } else {
            Self::apply_auth(self.client.delete(url), &creds)?
        };
        let resp = req.send().await?;
        ensure_success(ProviderId::Apple, resp).await.map(|_| ())
    }

    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Apple).await?;
        let mut songs_url = join_url(ProviderId::Apple, &self.api_base, "v1/me/library/songs")?;
        songs_url.query_pairs_mut().append_pair("limit", "50");
        let songs_resp = Self::apply_auth(self.client.get(songs_url), &creds)?
            .send()
            .await?;
        let songs: AppleDataList<AppleSongResource> =
            decode_json(ProviderId::Apple, songs_resp).await?;

        let mut artists_url = join_url(ProviderId::Apple, &self.api_base, "v1/me/library/artists")?;
        artists_url.query_pairs_mut().append_pair("limit", "50");
        let artists_resp = Self::apply_auth(self.client.get(artists_url), &creds)?
            .send()
            .await?;
        let artists: AppleDataList<AppleArtistResource> =
            decode_json(ProviderId::Apple, artists_resp).await?;

        Ok(UserLibrarySnapshot {
            liked_tracks: songs
                .data
                .into_iter()
                .map(|song| {
                    let mut track: ExternalTrack = song.into();
                    track.is_liked = true;
                    track
                })
                .collect(),
            liked_artists: artists.data.into_iter().map(Into::into).collect(),
        })
    }
}

#[derive(Debug, Deserialize)]
struct AppleStorefrontResponse {
    data: Vec<AppleStorefrontItem>,
}

#[derive(Debug, Deserialize)]
struct AppleStorefrontItem {
    id: String,
}

#[derive(Debug, Deserialize)]
struct AppleCatalogSearchResponse {
    results: AppleSearchResults,
}

#[derive(Debug, Deserialize)]
struct AppleSearchResults {
    songs: Option<AppleDataList<AppleSongResource>>,
    artists: Option<AppleDataList<AppleArtistResource>>,
}

#[derive(Debug, Deserialize)]
struct AppleDataList<T> {
    data: Vec<T>,
}

#[derive(Debug, Deserialize)]
struct AppleSongResource {
    id: String,
    attributes: AppleSongAttributes,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppleSongAttributes {
    name: String,
    artist_name: String,
    duration_in_millis: Option<u64>,
    isrc: Option<String>,
    artwork: Option<AppleArtwork>,
}

#[derive(Debug, Deserialize)]
struct AppleArtistResource {
    id: String,
    attributes: AppleArtistAttributes,
}

#[derive(Debug, Deserialize)]
struct AppleArtistAttributes {
    name: String,
    artwork: Option<AppleArtwork>,
}

#[derive(Debug, Deserialize)]
struct AppleArtwork {
    url: String,
}

impl From<AppleSongResource> for ExternalTrack {
    fn from(item: AppleSongResource) -> Self {
        let cover_url = item
            .attributes
            .artwork
            .map(|a| a.url.replace("{w}", "300").replace("{h}", "300"));
        Self {
            provider: ProviderId::Apple,
            external_id: item.id,
            isrc: item.attributes.isrc,
            title: item.attributes.name,
            artist_names: item.attributes.artist_name,
            duration_ms: item.attributes.duration_in_millis.unwrap_or(0),
            cover_url,
            stream_quality: Some("alac_aac".to_owned()),
            is_liked: false,
        }
    }
}

impl From<AppleArtistResource> for ExternalArtist {
    fn from(item: AppleArtistResource) -> Self {
        let avatar_url = item
            .attributes
            .artwork
            .map(|a| a.url.replace("{w}", "300").replace("{h}", "300"));
        Self {
            provider: ProviderId::Apple,
            external_id: item.id,
            name: item.attributes.name,
            avatar_url,
            sample_titles: Vec::new(),
        }
    }
}
