//! SoundCloud API v2 (`api-v2.soundcloud.com`) provider adapter.

use std::collections::HashMap;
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

const DEFAULT_API_BASE: &str = "https://api-v2.soundcloud.com";

/// Adapter for SoundCloud API v2.
pub struct SoundCloudProvider {
    client: Client,
    secrets: Arc<dyn SecretStore>,
    api_base: String,
}

impl SoundCloudProvider {
    /// Creates a production [`SoundCloudProvider`] pointing to `api-v2.soundcloud.com`.
    pub fn new(secrets: Arc<dyn SecretStore>) -> Result<Self, ProviderError> {
        Self::with_base_url(secrets, DEFAULT_API_BASE)
    }

    /// Creates a [`SoundCloudProvider`] with a custom base URL (for `wiremock` tests).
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
}

#[async_trait]
impl MusicProvider for SoundCloudProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Soundcloud
    }

    async fn authenticate(&self, payload: AuthPayload) -> Result<AccountProfile, ProviderError> {
        let (access_token, refresh_token) = match payload {
            AuthPayload::Token {
                access_token,
                refresh_token,
            } => (access_token, refresh_token),
            AuthPayload::OAuthCode { .. } | AuthPayload::SessionHeaders { .. } => {
                return Err(ProviderError::AuthExpired {
                    provider: ProviderId::Soundcloud,
                });
            }
        };

        let url = join_url(ProviderId::Soundcloud, &self.api_base, "me")?;
        let resp = self
            .client
            .get(url)
            .bearer_auth(&access_token)
            .send()
            .await?;
        let profile: SoundCloudUser = decode_json(ProviderId::Soundcloud, resp).await?;
        let uid = profile.id.to_string();

        let creds = StoredCredentials {
            access_token: Some(access_token),
            refresh_token,
            external_user_id: Some(uid.clone()),
            ..StoredCredentials::default()
        };
        save_credentials(self.secrets.as_ref(), ProviderId::Soundcloud, &creds)
            .await
            .map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Soundcloud,
                details: format!("secret save failed: {err}"),
            })?;

        info!(provider = "soundcloud", "authenticated soundcloud account");
        Ok(AccountProfile {
            external_user_id: uid,
            display_name: Some(profile.username),
        })
    }

    async fn refresh_session(&self) -> Result<(), ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Soundcloud).await?;
        let refresh = creds
            .refresh_token
            .clone()
            .filter(|r| !r.trim().is_empty())
            .ok_or(ProviderError::AuthExpired {
                provider: ProviderId::Soundcloud,
            })?;

        let url = join_url(ProviderId::Soundcloud, &self.api_base, "oauth2/token")?;
        let mut params = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
        ];
        if let Some(cid) = creds.client_id.as_deref().filter(|c| !c.trim().is_empty()) {
            params.push(("client_id", cid));
        }
        let resp = self.client.post(url).form(&params).send().await?;
        let token_res: SoundCloudTokenResponse = decode_json(ProviderId::Soundcloud, resp).await?;
        creds.access_token = Some(token_res.access_token);
        if let Some(next_refresh) = token_res.refresh_token {
            creds.refresh_token = Some(next_refresh);
        }
        save_credentials(self.secrets.as_ref(), ProviderId::Soundcloud, &creds)
            .await
            .map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Soundcloud,
                details: format!("secret update failed: {err}"),
            })
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalTrack>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Soundcloud).await?;
        let token = require_access_token(ProviderId::Soundcloud, &creds)?;
        let mut url = join_url(ProviderId::Soundcloud, &self.api_base, "search/tracks")?;
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("limit", &limit.clamp(1, 50).to_string());

        let resp = self.client.get(url).bearer_auth(token).send().await?;
        let parsed: SoundCloudCollection<SoundCloudTrack> =
            decode_json(ProviderId::Soundcloud, resp).await?;
        Ok(parsed.collection.into_iter().map(Into::into).collect())
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalArtist>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Soundcloud).await?;
        let token = require_access_token(ProviderId::Soundcloud, &creds)?;
        let mut url = join_url(ProviderId::Soundcloud, &self.api_base, "search/users")?;
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("limit", &limit.clamp(1, 50).to_string());

        let resp = self.client.get(url).bearer_auth(token).send().await?;
        let parsed: SoundCloudCollection<SoundCloudUser> =
            decode_json(ProviderId::Soundcloud, resp).await?;
        Ok(parsed.collection.into_iter().map(Into::into).collect())
    }

    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Soundcloud).await?;
        let token = require_access_token(ProviderId::Soundcloud, &creds)?;
        let url = join_url(
            ProviderId::Soundcloud,
            &self.api_base,
            &format!("tracks/{external_id}"),
        )?;

        let resp = self.client.get(url).bearer_auth(token).send().await?;
        let track: SoundCloudTrack = decode_json(ProviderId::Soundcloud, resp).await?;

        let transcoding = track.media.and_then(|m| {
            let mut fallback = None;
            for item in m.transcodings {
                if item.format.protocol == "progressive" {
                    return Some(item);
                }
                if fallback.is_none() {
                    fallback = Some(item);
                }
            }
            fallback
        });

        let selected = transcoding.ok_or_else(|| ProviderError::StreamUnavailable {
            provider: ProviderId::Soundcloud,
            reason: "no progressive or HLS transcoding available".to_owned(),
        })?;

        let parsed_stream_url =
            reqwest::Url::parse(&selected.url).map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Soundcloud,
                details: format!("invalid transcoding URL: {err}"),
            })?;
        let mut stream_req = self.client.get(parsed_stream_url.clone());
        let is_trusted_host = parsed_stream_url.host_str().is_some_and(|h| {
            h.ends_with(".soundcloud.com")
                || h == "soundcloud.com"
                || h == "127.0.0.1"
                || h == "localhost"
        });
        if is_trusted_host {
            stream_req = stream_req.bearer_auth(token);
        }
        let stream_resp = stream_req.send().await?;
        let resolved: SoundCloudStreamUrl =
            decode_json(ProviderId::Soundcloud, stream_resp).await?;

        let format = if selected.format.protocol == "hls" {
            "hls"
        } else {
            "mp3"
        };

        Ok(StreamPayload::DirectUrl {
            url: resolved.url,
            format: format.to_owned(),
            bitrate_kbps: 128,
            headers: HashMap::new(),
        })
    }

    async fn set_track_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Soundcloud).await?;
        let token = require_access_token(ProviderId::Soundcloud, &creds)?;
        let uid = creds
            .external_user_id
            .as_deref()
            .ok_or(ProviderError::AuthExpired {
                provider: ProviderId::Soundcloud,
            })?;
        let url = join_url(
            ProviderId::Soundcloud,
            &self.api_base,
            &format!("users/{uid}/track_likes/{external_id}"),
        )?;
        let req = if liked {
            self.client.put(url)
        } else {
            self.client.delete(url)
        };
        let resp = req.bearer_auth(token).send().await?;
        ensure_success(ProviderId::Soundcloud, resp)
            .await
            .map(|_| ())
    }

    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Soundcloud).await?;
        let token = require_access_token(ProviderId::Soundcloud, &creds)?;
        let url = join_url(
            ProviderId::Soundcloud,
            &self.api_base,
            &format!("me/followings/{external_id}"),
        )?;
        let req = if liked {
            self.client.put(url)
        } else {
            self.client.delete(url)
        };
        let resp = req.bearer_auth(token).send().await?;
        ensure_success(ProviderId::Soundcloud, resp)
            .await
            .map(|_| ())
    }

    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Soundcloud).await?;
        let token = require_access_token(ProviderId::Soundcloud, &creds)?;

        let mut liked_tracks = Vec::new();
        let mut next_likes: Option<String> = {
            let mut u = join_url(ProviderId::Soundcloud, &self.api_base, "me/track_likes")?;
            u.query_pairs_mut().append_pair("limit", "100");
            Some(u.to_string())
        };
        for _ in 0..10 {
            let Some(url_str) = next_likes.take() else {
                break;
            };
            let likes_resp = self.client.get(&url_str).bearer_auth(token).send().await?;
            let likes: SoundCloudCollection<SoundCloudTrackLikeEntry> =
                decode_json(ProviderId::Soundcloud, likes_resp).await?;
            for entry in likes.collection {
                if let Some(track_item) = entry.track {
                    let mut track: ExternalTrack = track_item.into();
                    track.is_liked = true;
                    liked_tracks.push(track);
                }
            }
            next_likes = likes.next_href;
        }

        let mut liked_artists = Vec::new();
        let mut next_followings: Option<String> = {
            let mut u = join_url(ProviderId::Soundcloud, &self.api_base, "me/followings")?;
            u.query_pairs_mut().append_pair("limit", "100");
            Some(u.to_string())
        };
        for _ in 0..10 {
            let Some(url_str) = next_followings.take() else {
                break;
            };
            let followings_resp = self.client.get(&url_str).bearer_auth(token).send().await?;
            let followings: SoundCloudCollection<SoundCloudUser> =
                decode_json(ProviderId::Soundcloud, followings_resp).await?;
            for user in followings.collection {
                liked_artists.push(user.into());
            }
            next_followings = followings.next_href;
        }

        Ok(UserLibrarySnapshot {
            liked_tracks,
            liked_artists,
        })
    }
}

