//! YouTube Music Innertube (`youtubei/v1`) provider adapter.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use tracing::info;

use crate::crypto::{save_credentials, SecretStore, StoredCredentials};
use crate::error::ProviderError;
use crate::models::{
    AccountProfile, AuthPayload, ExternalArtist, ExternalTrack, ProviderId, StreamPayload,
    UserLibrarySnapshot,
};

use super::http::{build_http_client, decode_json, ensure_success, join_url, require_credentials};
use super::MusicProvider;

const DEFAULT_API_BASE: &str = "https://music.youtube.com";
const BROWSER_UA: &str = concat!(
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 ",
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
);
const YTM_CLIENT_VERSION: &str = "1.20241201.01.00";

/// Adapter for YouTube Music via the Innertube (`youtubei/v1`) API.
pub struct YtMusicProvider {
    client: Client,
    secrets: Arc<dyn SecretStore>,
    api_base: String,
}

impl YtMusicProvider {
    /// Creates a production [`YtMusicProvider`] targeting `music.youtube.com`.
    pub fn new(secrets: Arc<dyn SecretStore>) -> Result<Self, ProviderError> {
        Self::with_base_url(secrets, DEFAULT_API_BASE)
    }

    /// Creates a [`YtMusicProvider`] with a custom base URL (for `wiremock` tests).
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
        let mut builder = req
            .header("User-Agent", BROWSER_UA)
            .header("Accept", "*/*")
            .header("Referer", "https://music.youtube.com/")
            .header("X-Youtube-Client-Name", "67")
            .header("X-Youtube-Client-Version", YTM_CLIENT_VERSION);

        if let Some(token) = creds
            .access_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
        {
            builder = builder.bearer_auth(token);
        } else if creds.headers.is_empty() {
            return Err(ProviderError::AuthExpired {
                provider: ProviderId::Ytmusic,
            });
        }

        let mut has_explicit_auth = false;
        let mut has_origin = false;
        let mut has_x_origin = false;
        for (k, v) in &creds.headers {
            if k.eq_ignore_ascii_case("user-agent")
                || k.eq_ignore_ascii_case("accept-encoding")
                || k.eq_ignore_ascii_case("content-length")
                || k.eq_ignore_ascii_case("host")
            {
                continue;
            }
            if k.eq_ignore_ascii_case("authorization") {
                has_explicit_auth = true;
            } else if k.eq_ignore_ascii_case("origin") {
                has_origin = true;
            } else if k.eq_ignore_ascii_case("x-origin") {
                has_x_origin = true;
            }
            builder = builder.header(k, v);
        }

        if !has_origin {
            builder = builder.header("Origin", "https://music.youtube.com");
        }
        if !has_x_origin {
            builder = builder.header("X-Origin", "https://music.youtube.com");
        }

        if !has_explicit_auth && creds.access_token.is_none() {
            if let Some(sapisid_hash) = Self::compute_sapisid_hash(&creds.headers) {
                builder = builder.header("Authorization", sapisid_hash);
            }
        }
        Ok(builder)
    }

    /// Computes dynamic `SAPISIDHASH` Authorization header from a `Cookie` header.
    fn compute_sapisid_hash(headers: &std::collections::HashMap<String, String>) -> Option<String> {
        let cookie_header = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
            .map(|(_, v)| v.as_str())?;

        let sapisid = extract_cookie_value(cookie_header, "SAPISID")
            .or_else(|| extract_cookie_value(cookie_header, "__Secure-3PAPISID"))
            .or_else(|| extract_cookie_value(cookie_header, "__Secure-1PAPISID"))?;

        let ts = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let input = format!("{ts} {sapisid} https://music.youtube.com");
        let digest = Sha1::digest(input.as_bytes());
        let hex_digest: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        Some(format!("SAPISIDHASH {ts}_{hex_digest}"))
    }

    fn innertube_context() -> Value {
        json!({
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": YTM_CLIENT_VERSION,
                "hl": "en",
                "gl": "US"
            }
        })
    }

    fn innertube_url(&self, endpoint: &str) -> Result<url::Url, ProviderError> {
        let mut url = join_url(ProviderId::Ytmusic, &self.api_base, endpoint)?;
        url.query_pairs_mut().append_pair("prettyPrint", "false");
        Ok(url)
    }
}

