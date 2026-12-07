//! VK Music (`api.vk.com/method` and `m.vk.com/audio` web session) provider adapter.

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

const DEFAULT_API_BASE: &str = "https://api.vk.com/method";
const DEFAULT_WEB_BASE: &str = "https://m.vk.com";
const VK_API_VERSION: &str = "5.199";
const KATE_UA: &str = "KateMobileAndroid/56.1 lite-494 (Android 5.1.1; SDK 22; x86; unknown; en)";
const MOBILE_WEB_UA: &str = concat!(
    "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 ",
    "(KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"
);

/// Adapter for VK Music API and authenticated VK web sessions.
pub struct VkMusicProvider {
    client: Client,
    secrets: Arc<dyn SecretStore>,
    api_base: String,
    web_base: String,
}

impl VkMusicProvider {
    /// Creates a production [`VkMusicProvider`] pointing to `api.vk.com/method` and `m.vk.com`.
    pub fn new(secrets: Arc<dyn SecretStore>) -> Result<Self, ProviderError> {
        Self::with_base_urls(secrets, DEFAULT_API_BASE, DEFAULT_WEB_BASE)
    }

    /// Creates a [`VkMusicProvider`] with a custom API base URL (for `wiremock` tests).
    pub fn with_base_url(
        secrets: Arc<dyn SecretStore>,
        api_base: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        let base = api_base.into();
        Self::with_base_urls(secrets, base.clone(), base)
    }

    /// Creates a [`VkMusicProvider`] with custom API and web base URLs.
    pub fn with_base_urls(
        secrets: Arc<dyn SecretStore>,
        api_base: impl Into<String>,
        web_base: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        Ok(Self {
            client: build_http_client()?,
            secrets,
            api_base: api_base.into(),
            web_base: web_base.into(),
        })
    }

    async fn call_method<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        token: &str,
        extra_params: &[(&str, &str)],
    ) -> Result<T, ProviderError> {
        let mut url = join_url(ProviderId::Vk, &self.api_base, method)?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("access_token", token);
            pairs.append_pair("v", VK_API_VERSION);
            for (k, v) in extra_params {
                pairs.append_pair(k, v);
            }
        }
        let resp = self
            .client
            .get(url)
            .header("User-Agent", KATE_UA)
            .send()
            .await?;
        let env: VkEnvelope<T> = decode_json(ProviderId::Vk, resp).await?;
        if let Some(err) = env.error {
            if err.error_code == 5 || err.error_code == 1117 {
                return Err(ProviderError::AuthExpired {
                    provider: ProviderId::Vk,
                });
            }
            if err.error_code == 6 || err.error_code == 29 {
                return Err(ProviderError::RateLimited {
                    provider: ProviderId::Vk,
                    retry_after_secs: Some(3),
                });
            }
            return Err(ProviderError::InvalidResponse {
                provider: ProviderId::Vk,
                details: format!("VK error {}: {}", err.error_code, err.error_msg),
            });
        }
        env.response.ok_or_else(|| ProviderError::InvalidResponse {
            provider: ProviderId::Vk,
            details: "missing response field in VK payload".to_owned(),
        })
    }

    async fn fetch_web_audio_html(
        &self,
        creds: &StoredCredentials,
        query: Option<&str>,
    ) -> Result<String, ProviderError> {
        let mut url = join_url(ProviderId::Vk, &self.web_base, "audio")?;
        if let Some(q) = query {
            url.query_pairs_mut().append_pair("q", q);
        }

        let mut req = self.client.get(url).header("User-Agent", MOBILE_WEB_UA);
        for (k, v) in &creds.headers {
            req = req.header(k, v);
        }

        let resp = ensure_success(ProviderId::Vk, req.send().await?).await?;
        let final_url = resp.url().to_string();
        if final_url.contains("login") || final_url.contains("id.vk.") {
            return Err(ProviderError::AuthExpired {
                provider: ProviderId::Vk,
            });
        }
        resp.text()
            .await
            .map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Vk,
                details: format!("failed to read VK HTML: {err}"),
            })
    }
}

