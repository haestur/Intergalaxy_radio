//! YouTube Music Innertube (`youtubei/v1`) provider adapter.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use tokio::sync::RwLock;
use tracing::{info, warn};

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
const YTM_CLIENT_VERSION: &str = "1.20250310.01.00";

/// Adapter for YouTube Music via the Innertube (`youtubei/v1`) API.
pub struct YtMusicProvider {
    client: Client,
    secrets: Arc<dyn SecretStore>,
    api_base: String,
    visitor_data: RwLock<HashMap<String, String>>,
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
            visitor_data: RwLock::new(HashMap::new()),
        })
    }

    async fn ensure_visitor_data_for_client(
        &self,
        client_name: &str,
        context: &Value,
        user_agent: &str,
        client_name_id: Option<&str>,
        client_version: Option<&str>,
    ) -> Option<String> {
        if let Some(cached) = self.visitor_data.read().await.get(client_name).cloned() {
            return Some(cached);
        }
        let body = json!({ "context": context });
        for endpoint in [
            "https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false",
            "https://music.youtube.com/youtubei/v1/visitor_id?prettyPrint=false",
        ] {
            let mut req = self
                .client
                .post(endpoint)
                .header("User-Agent", user_agent)
                .timeout(Duration::from_secs(5));
            if let Some(cid) = client_name_id {
                req = req.header("X-YouTube-Client-Name", cid);
            }
            if let Some(cver) = client_version {
                req = req.header("X-YouTube-Client-Version", cver);
            }
            let Ok(resp) = req.json(&body).send().await else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(val) = resp.json::<Value>().await else {
                continue;
            };
            if let Some(vd) = val
                .pointer("/responseContext/visitorData")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                let owned = vd.to_owned();
                self.visitor_data
                    .write()
                    .await
                    .insert(client_name.to_owned(), owned.clone());
                return Some(owned);
            }
        }
        None
    }

    async fn probe_range_slice(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        start: u64,
        end: u64,
    ) -> Result<(Option<u64>, Vec<u8>), String> {
        let mut req_ranged = self
            .client
            .get(url)
            .header("Range", format!("bytes={start}-{end}"))
            .timeout(Duration::from_secs(6));
        for (k, v) in headers {
            req_ranged = req_ranged.header(k, v);
        }
        let mut resp = match req_ranged.send().await {
            Ok(r)
                if (r.status() == reqwest::StatusCode::FORBIDDEN
                    || r.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE)
                    && url.contains("googlevideo.com/videoplayback") =>
            {
                let ranged_url = append_or_replace_query_range(url, start, end)?;
                let mut req_q = self.client.get(ranged_url).timeout(Duration::from_secs(6));
                for (k, v) in headers {
                    req_q = req_q.header(k, v);
                }
                req_q
                    .send()
                    .await
                    .map_err(|e| format!("qrange probe: {e}"))?
            }
            Ok(r)
                if start == 0
                    && (r.status() == reqwest::StatusCode::FORBIDDEN
                        || r.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE) =>
            {
                let mut req_plain = self.client.get(url).timeout(Duration::from_secs(6));
                for (k, v) in headers {
                    req_plain = req_plain.header(k, v);
                }
                req_plain
                    .send()
                    .await
                    .map_err(|e| format!("plain probe: {e}"))?
            }
            Ok(r) => r,
            Err(e) => return Err(format!("stream probe: {e}")),
        };

        let status = resp.status();
        if !status.is_success() {
            return Err(format!("stream endpoint HTTP {status}"));
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if content_type.starts_with("text/") || content_type.contains("json") {
            return Err(format!("unexpected stream content-type: {content_type}"));
        }
        let total_from_range = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|cr| cr.rsplit('/').next())
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| parse_query_clen(url));

        let mut buf = Vec::new();
        while buf.len() < 16 * 1024 {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    buf.extend_from_slice(&chunk);
                    if status == reqwest::StatusCode::OK && buf.len() >= 16 * 1024 {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => return Err(format!("stream chunk probe: {e}")),
            }
        }
        if buf.is_empty() || buf.starts_with(b"<") {
            return Err("stream endpoint returned empty or HTML body".to_owned());
        }
        Ok((total_from_range, buf))
    }

    async fn verify_stream_playable(&self, payload: &StreamPayload) -> Result<(), String> {
        let StreamPayload::DirectUrl {
            url,
            format,
            headers,
            ..
        } = payload
        else {
            return Ok(());
        };

        if format == "hls" {
            let mut req = self.client.get(url).timeout(Duration::from_secs(6));
            for (k, v) in headers {
                req = req.header(k, v);
            }
            let resp = req.send().await.map_err(|e| format!("hls probe: {e}"))?;
            let status = resp.status();
            if !status.is_success() {
                return Err(format!("hls manifest HTTP {status}"));
            }
            let text = resp.text().await.map_err(|e| format!("hls body: {e}"))?;
            if !text.contains("#EXTM3U") {
                return Err("invalid hls manifest".to_owned());
            }
            if let Some(first_seg) = extract_first_hls_probe_url(url, &text) {
                let mut seg_req = self
                    .client
                    .get(first_seg)
                    .header("Range", "bytes=0-1023")
                    .timeout(Duration::from_secs(5));
                for (k, v) in headers {
                    seg_req = seg_req.header(k, v);
                }
                let seg_resp = seg_req.send().await.map_err(|e| format!("hls seg: {e}"))?;
                if !seg_resp.status().is_success() {
                    return Err(format!("hls seg HTTP {}", seg_resp.status()));
                }
            }
            return Ok(());
        }

        let (total_opt, _) = self.probe_range_slice(url, headers, 0, 65_535).await?;
        if total_opt.is_some_and(|total| total > 131_072) {
            let _ = self
                .probe_range_slice(url, headers, 65_536, 131_071)
                .await?;
        }
        Ok(())
    }

    async fn fetch_watch_player_response(
        &self,
        external_id: &str,
        creds: &StoredCredentials,
    ) -> Option<YtmPlayerResponse> {
        for base in [
            "https://music.youtube.com/watch",
            "https://www.youtube.com/watch",
        ] {
            let Ok(mut url) = reqwest::Url::parse(base) else {
                continue;
            };
            url.query_pairs_mut().append_pair("v", external_id);
            let mut req = self
                .client
                .get(url)
                .header("User-Agent", BROWSER_UA)
                .header("Accept-Language", "en-US,en;q=0.9");
            if let Some(cookie) = creds
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                .map(|(_, v)| v)
            {
                req = req.header("Cookie", cookie);
            }
            let Ok(resp) = req.send().await else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(html) = resp.text().await else {
                continue;
            };
            if let Some(json_slice) = extract_initial_player_json(&html) {
                if let Ok(parsed) = serde_json::from_str::<YtmPlayerResponse>(json_slice) {
                    if parsed.streaming_data.is_some() {
                        return Some(parsed);
                    }
                }
            }
        }
        None
    }

    fn apply_auth(
        req: reqwest::RequestBuilder,
        creds: &StoredCredentials,
    ) -> Result<reqwest::RequestBuilder, ProviderError> {
        Self::apply_auth_for_origin(req, creds, "https://music.youtube.com")
    }

    fn apply_auth_for_origin(
        req: reqwest::RequestBuilder,
        creds: &StoredCredentials,
        origin: &str,
    ) -> Result<reqwest::RequestBuilder, ProviderError> {
        let mut builder = req
            .header("User-Agent", BROWSER_UA)
            .header("Accept", "*/*")
            .header("Referer", format!("{origin}/"))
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
            builder = builder.header("Origin", origin);
        }
        if !has_x_origin {
            builder = builder.header("X-Origin", origin);
        }

        if !has_explicit_auth && creds.access_token.is_none() {
            if let Some(hash) = Self::compute_sapisid_hash_for_origin(&creds.headers, origin) {
                builder = builder.header("Authorization", hash);
            }
        }
        Ok(builder)
    }

    /// Computes dynamic `SAPISIDHASH` Authorization header from a `Cookie` header.
    #[cfg_attr(not(test), allow(dead_code))]
    fn compute_sapisid_hash(headers: &std::collections::HashMap<String, String>) -> Option<String> {
        Self::compute_sapisid_hash_for_origin(headers, "https://music.youtube.com")
    }

    fn compute_sapisid_hash_for_origin(
        headers: &std::collections::HashMap<String, String>,
        origin: &str,
    ) -> Option<String> {
        let cookie_header = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
            .map(|(_, v)| v.as_str())?;

        let sapisid = extract_cookie_value(cookie_header, "SAPISID")
            .or_else(|| extract_cookie_value(cookie_header, "__Secure-3PAPISID"))
            .or_else(|| extract_cookie_value(cookie_header, "__Secure-1PAPISID"))?;

        let ts = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let input = format!("{ts} {sapisid} {origin}");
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
        let is_production = self.api_base == DEFAULT_API_BASE;

        let attempts = if is_production {
            vec![
                YtmPlayerAttempt {
                    label: "ANDROID_MUSIC",
                    url: "https://music.youtube.com/youtubei/v1/player?prettyPrint=false"
                        .to_owned(),
                    user_agent: concat!(
                        "com.google.android.apps.youtube.music/7.27.52 ",
                        "(Linux; U; Android 14) gzip"
                    ),
                    client_name_id: Some("21"),
                    client_version: Some("7.27.52"),
                    use_cookie_auth: false,
                    auth_origin: "https://music.youtube.com",
                    send_html5_pref: false,
                    context: json!({
                        "client": {
                            "clientName": "ANDROID_MUSIC",
                            "clientVersion": "7.27.52",
                            "androidSdkVersion": 34,
                            "osName": "Android",
                            "osVersion": "14",
                            "hl": "en",
                            "gl": "US"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    label: "ANDROID_VR",
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: concat!(
                        "com.google.android.apps.youtube.vr.oculus/1.71.26 ",
                        "(Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip"
                    ),
                    client_name_id: Some("28"),
                    client_version: Some("1.71.26"),
                    use_cookie_auth: false,
                    auth_origin: "https://www.youtube.com",
                    send_html5_pref: false,
                    context: json!({
                        "client": {
                            "clientName": "ANDROID_VR",
                            "clientVersion": "1.71.26",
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
                    label: "ANDROID_VR_LEGACY",
                    url: concat!(
                        "https://music.youtube.com/",
                        "youtubei/v1/player?prettyPrint=false"
                    )
                    .to_owned(),
                    user_agent: concat!(
                        "com.google.android.apps.youtube.vr.oculus/1.65.10 ",
                        "(Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip"
                    ),
                    client_name_id: Some("28"),
                    client_version: Some("1.65.10"),
                    use_cookie_auth: false,
                    auth_origin: "https://music.youtube.com",
                    send_html5_pref: false,
                    context: json!({
                        "client": {
                            "clientName": "ANDROID_VR",
                            "clientVersion": "1.65.10",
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
                    label: "MWEB",
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: concat!(
                        "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 ",
                        "(KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"
                    ),
                    client_name_id: Some("2"),
                    client_version: Some("2.20250310.01.00"),
                    use_cookie_auth: !creds.headers.is_empty(),
                    auth_origin: "https://www.youtube.com",
                    send_html5_pref: true,
                    context: json!({
                        "client": {
                            "clientName": "MWEB",
                            "clientVersion": "2.20250310.01.00",
                            "hl": "en",
                            "gl": "US"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    label: "TVHTML5",
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version",
                    client_name_id: Some("7"),
                    client_version: Some("7.20251105.10.00"),
                    use_cookie_auth: !creds.headers.is_empty(),
                    auth_origin: "https://www.youtube.com",
                    send_html5_pref: true,
                    context: json!({
                        "client": {
                            "clientName": "TVHTML5",
                            "clientVersion": "7.20251105.10.00",
                            "hl": "en",
                            "gl": "US"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    label: "ANDROID",
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip",
                    client_name_id: Some("3"),
                    client_version: Some("20.10.38"),
                    use_cookie_auth: false,
                    auth_origin: "https://www.youtube.com",
                    send_html5_pref: false,
                    context: json!({
                        "client": {
                            "clientName": "ANDROID",
                            "clientVersion": "20.10.38",
                            "androidSdkVersion": 34,
                            "osName": "Android",
                            "osVersion": "14",
                            "hl": "en",
                            "gl": "US"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    label: "IOS",
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: concat!(
                        "com.google.ios.youtube/20.10.4 ",
                        "(iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X)"
                    ),
                    client_name_id: Some("5"),
                    client_version: Some("20.10.4"),
                    use_cookie_auth: false,
                    auth_origin: "https://www.youtube.com",
                    send_html5_pref: false,
                    context: json!({
                        "client": {
                            "clientName": "IOS",
                            "clientVersion": "20.10.4",
                            "deviceMake": "Apple",
                            "deviceModel": "iPhone16,2",
                            "osName": "iOS",
                            "osVersion": "18.3.2.22D82",
                            "hl": "en",
                            "gl": "US"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    label: "WEB_EMBEDDED_PLAYER",
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: BROWSER_UA,
                    client_name_id: Some("56"),
                    client_version: Some("1.20250310.01.00"),
                    use_cookie_auth: false,
                    auth_origin: "https://www.youtube.com",
                    send_html5_pref: true,
                    context: json!({
                        "client": {
                            "clientName": "WEB_EMBEDDED_PLAYER",
                            "clientVersion": "1.20250310.01.00",
                            "hl": "en",
                            "gl": "US"
                        },
                        "thirdParty": {
                            "embedUrl": "https://www.youtube.com/"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    label: "TVHTML5_SIMPLY",
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: concat!(
                        "Mozilla/5.0 (CrKey armv7l 1.5.16041) ",
                        "AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
                    ),
                    client_name_id: Some("85"),
                    client_version: Some("2.0"),
                    use_cookie_auth: false,
                    auth_origin: "https://www.youtube.com",
                    send_html5_pref: true,
                    context: json!({
                        "client": {
                            "clientName": "TVHTML5_SIMPLY_EMBEDDED_PLAYER",
                            "clientVersion": "2.0",
                            "hl": "en",
                            "gl": "US"
                        },
                        "thirdParty": {
                            "embedUrl": "https://www.youtube.com/"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    label: "WEB_SAFARI",
                    url: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false".to_owned(),
                    user_agent: concat!(
                        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) ",
                        "AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15"
                    ),
                    client_name_id: Some("1"),
                    client_version: Some("2.20250310.01.00"),
                    use_cookie_auth: !creds.headers.is_empty(),
                    auth_origin: "https://www.youtube.com",
                    send_html5_pref: true,
                    context: json!({
                        "client": {
                            "clientName": "WEB",
                            "clientVersion": "2.20250310.01.00",
                            "hl": "en",
                            "gl": "US"
                        }
                    }),
                },
                YtmPlayerAttempt {
                    label: "WEB_REMIX",
                    url: base_player_url.to_string(),
                    user_agent: BROWSER_UA,
                    client_name_id: None,
                    client_version: None,
                    use_cookie_auth: true,
                    auth_origin: "https://music.youtube.com",
                    send_html5_pref: true,
                    context: Self::innertube_context(),
                },
            ]
        } else {
            vec![YtmPlayerAttempt {
                label: "WEB_REMIX",
                url: base_player_url.to_string(),
                user_agent: BROWSER_UA,
                client_name_id: None,
                client_version: None,
                use_cookie_auth: true,
                auth_origin: "https://music.youtube.com",
                send_html5_pref: true,
                context: Self::innertube_context(),
            }]
        };

        let mut last_reason = String::new();
        for mut attempt in attempts {
            let client_visitor = if is_production && !attempt.use_cookie_auth {
                self.ensure_visitor_data_for_client(
                    attempt.label,
                    &attempt.context,
                    attempt.user_agent,
                    attempt.client_name_id,
                    attempt.client_version,
                )
                .await
            } else {
                None
            };
            if let (Some(vd), Some(client_obj)) = (
                client_visitor.as_ref(),
                attempt
                    .context
                    .get_mut("client")
                    .and_then(|v| v.as_object_mut()),
            ) {
                client_obj.insert("visitorData".to_owned(), json!(vd));
            }

            let Ok(parsed_url) = reqwest::Url::parse(&attempt.url) else {
                continue;
            };
            let body = if attempt.send_html5_pref {
                json!({
                    "context": attempt.context,
                    "videoId": external_id,
                    "contentCheckOk": true,
                    "racyCheckOk": true,
                    "playbackContext": {
                        "contentPlaybackContext": {
                            "html5Preference": "HTML5_PREF_WANTS"
                        }
                    }
                })
            } else {
                json!({
                    "context": attempt.context,
                    "videoId": external_id,
                    "contentCheckOk": true,
                    "racyCheckOk": true
                })
            };
            let req = if attempt.use_cookie_auth {
                let mut builder = Self::apply_auth_for_origin(
                    self.client.post(parsed_url),
                    &creds,
                    attempt.auth_origin,
                )?
                .header("User-Agent", attempt.user_agent);
                if let Some(cid) = attempt.client_name_id {
                    builder = builder.header("X-Youtube-Client-Name", cid);
                }
                if let Some(cver) = attempt.client_version {
                    builder = builder.header("X-Youtube-Client-Version", cver);
                }
                builder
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
                if let Some(ref vd) = client_visitor {
                    builder = builder.header("X-Goog-Visitor-Id", vd);
                }
                builder
            };
            let Ok(resp) = req.json(&body).send().await else {
                continue;
            };
            let status = resp.status();
            let Ok(player) = decode_json::<YtmPlayerResponse>(ProviderId::Ytmusic, resp).await
            else {
                last_reason = format!("player HTTP {status} decode failed");
                continue;
            };
            if let Some(ps) = &player.playability_status {
                if let Some(msg) = ps.reason.as_deref().filter(|s| !s.is_empty()) {
                    last_reason = format!("{}: {msg}", ps.status.as_deref().unwrap_or("ERROR"));
                } else if let Some(st) = ps.status.as_deref() {
                    last_reason = st.to_owned();
                }
            }

            let candidates = collect_streams_from_player(player, attempt.user_agent);
            if !is_production {
                if let Some(first) = candidates.into_iter().next() {
                    return Ok(first);
                }
                continue;
            }

            for candidate in candidates {
                match self.verify_stream_playable(&candidate).await {
                    Ok(()) => return Ok(candidate),
                    Err(err) => {
                        last_reason = format!("{} -> {err}", attempt.label);
                    }
                }
            }
        }

        if is_production {
            if let Some(watch_player) = self.fetch_watch_player_response(external_id, &creds).await
            {
                for candidate in collect_streams_from_player(watch_player, BROWSER_UA) {
                    match self.verify_stream_playable(&candidate).await {
                        Ok(()) => return Ok(candidate),
                        Err(err) => {
                            last_reason = format!("WATCH -> {err}");
                        }
                    }
                }
            }
        }

        if !last_reason.is_empty() {
            warn!(video_id = external_id, reason = %last_reason, "ytmusic direct streams unavailable");
        }
        if is_production {
            // YouTube blocks raw googlevideo CDN fetches without a live BotGuard/PO-Token
            // JS challenge; fall back cleanly to the official IFrame Player WebPlayback bridge.
            return Ok(StreamPayload::WebPlayback {
                provider: ProviderId::Ytmusic,
                external_id: external_id.to_owned(),
                access_token: String::new(),
            });
        }
        let reason = if last_reason.is_empty() {
            "no direct adaptive audio stream in player response".to_owned()
        } else {
            last_reason
        };
        Err(ProviderError::StreamUnavailable {
            provider: ProviderId::Ytmusic,
            reason,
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
    label: &'static str,
    url: String,
    user_agent: &'static str,
    client_name_id: Option<&'static str>,
    client_version: Option<&'static str>,
    use_cookie_auth: bool,
    auth_origin: &'static str,
    send_html5_pref: bool,
    context: Value,
}

fn parse_query_clen(url: &str) -> Option<u64> {
    let parsed = reqwest::Url::parse(url).ok()?;
    parsed
        .query_pairs()
        .find_map(|(k, v)| (k == "clen").then(|| v.parse::<u64>().ok()).flatten())
}

fn append_or_replace_query_range(url: &str, start: u64, end: u64) -> Result<reqwest::Url, String> {
    let mut parsed = reqwest::Url::parse(url).map_err(|e| format!("bad url: {e}"))?;
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| k != "range")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut qp = parsed.query_pairs_mut();
        qp.clear();
        for (k, v) in pairs {
            qp.append_pair(&k, &v);
        }
        qp.append_pair("range", &format!("{start}-{end}"));
    }
    Ok(parsed)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YtmPlayabilityStatus {
    status: Option<String>,
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YtmPlayerResponse {
    streaming_data: Option<YtmStreamingData>,
    playability_status: Option<YtmPlayabilityStatus>,
}

fn is_playable_aac_format(f: &YtmAdaptiveFormat) -> bool {
    matches!(f.itag, 139..=141)
        || (f.mime_type.starts_with("audio/mp4") && f.mime_type.contains("mp4a"))
}

fn is_playable_opus_format(f: &YtmAdaptiveFormat) -> bool {
    matches!(f.itag, 249..=251)
        || (f.mime_type.starts_with("audio/webm") && f.mime_type.contains("opus"))
}

fn extract_first_hls_probe_url(manifest_url: &str, text: &str) -> Option<String> {
    let base = reqwest::Url::parse(manifest_url).ok()?;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-MEDIA:") && line.contains("TYPE=AUDIO") {
            let Some(start) = line.find("URI=\"") else {
                continue;
            };
            let rest = &line[start + 5..];
            let Some(end) = rest.find('"') else {
                continue;
            };
            return base.join(&rest[..end]).ok().map(|u| u.to_string());
        }
        if !line.starts_with('#') {
            return base.join(line).ok().map(|u| u.to_string());
        }
    }
    None
}

fn collect_streams_from_player(player: YtmPlayerResponse, user_agent: &str) -> Vec<StreamPayload> {
    let Some(streaming) = player.streaming_data else {
        return Vec::new();
    };
    let mut formats: Vec<YtmAdaptiveFormat> = streaming
        .adaptive_formats
        .into_iter()
        .chain(streaming.formats)
        .filter(|f| {
            f.url.as_deref().is_some_and(|u| !u.trim().is_empty())
                && (is_playable_aac_format(f) || is_playable_opus_format(f) || f.itag == 18)
        })
        .collect();

    // Rank universal M4A/AAC (`itag 140`/`141`/`139`) first for rodio + WebView + Android,
    // followed by WebM/Opus (`itag 251`/`250`/`249`), then progressive MP4 (`itag 18`).
    formats.sort_by_key(|f| {
        let tier: u8 = if is_playable_aac_format(f) {
            3
        } else if is_playable_opus_format(f) {
            2
        } else {
            1
        };
        std::cmp::Reverse((tier, f.bitrate.unwrap_or(0)))
    });

    let mut out = Vec::new();
    let mut seen_urls = std::collections::HashSet::new();
    for fmt in formats {
        let Some(stream_url) = fmt.url.filter(|u| !u.trim().is_empty()) else {
            continue;
        };
        if !seen_urls.insert(stream_url.clone()) {
            continue;
        }
        let codec = if fmt.itag == 251
            || fmt.itag == 250
            || fmt.itag == 249
            || fmt.mime_type.contains("opus")
        {
            "opus"
        } else if fmt.itag == 18 {
            "mp4"
        } else {
            "aac"
        };
        let mut headers = HashMap::new();
        headers.insert("User-Agent".to_owned(), user_agent.to_owned());
        out.push(StreamPayload::DirectUrl {
            url: stream_url,
            format: codec.to_owned(),
            bitrate_kbps: fmt.bitrate.unwrap_or(128_000) / 1000,
            headers,
        });
    }

    if let Some(hls_url) = streaming
        .hls_manifest_url
        .filter(|u| !u.trim().is_empty() && !seen_urls.contains(u))
    {
        let mut headers = HashMap::new();
        headers.insert("User-Agent".to_owned(), user_agent.to_owned());
        out.push(StreamPayload::DirectUrl {
            url: hls_url,
            format: "hls".to_owned(),
            bitrate_kbps: 128,
            headers,
        });
    }

    out
}

fn extract_initial_player_json(html: &str) -> Option<&str> {
    for marker in [
        "ytInitialPlayerResponse = {",
        "\"ytInitialPlayerResponse\":{",
    ] {
        let Some(pos) = html.find(marker) else {
            continue;
        };
        let Some(brace_offset) = html[pos..].find('{') else {
            continue;
        };
        let slice = &html[pos + brace_offset..];
        let mut depth = 0usize;
        let mut in_str = false;
        let mut escaped = false;
        for (idx, ch) in slice.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && in_str {
                escaped = true;
                continue;
            }
            if ch == '"' {
                in_str = !in_str;
                continue;
            }
            if in_str {
                continue;
            }
            if ch == '{' {
                depth += 1;
            } else if ch == '}' {
                depth -= 1;
                if depth == 0 {
                    return Some(&slice[..=idx]);
                }
            }
        }
    }
    None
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

    #[test]
    fn ranks_universal_m4a_before_opus_mp4_and_hls() {
        let player = YtmPlayerResponse {
            playability_status: None,
            streaming_data: Some(YtmStreamingData {
                adaptive_formats: vec![
                    YtmAdaptiveFormat {
                        itag: 251,
                        mime_type: "audio/webm; codecs=\"opus\"".to_owned(),
                        bitrate: Some(160_000),
                        url: Some("https://cdn.example.com/251".to_owned()),
                    },
                    YtmAdaptiveFormat {
                        itag: 140,
                        mime_type: "audio/mp4; codecs=\"mp4a.40.2\"".to_owned(),
                        bitrate: Some(128_000),
                        url: Some("https://cdn.example.com/140".to_owned()),
                    },
                ],
                formats: vec![YtmAdaptiveFormat {
                    itag: 18,
                    mime_type: "video/mp4".to_owned(),
                    bitrate: Some(500_000),
                    url: Some("https://cdn.example.com/18".to_owned()),
                }],
                hls_manifest_url: Some("https://cdn.example.com/master.m3u8".to_owned()),
            }),
        };

        let candidates = collect_streams_from_player(player, "TestUA");
        let formats: Vec<&str> = candidates
            .iter()
            .filter_map(|c| match c {
                StreamPayload::DirectUrl { format, .. } => Some(format.as_str()),
                StreamPayload::WebPlayback { .. } => None,
            })
            .collect();
        assert_eq!(formats, vec!["aac", "opus", "mp4", "hls"]);
    }
}