#[async_trait]
impl MusicProvider for YtMusicProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Ytmusic
    }

    async fn authenticate(&self, payload: AuthPayload) -> Result<AccountProfile, ProviderError> {
        let creds = match payload {
            AuthPayload::Token {
                access_token,
                refresh_token,
            } => StoredCredentials {
                access_token: Some(access_token),
                refresh_token,
                ..StoredCredentials::default()
            },
            AuthPayload::SessionHeaders { headers } => {
                if headers.is_empty() {
                    return Err(ProviderError::AuthExpired {
                        provider: ProviderId::Ytmusic,
                    });
                }
                StoredCredentials {
                    headers,
                    ..StoredCredentials::default()
                }
            }
            AuthPayload::OAuthCode { .. } => {
                return Err(ProviderError::AuthExpired {
                    provider: ProviderId::Ytmusic,
                });
            }
        };

        let url = self.innertube_url("youtubei/v1/account/account_menu")?;
        let body = json!({ "context": Self::innertube_context() });
        let req = Self::apply_auth(self.client.post(url), &creds)?.json(&body);
        let resp = req.send().await?;
        let parsed: Value = decode_json(ProviderId::Ytmusic, resp).await?;

        let pointer = concat!(
            "/actions/0/openPopupAction/popup/multiPageMenuRenderer/header/",
            "activeAccountHeaderRenderer/accountName/runs/0/text"
        );
        let display_name = parsed
            .pointer(pointer)
            .and_then(|t| t.as_str())
            .map(str::to_owned)
            .or_else(|| Some("YouTube Music".to_owned()));

        let mut saved = creds;
        saved.external_user_id = Some("ytm-account".to_owned());
        save_credentials(self.secrets.as_ref(), ProviderId::Ytmusic, &saved)
            .await
            .map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Ytmusic,
                details: format!("secret save failed: {err}"),
            })?;

        info!(provider = "ytmusic", "authenticated youtube music account");
        Ok(AccountProfile {
            external_user_id: "ytm-account".to_owned(),
            display_name,
        })
    }

    async fn refresh_session(&self) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Ytmusic).await?;
        if creds.access_token.is_none() && creds.headers.is_empty() {
            return Err(ProviderError::AuthExpired {
                provider: ProviderId::Ytmusic,
            });
        }
        Ok(())
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalTrack>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Ytmusic).await?;
        let url = self.innertube_url("youtubei/v1/search")?;
        let body = json!({
            "context": Self::innertube_context(),
            "query": query,
            "params": "EgWKAQIIAWoMEAMQBBAJEAoQBRAV"
        });
        let resp = Self::apply_auth(self.client.post(url), &creds)?
            .json(&body)
            .send()
            .await?;
        let raw: Value = decode_json(ProviderId::Ytmusic, resp).await?;
        Ok(parse_ytm_tracks(&raw, limit as usize, false))
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalArtist>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Ytmusic).await?;
        let url = self.innertube_url("youtubei/v1/search")?;
        let body = json!({
            "context": Self::innertube_context(),
            "query": query,
            "params": "EgWKAQIgAWoMEAMQBBAJEAoQBRAV"
        });
        let resp = Self::apply_auth(self.client.post(url), &creds)?
            .json(&body)
            .send()
            .await?;
        let raw: Value = decode_json(ProviderId::Ytmusic, resp).await?;
        Ok(parse_ytm_artists(&raw, limit as usize))
    }

    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Ytmusic).await?;
        let url = self.innertube_url("youtubei/v1/player")?;
        let body = json!({
            "context": Self::innertube_context(),
            "videoId": external_id
        });
        let resp = Self::apply_auth(self.client.post(url), &creds)?
            .json(&body)
            .send()
            .await?;
        let player: YtmPlayerResponse = decode_json(ProviderId::Ytmusic, resp).await?;

        let formats = player
            .streaming_data
            .map(|s| s.adaptive_formats)
            .unwrap_or_default();

        let selected = formats
            .into_iter()
            .filter(|f| {
                f.url.is_some()
                    && (f.itag == 251 || f.itag == 140 || f.mime_type.starts_with("audio/"))
            })
            .max_by_key(|f| f.bitrate.unwrap_or(0))
            .ok_or_else(|| ProviderError::StreamUnavailable {
                provider: ProviderId::Ytmusic,
                reason: "no direct adaptive audio stream in player response".to_owned(),
            })?;

        let stream_url = selected
            .url
            .ok_or_else(|| ProviderError::StreamUnavailable {
                provider: ProviderId::Ytmusic,
                reason: "stream URL missing".to_owned(),
            })?;

        let format = if selected.itag == 251 || selected.mime_type.contains("opus") {
            "opus"
        } else {
            "aac"
        };

        Ok(StreamPayload::DirectUrl {
            url: stream_url,
            format: format.to_owned(),
            bitrate_kbps: selected.bitrate.unwrap_or(128_000) / 1000,
            headers: creds.headers,
        })
    }

    async fn set_track_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Ytmusic).await?;
        let endpoint = if liked {
            "youtubei/v1/like/like"
        } else {
            "youtubei/v1/like/removelike"
        };
        let url = self.innertube_url(endpoint)?;
        let body = json!({
            "context": Self::innertube_context(),
            "target": { "videoId": external_id }
        });
        let resp = Self::apply_auth(self.client.post(url), &creds)?
            .json(&body)
            .send()
            .await?;
        ensure_success(ProviderId::Ytmusic, resp).await.map(|_| ())
    }

    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Ytmusic).await?;
        let endpoint = if liked {
            "youtubei/v1/subscription/subscribe"
        } else {
            "youtubei/v1/subscription/unsubscribe"
        };
        let url = self.innertube_url(endpoint)?;
        let body = json!({
            "context": Self::innertube_context(),
            "channelIds": [external_id]
        });
        let resp = Self::apply_auth(self.client.post(url), &creds)?
            .json(&body)
            .send()
            .await?;
        ensure_success(ProviderId::Ytmusic, resp).await.map(|_| ())
    }

    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Ytmusic).await?;
        let url = self.innertube_url("youtubei/v1/browse")?;
        let body = json!({
            "context": Self::innertube_context(),
            "browseId": "FEmusic_liked_videos"
        });
        let resp = Self::apply_auth(self.client.post(url), &creds)?
            .json(&body)
            .send()
            .await?;
        let raw: Value = decode_json(ProviderId::Ytmusic, resp).await?;
        Ok(UserLibrarySnapshot {
            liked_tracks: parse_ytm_tracks(&raw, 100, true),
            liked_artists: parse_ytm_artists(&raw, 50),
        })
    }
}