#[async_trait]
impl MusicProvider for VkMusicProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Vk
    }

    async fn authenticate(&self, payload: AuthPayload) -> Result<AccountProfile, ProviderError> {
        match payload {
            AuthPayload::Token {
                access_token,
                refresh_token,
            } => {
                let users: Vec<VkUser> = self.call_method("users.get", &access_token, &[]).await?;
                let user = users.into_iter().next().ok_or(ProviderError::AuthExpired {
                    provider: ProviderId::Vk,
                })?;

                let uid = user.id.to_string();
                let full_name = format!("{} {}", user.first_name, user.last_name);
                let display_name = Some(full_name.trim().to_owned());

                let creds = StoredCredentials {
                    access_token: Some(access_token),
                    refresh_token,
                    external_user_id: Some(uid.clone()),
                    ..StoredCredentials::default()
                };
                save_credentials(self.secrets.as_ref(), ProviderId::Vk, &creds)
                    .await
                    .map_err(|err| ProviderError::InvalidResponse {
                        provider: ProviderId::Vk,
                        details: format!("secret save failed: {err}"),
                    })?;

                info!(provider = "vk", "authenticated vk music account");
                Ok(AccountProfile {
                    external_user_id: uid,
                    display_name,
                })
            }
            AuthPayload::SessionHeaders { headers } => {
                if headers.is_empty() {
                    return Err(ProviderError::AuthExpired {
                        provider: ProviderId::Vk,
                    });
                }

                let creds = StoredCredentials {
                    headers,
                    external_user_id: Some("vk-web".to_owned()),
                    ..StoredCredentials::default()
                };
                let _html = self.fetch_web_audio_html(&creds, None).await?;

                save_credentials(self.secrets.as_ref(), ProviderId::Vk, &creds)
                    .await
                    .map_err(|err| ProviderError::InvalidResponse {
                        provider: ProviderId::Vk,
                        details: format!("secret save failed: {err}"),
                    })?;

                info!(provider = "vk", "authenticated vk web session");
                Ok(AccountProfile {
                    external_user_id: "vk-web".to_owned(),
                    display_name: Some("VK Музыка (браузер)".to_owned()),
                })
            }
            AuthPayload::OAuthCode { .. } => Err(ProviderError::AuthExpired {
                provider: ProviderId::Vk,
            }),
        }
    }

    async fn refresh_session(&self) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        if creds.access_token.is_none() && creds.headers.is_empty() {
            return Err(ProviderError::AuthExpired {
                provider: ProviderId::Vk,
            });
        }
        Ok(())
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalTrack>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        if let Some(token) = creds
            .access_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
        {
            let count = limit.clamp(1, 100).to_string();
            let list: VkAudioList = self
                .call_method("audio.search", token, &[("q", query), ("count", &count)])
                .await?;
            return Ok(list.items.into_iter().map(Into::into).collect());
        }

        let html = self.fetch_web_audio_html(&creds, Some(query)).await?;
        Ok(parse_data_audio_tracks(&html, limit as usize, false))
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalArtist>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        if let Some(token) = creds
            .access_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
        {
            let count = limit.clamp(1, 50).to_string();
            let list: VkArtistList = self
                .call_method(
                    "audio.searchArtists",
                    token,
                    &[("q", query), ("count", &count)],
                )
                .await?;
            return Ok(list.items.into_iter().map(Into::into).collect());
        }

        Ok(Vec::new())
    }

    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let token = require_access_token(ProviderId::Vk, &creds)?;
        let items: Vec<VkAudioItem> = self
            .call_method("audio.getById", token, &[("audios", external_id)])
            .await?;
        let item = items
            .into_iter()
            .next()
            .ok_or_else(|| ProviderError::StreamUnavailable {
                provider: ProviderId::Vk,
                reason: "audio item not found".to_owned(),
            })?;

        let stream_url =
            item.url
                .filter(|u| !u.is_empty())
                .ok_or_else(|| ProviderError::StreamUnavailable {
                    provider: ProviderId::Vk,
                    reason: "audio URL restricted or empty".to_owned(),
                })?;

        let format = if stream_url.contains(".m3u8") {
            "hls"
        } else {
            "mp3"
        };

        Ok(StreamPayload::DirectUrl {
            url: stream_url,
            format: format.to_owned(),
            bitrate_kbps: 320,
            headers: HashMap::new(),
        })
    }

    async fn set_track_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let token = require_access_token(ProviderId::Vk, &creds)?;
        let (owner_id, audio_id) =
            external_id
                .split_once('_')
                .ok_or_else(|| ProviderError::InvalidResponse {
                    provider: ProviderId::Vk,
                    details: format!("invalid VK audio id `{external_id}`"),
                })?;

        let method = if liked { "audio.add" } else { "audio.delete" };
        let _: serde_json::Value = self
            .call_method(
                method,
                token,
                &[("owner_id", owner_id), ("audio_id", audio_id)],
            )
            .await?;
        Ok(())
    }

    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let token = require_access_token(ProviderId::Vk, &creds)?;
        let method = if liked {
            "audio.followArtist"
        } else {
            "audio.unfollowArtist"
        };
        let _: serde_json::Value = self
            .call_method(method, token, &[("artist_id", external_id)])
            .await?;
        Ok(())
    }

    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        if let Some(token) = creds
            .access_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
        {
            let list: VkAudioList = self
                .call_method("audio.get", token, &[("count", "100")])
                .await?;

            return Ok(UserLibrarySnapshot {
                liked_tracks: list
                    .items
                    .into_iter()
                    .map(|item| {
                        let mut track: ExternalTrack = item.into();
                        track.is_liked = true;
                        track
                    })
                    .collect(),
                liked_artists: Vec::new(),
            });
        }

        let html = self.fetch_web_audio_html(&creds, None).await?;
        Ok(UserLibrarySnapshot {
            liked_tracks: parse_data_audio_tracks(&html, 100, true),
            liked_artists: Vec::new(),
        })
    }
}

