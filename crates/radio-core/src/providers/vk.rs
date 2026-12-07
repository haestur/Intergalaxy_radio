//! VK Music (`api.vk.com/method`, `login.vk.com`, and `m.vk.com/audio`) provider adapter.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;
use tracing::{info, warn};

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
const DEFAULT_LOGIN_BASE: &str = "https://login.vk.com";
const VK_API_VERSION: &str = "5.199";
const VK_WEB_APP_ID: &str = "6287487";
const KATE_UA: &str = "KateMobileAndroid/56.1 lite-494 (Android 5.1.1; SDK 22; x86; unknown; en)";
const BROWSER_UA: &str = concat!(
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 ",
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
);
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
    login_base: String,
}

impl VkMusicProvider {
    /// Creates a production [`VkMusicProvider`].
    pub fn new(secrets: Arc<dyn SecretStore>) -> Result<Self, ProviderError> {
        Self::with_all_base_urls(
            secrets,
            DEFAULT_API_BASE,
            DEFAULT_WEB_BASE,
            DEFAULT_LOGIN_BASE,
        )
    }

    /// Creates a [`VkMusicProvider`] with a custom base URL (for `wiremock` tests).
    pub fn with_base_url(
        secrets: Arc<dyn SecretStore>,
        api_base: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        let base = api_base.into();
        Self::with_all_base_urls(secrets, base.clone(), base.clone(), base)
    }

    /// Creates a [`VkMusicProvider`] with custom API, web, and login base URLs.
    pub fn with_all_base_urls(
        secrets: Arc<dyn SecretStore>,
        api_base: impl Into<String>,
        web_base: impl Into<String>,
        login_base: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        Ok(Self {
            client: build_http_client()?,
            secrets,
            api_base: api_base.into(),
            web_base: web_base.into(),
            login_base: login_base.into(),
        })
    }

    async fn call_method<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        token: &str,
        use_browser_ua: bool,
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
        let ua = if use_browser_ua { BROWSER_UA } else { KATE_UA };
        let resp = self.client.get(url).header("User-Agent", ua).send().await?;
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

    async fn mint_web_token(
        &self,
        headers: &HashMap<String, String>,
    ) -> Result<VkWebTokenData, ProviderError> {
        let mut bases = vec![self.login_base.as_str()];
        if self.login_base == DEFAULT_LOGIN_BASE {
            bases.push("https://login.vk.ru");
        }

        let mut last_err = ProviderError::AuthExpired {
            provider: ProviderId::Vk,
        };
        for base in bases {
            match self.mint_web_token_at(base, headers).await {
                Ok(data) => return Ok(data),
                Err(err) => last_err = err,
            }
        }
        Err(last_err)
    }

    async fn mint_web_token_at(
        &self,
        login_base: &str,
        headers: &HashMap<String, String>,
    ) -> Result<VkWebTokenData, ProviderError> {
        let mut url = join_url(ProviderId::Vk, login_base, "")?;
        url.query_pairs_mut().append_pair("act", "web_token");

        let mut req = self
            .client
            .post(url)
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://vk.com")
            .header("Referer", "https://vk.com/");
        for (k, v) in headers {
            if !k.eq_ignore_ascii_case("origin") && !k.eq_ignore_ascii_case("referer") {
                req = req.header(k, v);
            }
        }
        let resp = req
            .form(&[("version", "1"), ("app_id", VK_WEB_APP_ID)])
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let snippet: String = text.chars().take(160).collect();
            return Err(ProviderError::InvalidResponse {
                provider: ProviderId::Vk,
                details: format!("web_token HTTP {}: {}", status.as_u16(), snippet),
            });
        }