fn parse_ytm_tracks(raw: &Value, limit: usize, is_liked: bool) -> Vec<ExternalTrack> {
    if let Some(arr) = raw.get("tracks").and_then(|v| v.as_array()) {
        let cloned = Value::Array(arr.clone());
        if let Ok(items) = serde_json::from_value::<Vec<YtmSimpleTrack>>(cloned) {
            return items
                .into_iter()
                .take(limit)
                .map(|t| ExternalTrack {
                    provider: ProviderId::Ytmusic,
                    external_id: t.video_id,
                    isrc: None,
                    title: t.title,
                    artist_names: t.artists.join(", "),
                    duration_ms: t.duration_seconds.saturating_mul(1000),
                    cover_url: t.thumbnail_url,
                    stream_quality: Some("opus_251".to_owned()),
                    is_liked,
                })
                .collect();
        }
    }

    let mut items = Vec::new();
    collect_responsive_items(raw, &mut items);

    let mut out = Vec::new();
    for item in items {
        if out.len() >= limit {
            break;
        }
        if let Some(track) = parse_responsive_track(item, is_liked) {
            out.push(track);
        }
    }
    out
}

fn parse_ytm_artists(raw: &Value, limit: usize) -> Vec<ExternalArtist> {
    if let Some(arr) = raw.get("artists").and_then(|v| v.as_array()) {
        if let Ok(items) = serde_json::from_value::<Vec<YtmSimpleArtist>>(Value::Array(arr.clone()))
        {
            return items
                .into_iter()
                .take(limit)
                .map(|a| ExternalArtist {
                    provider: ProviderId::Ytmusic,
                    external_id: a.browse_id,
                    name: a.name,
                    avatar_url: a.thumbnail_url,
                    sample_titles: Vec::new(),
                })
                .collect();
        }
    }

    let mut items = Vec::new();
    collect_responsive_items(raw, &mut items);

    let mut out = Vec::new();
    for item in items {
        if out.len() >= limit {
            break;
        }
        if let Some(artist) = parse_responsive_artist(item) {
            out.push(artist);
        }
    }
    out
}