fn parse_data_audio_tracks(html: &str, limit: usize, is_liked: bool) -> Vec<ExternalTrack> {
    let mut tracks = Vec::new();
    let mut rest = html;

    while tracks.len() < limit {
        let Some(start) = rest.find("data-audio=\"") else {
            break;
        };
        let after_attr = &rest[start + "data-audio=\"".len()..];
        let Some(end) = after_attr.find('"') else {
            break;
        };
        let raw_attr = &after_attr[..end];
        rest = &after_attr[end + 1..];

        let unescaped = decode_html_entities(raw_attr);
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&unescaped) else {
            continue;
        };

        if let Some(arr) = val.as_array() {
            let Some(id) = arr.first().and_then(|v| v.as_i64()) else {
                continue;
            };
            let Some(owner_id) = arr.get(1).and_then(|v| v.as_i64()) else {
                continue;
            };
            let title = arr
                .get(3)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim();
            let artist = arr
                .get(4)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim();
            let duration_secs = arr.get(5).and_then(|v| v.as_u64()).unwrap_or(0);
            if title.is_empty() {
                continue;
            }

            tracks.push(ExternalTrack {
                provider: ProviderId::Vk,
                external_id: format!("{owner_id}_{id}"),
                isrc: None,
                title: title.to_owned(),
                artist_names: artist.to_owned(),
                duration_ms: duration_secs.saturating_mul(1000),
                cover_url: None,
                stream_quality: Some("mp3_320".to_owned()),
                is_liked,
            });
        }
    }

    tracks
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&#39;", "'")
        .replace("&#039;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

#[derive(Debug, Deserialize)]
struct VkEnvelope<T> {
    response: Option<T>,
    error: Option<VkApiError>,
}

#[derive(Debug, Deserialize)]
struct VkApiError {
    error_code: i64,
    error_msg: String,
}

#[derive(Debug, Deserialize)]
struct VkUser {
    id: i64,
    first_name: String,
    last_name: String,
}

#[derive(Debug, Deserialize)]
struct VkAudioList {
    items: Vec<VkAudioItem>,
}

#[derive(Debug, Deserialize)]
struct VkAudioItem {
    id: i64,
    owner_id: i64,
    artist: String,
    title: String,
    duration: u64,
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct VkArtistList {
    items: Vec<VkArtistItem>,
}

#[derive(Debug, Deserialize)]
struct VkArtistItem {
    id: String,
    name: String,
}

impl From<VkAudioItem> for ExternalTrack {
    fn from(item: VkAudioItem) -> Self {
        Self {
            provider: ProviderId::Vk,
            external_id: format!("{}_{}", item.owner_id, item.id),
            isrc: None,
            title: item.title,
            artist_names: item.artist,
            duration_ms: item.duration.saturating_mul(1000),
            cover_url: None,
            stream_quality: Some("mp3_320".to_owned()),
            is_liked: false,
        }
    }
}

impl From<VkArtistItem> for ExternalArtist {
    fn from(item: VkArtistItem) -> Self {
        Self {
            provider: ProviderId::Vk,
            external_id: item.id,
            name: item.name,
            avatar_url: None,
            sample_titles: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_m_vk_data_audio_html_attributes() {
        let html = r#"
        <div class="audio_item" data-audio="[456239017,12345,&quot;&quot;,&quot;Трасса Е-95&quot;,&quot;Алиса&quot;,215]"></div>
        "#;
        let tracks = parse_data_audio_tracks(html, 10, false);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].external_id, "12345_456239017");
        assert_eq!(tracks[0].title, "Трасса Е-95");
        assert_eq!(tracks[0].artist_names, "Алиса");
        assert_eq!(tracks[0].duration_ms, 215_000);
    }
}