        let parsed: VkWebTokenResponse =
            serde_json::from_str(&text).map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Vk,
                details: format!(
                    "web_token non-JSON ({err}): {}",
                    text.chars().take(120).collect::<String>()
                ),
            })?;

        if parsed.kind == "okay" {
            parsed.data.ok_or_else(|| ProviderError::InvalidResponse {
                provider: ProviderId::Vk,
                details: "missing data in web_token response".to_owned(),
            })
        } else {
            Err(ProviderError::InvalidResponse {
                provider: ProviderId::Vk,
                details: format!("web_token returned type=`{}`", parsed.kind),
            })
        }
    }

    async fn ensure_api_token(
        &self,
        creds: &mut StoredCredentials,
    ) -> Result<(String, bool), ProviderError> {
        if let Some(tok) = creds
            .access_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
        {
            let is_web = !creds.headers.is_empty();
            return Ok((tok.to_owned(), is_web));
        }

        if !creds.headers.is_empty() {
            let web_tok = self.mint_web_token(&creds.headers).await?;
            creds.access_token = Some(web_tok.access_token.clone());
            save_credentials(self.secrets.as_ref(), ProviderId::Vk, creds)
                .await
                .map_err(|err| ProviderError::InvalidResponse {
                    provider: ProviderId::Vk,
                    details: format!("secret save failed: {err}"),
                })?;
            return Ok((web_tok.access_token, true));
        }

        Err(ProviderError::AuthExpired {
            provider: ProviderId::Vk,
        })
    }

    async fn fetch_web_audio_html(
        &self,
        creds: &StoredCredentials,
        query: Option<&str>,
    ) -> Result<String, ProviderError> {
        let mut url = join_url(ProviderId::Vk, &self.web_base, "audio")?;
        if let Some(q) = query {
            url.query_pairs_mut()
                .append_pair("section", "search")
                .append_pair("q", q);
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
                let users: Vec<VkUser> = self
                    .call_method("users.get", &access_token, false, &[])
                    .await?;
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

                let mut creds = StoredCredentials {
                    headers: headers.clone(),
                    external_user_id: Some("vk-web".to_owned()),
                    ..StoredCredentials::default()
                };

                let mut display_name = Some("VK Музыка (браузер)".to_owned());
                match self.mint_web_token(&headers).await {
                    Ok(web_tok) => {
                        creds.access_token = Some(web_tok.access_token.clone());
                        if let Some(uid) = web_tok.user_id {
                            creds.external_user_id = Some(uid.to_string());
                        }
                        if let Ok(users) = self
                            .call_method::<Vec<VkUser>>(
                                "users.get",
                                &web_tok.access_token,
                                true,
                                &[],
                            )
                            .await
                        {
                            if let Some(u) = users.into_iter().next() {
                                let name = format!("{} {}", u.first_name, u.last_name);
                                if !name.trim().is_empty() {
                                    display_name = Some(name.trim().to_owned());
                                }
                            }
                        }
                    }
                    Err(err) => {
                        warn!(
                            provider = "vk",
                            error = %err,
                            "web_token exchange failed, validating mobile web session"
                        );
                        let _html = self.fetch_web_audio_html(&creds, None).await?;
                    }
                }

                save_credentials(self.secrets.as_ref(), ProviderId::Vk, &creds)
                    .await
                    .map_err(|err| ProviderError::InvalidResponse {
                        provider: ProviderId::Vk,
                        details: format!("secret save failed: {err}"),
                    })?;

                info!(provider = "vk", "authenticated vk web session");
                Ok(AccountProfile {
                    external_user_id: creds
                        .external_user_id
                        .unwrap_or_else(|| "vk-web".to_owned()),
                    display_name,
                })
            }
            AuthPayload::OAuthCode { .. } => Err(ProviderError::AuthExpired {
                provider: ProviderId::Vk,
            }),
        }
    }

    async fn refresh_session(&self) -> Result<(), ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        if !creds.headers.is_empty() {
            let web_tok = self.mint_web_token(&creds.headers).await?;
            creds.access_token = Some(web_tok.access_token);
            save_credentials(self.secrets.as_ref(), ProviderId::Vk, &creds)
                .await
                .map_err(|err| ProviderError::InvalidResponse {
                    provider: ProviderId::Vk,
                    details: format!("secret save failed: {err}"),
                })?;
            return Ok(());
        }
        let _ = require_access_token(ProviderId::Vk, &creds)?;
        Ok(())
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalTrack>, ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let count = limit.clamp(1, 100).to_string();
        let mut api_failure: Option<String> = None;

        match self.ensure_api_token(&mut creds).await {
            Ok((token, is_web)) => {
                let api_res: Result<VkAudioList, ProviderError> = self
                    .call_method(
                        "audio.search",
                        &token,
                        is_web,
                        &[("q", query), ("count", &count)],
                    )
                    .await;

                match api_res {
                    Ok(list) if !list.items.is_empty() => {
                        return Ok(list.items.into_iter().map(Into::into).collect());
                    }
                    Ok(_) => {
                        api_failure = Some("audio.search returned 0 items".to_owned());
                    }
                    Err(ProviderError::AuthExpired { .. }) if !creds.headers.is_empty() => {
                        match self.mint_web_token(&creds.headers).await {
                            Ok(web_tok) => {
                                creds.access_token = Some(web_tok.access_token.clone());
                                let _ =
                                    save_credentials(self.secrets.as_ref(), ProviderId::Vk, &creds)
                                        .await;
                                match self
                                    .call_method::<VkAudioList>(
                                        "audio.search",
                                        &web_tok.access_token,
                                        true,
                                        &[("q", query), ("count", &count)],
                                    )
                                    .await
                                {
                                    Ok(list) if !list.items.is_empty() => {
                                        return Ok(list
                                            .items
                                            .into_iter()
                                            .map(Into::into)
                                            .collect());
                                    }
                                    Ok(_) => {
                                        api_failure =
                                            Some("refreshed audio.search: 0 items".to_owned());
                                    }
                                    Err(e) => api_failure = Some(e.to_string()),
                                }
                            }
                            Err(e) => api_failure = Some(e.to_string()),
                        }
                    }
                    Err(err) => {
                        if creds.headers.is_empty() {
                            return Err(err);
                        }
                        warn!(
                            provider = "vk",
                            error = %err,
                            "vk audio.search failed, trying web HTML fallback"
                        );
                        api_failure = Some(err.to_string());
                    }
                }
            }
            Err(err) => {
                if creds.headers.is_empty() {
                    return Err(err);
                }
                api_failure = Some(err.to_string());
            }
        }

        if !creds.headers.is_empty() {
            let html = self.fetch_web_audio_html(&creds, Some(query)).await?;
            let tracks = parse_data_audio_tracks(&html, limit as usize, false);
            if !tracks.is_empty() {
                return Ok(tracks);
            }
            if let Some(reason) = api_failure {
                return Err(ProviderError::InvalidResponse {
                    provider: ProviderId::Vk,
                    details: format!(
                        "{reason}; m.vk.com/audio HTML ({} bytes) had 0 data-audio items",
                        html.len()
                    ),
                });
            }
        }

        Ok(Vec::new())
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalArtist>, ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let Ok((token, is_web)) = self.ensure_api_token(&mut creds).await else {
            return Ok(Vec::new());
        };
        let count = limit.clamp(1, 50).to_string();
        match self
            .call_method::<VkArtistList>(
                "audio.searchArtists",
                &token,
                is_web,
                &[("q", query), ("count", &count)],
            )
            .await
        {
            Ok(list) => Ok(list.items.into_iter().map(Into::into).collect()),
            Err(_) if !creds.headers.is_empty() => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }

    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let (token, is_web) = self.ensure_api_token(&mut creds).await?;
        let items: Vec<VkAudioItem> = self
            .call_method("audio.getById", &token, is_web, &[("audios", external_id)])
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
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let (token, is_web) = self.ensure_api_token(&mut creds).await?;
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
                &token,
                is_web,
                &[("owner_id", owner_id), ("audio_id", audio_id)],
            )
            .await?;
        Ok(())
    }

    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let (token, is_web) = self.ensure_api_token(&mut creds).await?;
        let method = if liked {
            "audio.followArtist"
        } else {
            "audio.unfollowArtist"
        };
        let _: serde_json::Value = self
            .call_method(method, &token, is_web, &[("artist_id", external_id)])
            .await?;
        Ok(())
    }

    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        if let Ok((token, is_web)) = self.ensure_api_token(&mut creds).await {
            if let Ok(list) = self
                .call_method::<VkAudioList>("audio.get", &token, is_web, &[("count", "100")])
                .await
            {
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
        let (raw_attr, next_rest) = match (rest.find("data-audio=\""), rest.find("data-audio='")) {
            (Some(dq), Some(sq)) if sq < dq => {
                let after = &rest[sq + "data-audio='".len()..];
                let Some(end) = after.find('\'') else {
                    break;
                };
                (&after[..end], &after[end + 1..])
            }
            (Some(dq), _) => {
                let after = &rest[dq + "data-audio=\"".len()..];
                let Some(end) = after.find('"') else {
                    break;
                };
                (&after[..end], &after[end + 1..])
            }
            (None, Some(sq)) => {
                let after = &rest[sq + "data-audio='".len()..];
                let Some(end) = after.find('\'') else {
                    break;
                };
                (&after[..end], &after[end + 1..])
            }
            (None, None) => break,
        };
        rest = next_rest;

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
struct VkWebTokenResponse {
    #[serde(rename = "type")]
    kind: String,
    data: Option<VkWebTokenData>,
}

#[derive(Debug, Deserialize)]
struct VkWebTokenData {
    access_token: String,
    user_id: Option<i64>,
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