fn collect_responsive_items<'a>(value: &'a Value, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                out.push(item);
            }
            for child in map.values() {
                collect_responsive_items(child, out);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                collect_responsive_items(child, out);
            }
        }
        _ => {}
    }
}

fn parse_responsive_track(item: &Value, is_liked: bool) -> Option<ExternalTrack> {
    let overlay_ptr = concat!(
        "/overlay/musicItemThumbnailOverlayRenderer/content/",
        "musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId"
    );
    let flex_ptr = concat!(
        "/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/",
        "text/runs/0/navigationEndpoint/watchEndpoint/videoId"
    );
    let video_id = item
        .pointer("/playlistItemData/videoId")
        .or_else(|| item.pointer(overlay_ptr))
        .or_else(|| item.pointer(flex_ptr))
        .or_else(|| item.pointer("/navigationEndpoint/watchEndpoint/videoId"))
        .and_then(|v| v.as_str())?
        .to_owned();

    let title = extract_flex_column_text(item, 0)?;
    let (artist_names, mut duration_ms) = extract_secondary_track_meta(item);
    if duration_ms == 0 {
        if let Some(fixed_text) = item
            .pointer("/fixedColumns/0/musicResponsiveListItemFixedColumnRenderer/text/runs/0/text")
            .and_then(|v| v.as_str())
        {
            duration_ms = parse_duration_ms(fixed_text).unwrap_or(0);
        }
    }

    Some(ExternalTrack {
        provider: ProviderId::Ytmusic,
        external_id: video_id,
        isrc: None,
        title,
        artist_names,
        duration_ms,
        cover_url: extract_last_thumbnail(item),
        stream_quality: Some("opus_251".to_owned()),
        is_liked,
    })
}

fn parse_responsive_artist(item: &Value) -> Option<ExternalArtist> {
    let flex_ptr = concat!(
        "/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/",
        "text/runs/0/navigationEndpoint/browseEndpoint/browseId"
    );
    let browse_id = item
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .or_else(|| item.pointer(flex_ptr))
        .and_then(|v| v.as_str())?
        .to_owned();

    let name = extract_flex_column_text(item, 0)?;
    Some(ExternalArtist {
        provider: ProviderId::Ytmusic,
        external_id: browse_id,
        name,
        avatar_url: extract_last_thumbnail(item),
        sample_titles: Vec::new(),
    })
}

