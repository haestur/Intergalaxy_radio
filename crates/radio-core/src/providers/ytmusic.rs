//! YouTube Music Innertube (`youtubei/v1`) provider adapter.

use std::collections::HashMap;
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

    async fn browse_pages(
        &self,
        creds: &StoredCredentials,
        browse_id: &str,
        max_pages: usize,
    ) -> Result<Vec<Value>, ProviderError> {
        let url = self.innertube_url("youtubei/v1/browse")?;
        let first_body = json!({
            "context": Self::innertube_context(),
            "browseId": browse_id
        });
        let first_resp = Self::apply_auth(self.client.post(url.clone()), creds)?
            .json(&first_body)
            .send()
            .await?;
        let first_raw: Value = decode_json(ProviderId::Ytmusic, first_resp).await?;

        let mut pages = vec![first_raw];
        for _ in 1..max_pages {
            let Some(last_page) = pages.last() else {
                break;
            };
            let Some(continuation) = extract_ytm_continuation(last_page) else {
                break;
            };
            let mut next_url = url.clone();
            next_url
                .query_pairs_mut()
                .append_pair("continuation", &continuation);
            let next_body = json!({
                "context": Self::innertube_context(),
                "continuation": continuation
            });
            let Ok(resp) = Self::apply_auth(self.client.post(next_url), creds)?
                .json(&next_body)
                .send()
                .await
            else {
                break;
            };
            let Ok(next_raw) = decode_json::<Value>(ProviderId::Ytmusic, resp).await else {
                break;
            };
            pages.push(next_raw);
        }
        Ok(pages)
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
        let base_player_url = self.innertube_url("youtubei/v1/player")?;

        let attempts = if self.api_base == DEFAULT_API_BASE {
            vec![
                YtmPlayerAttempt {
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: concat!(
                        "com.google.android.apps.youtube.vr.oculus/1.60.19 ",
                        "(Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip"
                    ),
                    client_name_id: Some("28"),
                    client_version: Some("1.60.19"),
                    use_cookie_auth: false,
                    context: json!({
                        "client": {
                            "clientName": "ANDROID_VR",
                            "clientVersion": "1.60.19",
                            "deviceMake": "Oculus",
                            "deviceModel": "Quest 3",
                            "osName": "Android",
                            "osVersion": "12L",
                            "androidSdkVersion": 32,
                            "hl": "en",
                            "gl": "US"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: concat!(
                        "com.google.ios.youtube/19.29.1 ",
                        "(iPhone16,2; U; CPU iOS 17_5_1 like Mac OS X)"
                    ),
                    client_name_id: Some("5"),
                    client_version: Some("19.29.1"),
                    use_cookie_auth: false,
                    context: json!({
                        "client": {
                            "clientName": "IOS",
                            "clientVersion": "19.29.1",
                            "deviceMake": "Apple",
                            "deviceModel": "iPhone16,2",
                            "osName": "iOS",
                            "osVersion": "17.5.1.21F90",
                            "hl": "en",
                            "gl": "US"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: "com.google.android.youtube/19.44.38 (Linux; U; Android 14) gzip",
                    client_name_id: Some("3"),
                    client_version: Some("19.44.38"),
                    use_cookie_auth: false,
                    context: json!({
                        "client": {
                            "clientName": "ANDROID",
                            "clientVersion": "19.44.38",
                            "androidSdkVersion": 34,
                            "osName": "Android",
                            "osVersion": "14",
                            "hl": "en",
                            "gl": "US"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    url: "https://music.youtube.com/youtubei/v1/player?prettyPrint=false"
                        .to_owned(),
                    user_agent: concat!(
                        "com.google.android.apps.youtube.music/7.29.52 ",
                        "(Linux; U; Android 14) gzip"
                    ),
                    client_name_id: Some("21"),
                    client_version: Some("7.29.52"),
                    use_cookie_auth: false,
                    context: json!({
                        "client": {
                            "clientName": "ANDROID_MUSIC",
                            "clientVersion": "7.29.52",
                            "androidSdkVersion": 34,
                            "osName": "Android",
                            "osVersion": "14",
                            "hl": "en",
                            "gl": "US"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    url: base_player_url.to_string(),
                    user_agent: BROWSER_UA,
                    client_name_id: None,
                    client_version: None,
                    use_cookie_auth: true,
                    context: Self::innertube_context(),
                },
            ]
        } else {
            vec![YtmPlayerAttempt {
                url: base_player_url.to_string(),
                user_agent: BROWSER_UA,
                client_name_id: None,
                client_version: None,
                use_cookie_auth: true,
                context: Self::innertube_context(),
            }]
        };

        for attempt in attempts {
            let Ok(parsed_url) = reqwest::Url::parse(&attempt.url) else {
                continue;
            };
            let body = json!({
                "context": attempt.context,
                "videoId": external_id,
                "contentCheckOk": true,
                "racyCheckOk": true
            });
            let req = if attempt.use_cookie_auth {
                Self::apply_auth(self.client.post(parsed_url), &creds)?
            } else {
                let mut builder = self
                    .client
                    .post(parsed_url)
                    .header("User-Agent", attempt.user_agent);
                if let Some(cid) = attempt.client_name_id {
                    builder = builder.header("X-YouTube-Client-Name", cid);
                }
                if let Some(cver) = attempt.client_version {
                    builder = builder.header("X-YouTube-Client-Version", cver);
                }
                builder
            };
            let Ok(resp) = req.json(&body).send().await else {
                continue;
            };
            let Ok(player) = decode_json::<YtmPlayerResponse>(ProviderId::Ytmusic, resp).await
            else {
                continue;
            };

            let Some(streaming) = player.streaming_data else {
                continue;
            };

            let all_formats: Vec<YtmAdaptiveFormat> = streaming
                .adaptive_formats
                .into_iter()
                .chain(streaming.formats)
                .filter(|f| {
                    f.url.as_deref().is_some_and(|u| !u.trim().is_empty())
                        && (f.itag == 140 || f.itag == 251 || f.mime_type.starts_with("audio/"))
                })
                .collect();

            let selected = all_formats.into_iter().max_by_key(|f| {
                let compat_bonus: u32 = if f.itag == 140 || f.mime_type.contains("mp4") {
                    1_000_000
                } else {
                    0
                };
                compat_bonus.saturating_add(f.bitrate.unwrap_or(0))
            });

            if let Some(fmt) = selected {
                if let Some(stream_url) = fmt.url {
                    let codec = if fmt.itag == 251 || fmt.mime_type.contains("opus") {
                        "opus"
                    } else {
                        "aac"
                    };
                    let mut headers = HashMap::new();
                    headers.insert("User-Agent".to_owned(), attempt.user_agent.to_owned());
                    return Ok(StreamPayload::DirectUrl {
                        url: stream_url,
                        format: codec.to_owned(),
                        bitrate_kbps: fmt.bitrate.unwrap_or(128_000) / 1000,
                        headers,
                    });
                }
            }

            if let Some(hls_url) = streaming.hls_manifest_url.filter(|u| !u.trim().is_empty()) {
                let mut headers = HashMap::new();
                headers.insert("User-Agent".to_owned(), attempt.user_agent.to_owned());
                return Ok(StreamPayload::DirectUrl {
                    url: hls_url,
                    format: "hls".to_owned(),
                    bitrate_kbps: 128,
                    headers,
                });
            }
        }

        Err(ProviderError::StreamUnavailable {
            provider: ProviderId::Ytmusic,
            reason: "no direct adaptive audio stream in player response".to_owned(),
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
        let track_pages = self
            .browse_pages(&creds, "FEmusic_liked_videos", 25)
            .await?;

        let mut liked_tracks = Vec::new();
        let mut liked_artists = Vec::new();
        let mut seen_track_ids = std::collections::HashSet::new();
        let mut seen_artist_ids = std::collections::HashSet::new();

        for page in &track_pages {
            for track in parse_ytm_tracks(page, 5000, true) {
                if seen_track_ids.insert(track.external_id.clone()) {
                    liked_tracks.push(track);
                }
            }
            for artist in parse_ytm_artists(page, 1000) {
                if seen_artist_ids.insert(artist.external_id.clone()) {
                    liked_artists.push(artist);
                }
            }
        }

        if self.api_base == DEFAULT_API_BASE {
            if let Ok(artist_pages) = self
                .browse_pages(&creds, "FEmusic_library_corpus_artists", 15)
                .await
            {
                for page in &artist_pages {
                    for artist in parse_ytm_artists(page, 1000) {
                        if seen_artist_ids.insert(artist.external_id.clone()) {
                            liked_artists.push(artist);
                        }
                    }
                }
            }

            if liked_artists.is_empty() {
                for page in &track_pages {
                    for artist in extract_track_embedded_artists(page) {
                        if seen_artist_ids.insert(artist.external_id.clone()) {
                            liked_artists.push(artist);
                        }
                    }
                }
            }
        }

        Ok(UserLibrarySnapshot {
            liked_tracks,
            liked_artists,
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

    if !browse_id.starts_with("UC") {
        return None;
    }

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
        let is_fallback_artist = artists.is_empty()
            && !matches!(trimmed, "Song" | "Video" | "Песня" | "Видео" | "Episode")
            && !trimmed.ends_with("plays")
            && !trimmed.ends_with("views");
        if has_artist_endpoint || is_fallback_artist {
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

fn extract_ytm_continuation(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            if let Some(tok) = map
                .get("nextContinuationData")
                .and_then(|v| v.get("continuation"))
                .and_then(|v| v.as_str())
            {
                return Some(tok.to_owned());
            }
            let cont_ptr =
                "/continuationItemRenderer/continuationEndpoint/continuationCommand/token";
            if let Some(tok) = value.pointer(cont_ptr).and_then(|v| v.as_str()) {
                return Some(tok.to_owned());
            }
            for child in map.values() {
                if let Some(tok) = extract_ytm_continuation(child) {
                    return Some(tok);
                }
            }
            None
        }
        Value::Array(arr) => arr.iter().find_map(extract_ytm_continuation),
        _ => None,
    }
}

fn extract_track_embedded_artists(raw: &Value) -> Vec<ExternalArtist> {
    let mut items = Vec::new();
    collect_responsive_items(raw, &mut items);

    let mut out = Vec::new();
    for item in items {
        let Some(runs) = item
            .pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text/runs")
            .and_then(|v| v.as_array())
        else {
            continue;
        };
        for run in runs {
            let Some(browse_id) = run
                .pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(|v| v.as_str())
            else {
                continue;
            };
            if !browse_id.starts_with("UC") {
                continue;
            }
            let Some(name) = run.get("text").and_then(|v| v.as_str()).map(str::trim) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            out.push(ExternalArtist {
                provider: ProviderId::Ytmusic,
                external_id: browse_id.to_owned(),
                name: name.to_owned(),
                avatar_url: None,
                sample_titles: Vec::new(),
            });
        }
    }
    out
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

struct YtmPlayerAttempt {
    url: String,
    user_agent: &'static str,
    client_name_id: Option<&'static str>,
    client_version: Option<&'static str>,
    use_cookie_auth: bool,
    context: Value,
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
    #[serde(default)]
    formats: Vec<YtmAdaptiveFormat>,
    hls_manifest_url: Option<String>,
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
        let payload: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/ytmusic_search.json"))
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