#[derive(Deserialize)]
struct SoundCloudTokenResponse {
    access_token: String,
    refresh_token: Option<String>,
}

impl std::fmt::Debug for SoundCloudTokenResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SoundCloudTokenResponse")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct SoundCloudCollection<T> {
    #[serde(default = "Vec::new")]
    collection: Vec<T>,
    next_href: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SoundCloudTrackLikeEntry {
    track: Option<SoundCloudTrack>,
}

#[derive(Debug, Deserialize)]
struct SoundCloudUser {
    id: u64,
    username: String,
    avatar_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SoundCloudTrack {
    id: u64,
    title: String,
    duration: u64,
    artwork_url: Option<String>,
    user: SoundCloudUser,
    media: Option<SoundCloudMedia>,
}

#[derive(Debug, Deserialize)]
struct SoundCloudMedia {
    #[serde(default)]
    transcodings: Vec<SoundCloudTranscoding>,
}

#[derive(Debug, Deserialize)]
struct SoundCloudTranscoding {
    url: String,
    format: SoundCloudFormat,
}

#[derive(Debug, Deserialize)]
struct SoundCloudFormat {
    protocol: String,
}

#[derive(Debug, Deserialize)]
struct SoundCloudStreamUrl {
    url: String,
}

impl From<SoundCloudTrack> for ExternalTrack {
    fn from(item: SoundCloudTrack) -> Self {
        Self {
            provider: ProviderId::Soundcloud,
            external_id: item.id.to_string(),
            isrc: None,
            title: item.title,
            artist_names: item.user.username,
            duration_ms: item.duration,
            cover_url: item.artwork_url,
            stream_quality: Some("mp3_128".to_owned()),
            is_liked: false,
        }
    }
}

impl From<SoundCloudUser> for ExternalArtist {
    fn from(item: SoundCloudUser) -> Self {
        Self {
            provider: ProviderId::Soundcloud,
            external_id: item.id.to_string(),
            name: item.username,
            avatar_url: item.avatar_url,
            sample_titles: Vec::new(),
        }
    }
}