fn extract_flex_column_text(item: &Value, index: usize) -> Option<String> {
    let runs = item
        .pointer(&format!(
            "/flexColumns/{index}/musicResponsiveListItemFlexColumnRenderer/text/runs"
        ))
        .and_then(|v| v.as_array())?;
    let text: String = runs
        .iter()
        .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
        .collect();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn extract_secondary_track_meta(item: &Value) -> (String, u64) {
    let Some(runs) = item
        .pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text/runs")
        .and_then(|v| v.as_array())
    else {
        return (String::new(), 0);
    };

    let mut artists = Vec::new();
    let mut duration_ms = 0u64;

    for run in runs {
        let Some(text) = run.get("text").and_then(|t| t.as_str()) else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed == "•" || trimmed == "," || trimmed == "&" {
            continue;
        }
        if let Some(ms) = parse_duration_ms(trimmed) {
            duration_ms = ms;
            continue;
        }
        let has_artist_endpoint = run
            .pointer("/navigationEndpoint/browseEndpoint/browseId")
            .and_then(|v| v.as_str())
            .is_some_and(|id| id.starts_with("UC"));
        if has_artist_endpoint {
            artists.push(trimmed.to_owned());
        } else if artists.is_empty()
            && !matches!(
                trimmed,
                "Song" | "Video" | "Песня" | "Видео" | "Episode"
            )
            && !trimmed.ends_with("plays")
            && !trimmed.ends_with("views")
        {
            artists.push(trimmed.to_owned());
        }
    }

    (artists.join(", "), duration_ms)
}

fn parse_duration_ms(text: &str) -> Option<u64> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    match parts.as_slice() {
        [m, s] => {
            let mins = m.parse::<u64>().ok()?;
            let secs = s.parse::<u64>().ok()?;
            Some((mins * 60 + secs) * 1000)
        }
        [h, m, s] => {
            let hrs = h.parse::<u64>().ok()?;
            let mins = m.parse::<u64>().ok()?;
            let secs = s.parse::<u64>().ok()?;
            Some((hrs * 3600 + mins * 60 + secs) * 1000)
        }
        _ => None,
    }
}

fn extract_last_thumbnail(item: &Value) -> Option<String> {
    item.pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.last())
        .and_then(|thumb| thumb.get("url"))
        .and_then(|u| u.as_str())
        .map(str::to_owned)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YtmSimpleTrack {
    video_id: String,
    title: String,
    #[serde(default)]
    artists: Vec<String>,
    #[serde(default)]
    duration_seconds: u64,
    thumbnail_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YtmSimpleArtist {
    browse_id: String,
    name: String,
    thumbnail_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YtmPlayerResponse {
    streaming_data: Option<YtmStreamingData>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YtmStreamingData {
    #[serde(default)]
    adaptive_formats: Vec<YtmAdaptiveFormat>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YtmAdaptiveFormat {
    itag: u32,
    #[serde(default)]
    mime_type: String,
    bitrate: Option<u32>,
    url: Option<String>,
}

fn extract_cookie_value<'a>(cookie_header: &'a str, target_name: &str) -> Option<&'a str> {
    for part in cookie_header.split(';') {
        let trimmed = part.trim();
        if let Some((name, value)) = trimmed.split_once('=') {
            if name.trim() == target_name && !value.trim().is_empty() {
                return Some(value.trim());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn computes_sapisid_hash_from_cookie_header() {
        let headers = HashMap::from([(
            "Cookie".to_owned(),
            "VISITOR=abc; SAPISID=test_sapisid_value; SID=xyz".to_owned(),
        )]);
        let auth = YtMusicProvider::compute_sapisid_hash(&headers).expect("sapisid hash");
        assert!(auth.starts_with("SAPISIDHASH "));
        assert!(auth.contains('_'));
    }

    #[test]
    fn parses_real_innertube_music_shelf_search_payload() {
        let payload: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/ytmusic_search.json"
        ))
        .expect("parse fixture");

        let tracks = parse_ytm_tracks(&payload, 10, false);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].external_id, "ytm-vid-1");
        assert_eq!(tracks[0].title, "Orbital Drift");
        assert_eq!(tracks[0].artist_names, "Solaris");
        assert_eq!(tracks[0].duration_ms, 195_000);
        assert_eq!(
            tracks[0].cover_url.as_deref(),
            Some("https://i.ytimg.com/vi/ytm-vid-1/hqdefault.jpg")
        );
    }
}
