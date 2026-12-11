//! VK Music (`api.vk.com/method`, `login.vk.com`, and `m.vk.com/audio`) provider adapter.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use reqwest::Client;
use serde::Deserialize;
use tokio::sync::RwLock;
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
const DEFAULT_WEB_API_BASE: &str = "https://web.api.vk.ru/method";
const DEFAULT_WEB_BASE: &str = "https://m.vk.com";
const DEFAULT_LOGIN_BASE: &str = "https://login.vk.com";
const VK_API_VERSION: &str = "5.199";
const VK_WEB_APP_IDS: &[&str] = &["6287487", "7913379"];
const KATE_UA: &str = "KateMobileAndroid/56.1 lite-494 (Android 5.1.1; SDK 22; x86; unknown; en)";
const BROWSER_UA: &str = concat!(
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 ",
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
);
const MOBILE_WEB_UA: &str = concat!(
    "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 ",
    "(KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"
);

#[derive(Debug, Clone, Default)]
struct VkStreamHint {
    url: Option<String>,
    action_hash: Option<String>,
    url_hash: Option<String>,
}

impl VkStreamHint {
    fn reload_id(&self, external_id: &str) -> String {
        match (&self.action_hash, &self.url_hash) {
            (Some(a), Some(u)) if !a.is_empty() && !u.is_empty() => {
                format!("{external_id}_{a}_{u}")
            }
            (Some(a), _) if !a.is_empty() => format!("{external_id}_{a}"),
            _ => external_id.to_owned(),
        }
    }
}

/// Adapter for VK Music API and authenticated VK web sessions.
pub struct VkMusicProvider {
    client: Client,
    secrets: Arc<dyn SecretStore>,
    api_base: String,
    web_base: String,
    login_base: String,
    stream_hints: RwLock<HashMap<String, VkStreamHint>>,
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
            stream_hints: RwLock::new(HashMap::new()),
        })
    }

    async fn record_hints(&self, text: &str) {
        let extracted = collect_hints_from_text(text);
        if extracted.is_empty() {
            return;
        }
        let mut cache = self.stream_hints.write().await;
        if cache.len() > 8000 {
            cache.clear();
        }
        for (id, hint) in extracted {
            let entry = cache.entry(id).or_default();
            if hint.url.is_some() {
                entry.url = hint.url;
            }
            if hint.action_hash.is_some() {
                entry.action_hash = hint.action_hash;
            }
            if hint.url_hash.is_some() {
                entry.url_hash = hint.url_hash;
            }
        }
    }

    async fn call_method<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        token: &str,
        use_browser_ua: bool,
        extra_params: &[(&str, &str)],
    ) -> Result<T, ProviderError> {
        let mut bases = vec![self.api_base.as_str()];
        if self.api_base == DEFAULT_API_BASE && use_browser_ua {
            bases.push(DEFAULT_WEB_API_BASE);
        }

        let mut last_err = ProviderError::AuthExpired {
            provider: ProviderId::Vk,
        };
        for base in bases {
            match self
                .call_method_at(base, method, token, use_browser_ua, extra_params)
                .await
            {
                Ok(val) => return Ok(val),
                Err(err @ ProviderError::RateLimited { .. }) => return Err(err),
                Err(err) => last_err = err,
            }
        }
        Err(last_err)
    }

    fn apply_safe_session_headers(
        mut req: reqwest::RequestBuilder,
        headers: &HashMap<String, String>,
    ) -> reqwest::RequestBuilder {
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("origin")
                || k.eq_ignore_ascii_case("referer")
                || k.eq_ignore_ascii_case("host")
                || k.eq_ignore_ascii_case("content-length")
                || k.eq_ignore_ascii_case("accept-encoding")
                || k.eq_ignore_ascii_case("user-agent")
                || k.eq_ignore_ascii_case("x-requested-with")
                || k.eq_ignore_ascii_case("connection")
            {
                continue;
            }
            req = req.header(k, v);
        }
        req
    }

    async fn call_method_at<T: for<'de> Deserialize<'de>>(
        &self,
        api_base: &str,
        method: &str,
        token: &str,
        use_browser_ua: bool,
        extra_params: &[(&str, &str)],
    ) -> Result<T, ProviderError> {
        let mut url = join_url(ProviderId::Vk, api_base, method)?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("v", VK_API_VERSION);
            for (k, v) in extra_params {
                pairs.append_pair(k, v);
            }
        }
        let ua = if use_browser_ua { BROWSER_UA } else { KATE_UA };
        let resp = self
            .client
            .get(url)
            .bearer_auth(token)
            .header("User-Agent", ua)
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

    async fn mint_web_token(
        &self,
        headers: &HashMap<String, String>,
    ) -> Result<VkWebTokenData, ProviderError> {
        let mut bases = vec![self.login_base.as_str()];
        let app_ids: &[&str] = if self.login_base == DEFAULT_LOGIN_BASE {
            bases.push("https://login.vk.ru");
            VK_WEB_APP_IDS
        } else {
            &["6287487"]
        };

        let mut last_err = ProviderError::AuthExpired {
            provider: ProviderId::Vk,
        };
        for base in bases {
            for app_id in app_ids {
                match self.mint_web_token_at(base, app_id, headers).await {
                    Ok(data) => return Ok(data),
                    Err(err) => last_err = err,
                }
            }
        }
        Err(last_err)
    }

    async fn mint_web_token_at(
        &self,
        login_base: &str,
        app_id: &str,
        headers: &HashMap<String, String>,
    ) -> Result<VkWebTokenData, ProviderError> {
        let mut url = join_url(ProviderId::Vk, login_base, "")?;
        url.query_pairs_mut().append_pair("act", "web_token");

        let site_origin = if login_base.contains(".ru") {
            "https://vk.ru"
        } else {
            "https://vk.com"
        };
        let site_referer = format!("{site_origin}/");

        let req = Self::apply_safe_session_headers(
            self.client
                .post(url)
                .header("User-Agent", BROWSER_UA)
                .header("Origin", site_origin)
                .header("Referer", site_referer),
            headers,
        );
        let resp = req
            .form(&[("version", "1"), ("app_id", app_id)])
            .send()
            .await?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(ProviderError::AuthExpired {
                provider: ProviderId::Vk,
            });
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(ProviderError::RateLimited {
                provider: ProviderId::Vk,
                retry_after_secs: Some(5),
            });
        }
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
            let err_details = sanitize_web_token_error(&text);
            if err_details.to_ascii_lowercase().contains("auth")
                || err_details.to_ascii_lowercase().contains("login")
                || parsed.kind == "error"
            {
                return Err(ProviderError::AuthExpired {
                    provider: ProviderId::Vk,
                });
            }
            Err(ProviderError::InvalidResponse {
                provider: ProviderId::Vk,
                details: format!(
                    "web_token({login_base}, app={app_id}) type=`{}`: {err_details}",
                    parsed.kind
                ),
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
            return self.refresh_web_token_into(creds).await;
        }

        Err(ProviderError::AuthExpired {
            provider: ProviderId::Vk,
        })
    }

    async fn refresh_web_token_into(
        &self,
        creds: &mut StoredCredentials,
    ) -> Result<(String, bool), ProviderError> {
        if creds.headers.is_empty() {
            return Err(ProviderError::AuthExpired {
                provider: ProviderId::Vk,
            });
        }
        let web_tok = self.mint_web_token(&creds.headers).await?;
        creds.access_token = Some(web_tok.access_token.clone());
        if let Some(uid) = web_tok.user_id {
            creds.external_user_id = Some(uid.to_string());
        }
        save_credentials(self.secrets.as_ref(), ProviderId::Vk, creds)
            .await
            .map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Vk,
                details: format!("secret save failed: {err}"),
            })?;
        Ok((web_tok.access_token, true))
    }

    async fn fetch_web_audio_html(
        &self,
        creds: &StoredCredentials,
        query: Option<&str>,
    ) -> Result<(String, String), ProviderError> {
        let mut url = join_url(ProviderId::Vk, &self.web_base, "audio")?;
        if let Some(q) = query {
            url.query_pairs_mut()
                .append_pair("section", "search")
                .append_pair("q", q);
        }

        let req = Self::apply_safe_session_headers(
            self.client.get(url).header("User-Agent", MOBILE_WEB_UA),
            &creds.headers,
        );

        let resp = ensure_success(ProviderId::Vk, req.send().await?).await?;
        let origin = resp.url().origin().ascii_serialization();
        let final_url = format!("{origin}{}", resp.url().path());
        if final_url.contains("login") || final_url.contains("id.vk.") {
            return Err(ProviderError::AuthExpired {
                provider: ProviderId::Vk,
            });
        }
        let html = resp
            .text()
            .await
            .map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Vk,
                details: format!("failed to read VK HTML: {err}"),
            })?;
        self.record_hints(&html).await;
        Ok((html, final_url))
    }

    async fn post_al_audio_variants(
        &self,
        creds: &StoredCredentials,
        form_variants: &[&[(&str, &str)]],
        limit: usize,
        is_liked: bool,
    ) -> Result<(Vec<ExternalTrack>, String), ProviderError> {
        let targets: Vec<(&str, &str)> = if self.web_base == DEFAULT_WEB_BASE {
            vec![
                ("https://vk.com/al_audio.php", "https://vk.com"),
                ("https://vk.ru/al_audio.php", "https://vk.ru"),
            ]
        } else {
            vec![(&self.web_base, &self.web_base)]
        };

        let mut notes = Vec::new();
        for (endpoint_base, origin) in targets {
            let endpoint_url = if endpoint_base.ends_with("al_audio.php") {
                reqwest::Url::parse(endpoint_base).map_err(|err| {
                    ProviderError::InvalidResponse {
                        provider: ProviderId::Vk,
                        details: format!("invalid al_audio url: {err}"),
                    }
                })?
            } else {
                join_url(ProviderId::Vk, endpoint_base, "al_audio.php")?
            };
            let referer = format!("{origin}/audio");

            for form in form_variants {
                let req = Self::apply_safe_session_headers(
                    self.client
                        .post(endpoint_url.clone())
                        .header("User-Agent", BROWSER_UA)
                        .header("X-Requested-With", "XMLHttpRequest")
                        .header("Origin", origin)
                        .header("Referer", &referer),
                    &creds.headers,
                );
                let Ok(resp) = req.form(form).send().await else {
                    notes.push(format!("{origin} request error"));
                    continue;
                };
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                if !status.is_success() {
                    notes.push(format!("{origin} HTTP {}", status.as_u16()));
                    continue;
                }
                self.record_hints(&body).await;
                let tracks = parse_al_audio_response(&body, limit, is_liked);
                if !tracks.is_empty() {
                    return Ok((tracks, String::new()));
                }
                let preview: String = body
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(80)
                    .collect();
                notes.push(format!("{origin} ({}b): {preview}", body.len()));
            }
        }

        Ok((Vec::new(), notes.join(" | ")))
    }

    async fn fetch_al_audio_search(
        &self,
        creds: &StoredCredentials,
        query: &str,
        limit: usize,
    ) -> Result<(Vec<ExternalTrack>, String), ProviderError> {
        let form_variants: [&[(&str, &str)]; 2] = [
            &[
                ("act", "section"),
                ("al", "1"),
                ("claim", "0"),
                ("is_loading_all", "1"),
                ("section", "search"),
                ("q", query),
            ],
            &[
                ("act", "load_section"),
                ("al", "1"),
                ("claim", "0"),
                ("type", "search"),
                ("search_q", query),
            ],
        ];
        self.post_al_audio_variants(creds, &form_variants, limit, false)
            .await
    }

    async fn fetch_al_audio_library(
        &self,
        creds: &StoredCredentials,
        limit: usize,
    ) -> Result<Vec<ExternalTrack>, ProviderError> {
        let form_variants: [&[(&str, &str)]; 2] = [
            &[
                ("act", "section"),
                ("al", "1"),
                ("claim", "0"),
                ("is_loading_all", "1"),
                ("section", "all"),
            ],
            &[
                ("act", "load_section"),
                ("al", "1"),
                ("claim", "0"),
                ("type", "all"),
            ],
        ];
        let (tracks, _) = self
            .post_al_audio_variants(creds, &form_variants, limit, true)
            .await?;
        Ok(tracks)
    }

    async fn post_reload_audio(
        &self,
        creds: &StoredCredentials,
        external_id: &str,
        reload_id: &str,
    ) -> Result<Option<String>, ProviderError> {
        let targets: Vec<(&str, &str)> = if self.web_base == DEFAULT_WEB_BASE {
            vec![
                ("https://vk.com/al_audio.php", "https://vk.com"),
                ("https://vk.ru/al_audio.php", "https://vk.ru"),
            ]
        } else {
            vec![(&self.web_base, &self.web_base)]
        };

        for (endpoint_base, origin) in targets {
            let endpoint_url = if endpoint_base.ends_with("al_audio.php") {
                reqwest::Url::parse(endpoint_base).map_err(|err| {
                    ProviderError::InvalidResponse {
                        provider: ProviderId::Vk,
                        details: format!("invalid al_audio url: {err}"),
                    }
                })?
            } else {
                join_url(ProviderId::Vk, endpoint_base, "al_audio.php")?
            };
            let referer = format!("{origin}/audio");
            let req = Self::apply_safe_session_headers(
                self.client
                    .post(endpoint_url)
                    .header("User-Agent", BROWSER_UA)
                    .header("X-Requested-With", "XMLHttpRequest")
                    .header("Origin", origin)
                    .header("Referer", &referer),
                &creds.headers,
            );
            let Ok(resp) = req
                .form(&[("act", "reload_audio"), ("al", "1"), ("ids", reload_id)])
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let body = resp.text().await.unwrap_or_default();
            if let Some(url) = extract_vk_reload_audio_url(&body, external_id) {
                return Ok(Some(url));
            }
        }
        Ok(None)
    }

    async fn fetch_track_page_hints(
        &self,
        creds: &StoredCredentials,
        external_id: &str,
    ) -> Option<VkStreamHint> {
        let urls: Vec<String> = if self.web_base == DEFAULT_WEB_BASE {
            vec![
                format!("https://m.vk.com/audio{external_id}"),
                format!("https://vk.com/audio{external_id}"),
                format!("https://m.vk.ru/audio{external_id}"),
            ]
        } else {
            vec![format!("{}/audio{external_id}", self.web_base)]
        };

        for page_url in urls {
            let Ok(parsed) = reqwest::Url::parse(&page_url) else {
                continue;
            };
            let req = Self::apply_safe_session_headers(
                self.client.get(parsed).header("User-Agent", MOBILE_WEB_UA),
                &creds.headers,
            );
            let Ok(resp) = req.send().await else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let html = resp.text().await.unwrap_or_default();
            self.record_hints(&html).await;
            if let Some(hint) = self.stream_hints.read().await.get(external_id).cloned() {
                if hint.url.is_some() || hint.action_hash.is_some() {
                    return Some(hint);
                }
            }
        }
        None
    }

    async fn reload_al_audio_url(
        &self,
        creds: &StoredCredentials,
        external_id: &str,
    ) -> Result<Option<String>, ProviderError> {
        let cached = self.stream_hints.read().await.get(external_id).cloned();
        let initial_reload_id = cached
            .as_ref()
            .map_or_else(|| external_id.to_owned(), |h| h.reload_id(external_id));

        if let Some(url) = self
            .post_reload_audio(creds, external_id, &initial_reload_id)
            .await?
        {
            return Ok(Some(url));
        }

        if let Some(hint) = self.fetch_track_page_hints(creds, external_id).await {
            let hashed_id = hint.reload_id(external_id);
            if hashed_id != initial_reload_id {
                if let Some(url) = self
                    .post_reload_audio(creds, external_id, &hashed_id)
                    .await?
                {
                    return Ok(Some(url));
                }
            }
            if let Some(direct) = hint.url {
                return Ok(Some(direct));
            }
        }

        Ok(cached.and_then(|h| h.url))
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
        let api_failure = match self.ensure_api_token(&mut creds).await {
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
                    Ok(_) => "audio.search returned 0 items".to_owned(),
                    Err(ProviderError::AuthExpired { .. }) if !creds.headers.is_empty() => {
                        match self.refresh_web_token_into(&mut creds).await {
                            Ok((fresh_tok, _)) => {
                                match self
                                    .call_method::<VkAudioList>(
                                        "audio.search",
                                        &fresh_tok,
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
                                    Ok(_) => "refreshed audio.search: 0 items".to_owned(),
                                    Err(e) => e.to_string(),
                                }
                            }
                            Err(e) => e.to_string(),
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
                        err.to_string()
                    }
                }
            }
            Err(err) => {
                if creds.headers.is_empty() {
                    return Err(err);
                }
                err.to_string()
            }
        };

        if !creds.headers.is_empty() {
            let (al_tracks, al_note) = self
                .fetch_al_audio_search(&creds, query, limit as usize)
                .await?;
            if !al_tracks.is_empty() {
                return Ok(al_tracks);
            }

            let (html, _safe_url) = self.fetch_web_audio_html(&creds, Some(query)).await?;
            let mut tracks = parse_data_audio_tracks(&html, limit as usize, false);
            if tracks.is_empty() {
                tracks = parse_embedded_json_audio_tracks(&html, limit as usize, false);
            }
            let _ = (&api_failure, &al_note);
            return Ok(tracks);
        }

        Ok(Vec::new())
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalArtist>, ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        if let Ok((token, is_web)) = self.ensure_api_token(&mut creds).await {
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
                Ok(list) if !list.items.is_empty() => {
                    return Ok(list.items.into_iter().map(Into::into).collect());
                }
                Ok(_) => {}
                Err(_) if !creds.headers.is_empty() => {}
                Err(err) => return Err(err),
            }
        }

        if !creds.headers.is_empty() {
            let Ok((tracks, _)) = self.fetch_al_audio_search(&creds, query, 25).await else {
                return Ok(Vec::new());
            };
            return Ok(derive_artists_from_tracks(
                &tracks,
                Some(query),
                limit as usize,
            ));
        }

        Ok(Vec::new())
    }

    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let mut resolved_url: Option<String> = None;

        if let Ok((token, is_web)) = self.ensure_api_token(&mut creds).await {
            let first_res = self
                .call_method::<Vec<VkAudioItem>>(
                    "audio.getById",
                    &token,
                    is_web,
                    &[("audios", external_id)],
                )
                .await;
            let retried = match first_res {
                Ok(items) => Ok(items),
                Err(ProviderError::AuthExpired { .. }) if !creds.headers.is_empty() => {
                    match self.refresh_web_token_into(&mut creds).await {
                        Ok((fresh_tok, _)) => {
                            self.call_method::<Vec<VkAudioItem>>(
                                "audio.getById",
                                &fresh_tok,
                                true,
                                &[("audios", external_id)],
                            )
                            .await
                        }
                        Err(err) => Err(err),
                    }
                }
                Err(err) => Err(err),
            };
            match retried {
                Ok(items) => {
                    if let Some(url) = items.into_iter().next().and_then(|i| i.url) {
                        if !url.trim().is_empty() {
                            resolved_url = Some(url);
                        }
                    }
                }
                Err(err) if creds.headers.is_empty() => {
                    return Err(err);
                }
                Err(err) => {
                    warn!(
                        provider = "vk",
                        error = %err,
                        "vk audio.getById failed, trying reload_audio"
                    );
                }
            }
        } else if creds.headers.is_empty() {
            return Err(ProviderError::AuthExpired {
                provider: ProviderId::Vk,
            });
        }

        if resolved_url.is_none() && !creds.headers.is_empty() {
            resolved_url = self.reload_al_audio_url(&creds, external_id).await?;
        }

        let raw_url = resolved_url.ok_or_else(|| ProviderError::StreamUnavailable {
            provider: ProviderId::Vk,
            reason: "audio URL restricted or empty".to_owned(),
        })?;

        let vk_user_id = creds
            .external_user_id
            .as_deref()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let stream_url = if raw_url.contains("audio_api_unavailable.mp3") {
            decode_vk_unmasked_url(&raw_url, vk_user_id)?
        } else {
            raw_url
        };

        let format = if stream_url.contains(".m3u8") {
            "hls"
        } else {
            "mp3"
        };

        let mut stream_headers = HashMap::new();
        stream_headers.insert("User-Agent".to_owned(), BROWSER_UA.to_owned());
        stream_headers.insert("Referer".to_owned(), "https://vk.com/".to_owned());
        for (k, v) in &creds.headers {
            if k.eq_ignore_ascii_case("cookie") {
                stream_headers.insert("Cookie".to_owned(), v.clone());
            }
        }

        Ok(StreamPayload::DirectUrl {
            url: stream_url,
            format: format.to_owned(),
            bitrate_kbps: 320,
            headers: stream_headers,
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
        let res = self
            .call_method::<serde_json::Value>(
                method,
                &token,
                is_web,
                &[("owner_id", owner_id), ("audio_id", audio_id)],
            )
            .await;
        if matches!(res, Err(ProviderError::AuthExpired { .. })) && !creds.headers.is_empty() {
            let (fresh_tok, _) = self.refresh_web_token_into(&mut creds).await?;
            let _: serde_json::Value = self
                .call_method(
                    method,
                    &fresh_tok,
                    true,
                    &[("owner_id", owner_id), ("audio_id", audio_id)],
                )
                .await?;
            return Ok(());
        }
        res.map(|_| ())
    }

    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let (token, is_web) = self.ensure_api_token(&mut creds).await?;
        let method = if liked {
            "audio.followArtist"
        } else {
            "audio.unfollowArtist"
        };
        let res = self
            .call_method::<serde_json::Value>(method, &token, is_web, &[("artist_id", external_id)])
            .await;
        if matches!(res, Err(ProviderError::AuthExpired { .. })) && !creds.headers.is_empty() {
            let (fresh_tok, _) = self.refresh_web_token_into(&mut creds).await?;
            let _: serde_json::Value = self
                .call_method(method, &fresh_tok, true, &[("artist_id", external_id)])
                .await?;
            return Ok(());
        }
        res.map(|_| ())
    }

    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
        let mut creds = require_credentials(self.secrets.as_ref(), ProviderId::Vk).await?;
        let has_cookies = !creds.headers.is_empty();
        if let Ok((mut token, mut is_web)) = self.ensure_api_token(&mut creds).await {
            let mut api_tracks = Vec::new();
            let mut offset = 0usize;
            let mut api_succeeded = false;
            while offset < 5000 {
                let offset_str = offset.to_string();
                let res = self
                    .call_method::<VkAudioList>(
                        "audio.get",
                        &token,
                        is_web,
                        &[("count", "500"), ("offset", &offset_str)],
                    )
                    .await;
                let list = match res {
                    Ok(list) => {
                        api_succeeded = true;
                        list
                    }
                    Err(ProviderError::AuthExpired { .. }) if offset == 0 && has_cookies => {
                        let Ok((fresh_tok, _)) = self.refresh_web_token_into(&mut creds).await
                        else {
                            break;
                        };
                        token = fresh_tok;
                        is_web = true;
                        let Ok(retry_list) = self
                            .call_method::<VkAudioList>(
                                "audio.get",
                                &token,
                                true,
                                &[("count", "500"), ("offset", &offset_str)],
                            )
                            .await
                        else {
                            break;
                        };
                        api_succeeded = true;
                        retry_list
                    }
                    Err(err) if !has_cookies && offset == 0 => return Err(err),
                    Err(_) => break,
                };
                if list.items.is_empty() {
                    break;
                }
                let batch_len = list.items.len();
                for item in list.items {
                    let mut track: ExternalTrack = item.into();
                    track.is_liked = true;
                    push_unique_track(&mut api_tracks, track);
                }
                if batch_len < 500 {
                    break;
                }
                offset += batch_len;
            }
            if !api_tracks.is_empty() || (api_succeeded && !has_cookies) {
                let liked_artists = derive_artists_from_tracks(&api_tracks, None, 1000);
                return Ok(UserLibrarySnapshot {
                    liked_tracks: api_tracks,
                    liked_artists,
                });
            }
        } else if !has_cookies {
            return Err(ProviderError::AuthExpired {
                provider: ProviderId::Vk,
            });
        }

        let mut liked_tracks = self
            .fetch_al_audio_library(&creds, 5000)
            .await
            .unwrap_or_default();
        if liked_tracks.is_empty() {
            let (html, _url) = self.fetch_web_audio_html(&creds, None).await?;
            liked_tracks = parse_data_audio_tracks(&html, 5000, true);
            if liked_tracks.is_empty() {
                liked_tracks = parse_embedded_json_audio_tracks(&html, 5000, true);
            }
        }
        let liked_artists = derive_artists_from_tracks(&liked_tracks, None, 1000);
        Ok(UserLibrarySnapshot {
            liked_tracks,
            liked_artists,
        })
    }
}

fn derive_artists_from_tracks(
    tracks: &[ExternalTrack],
    query_filter: Option<&str>,
    limit: usize,
) -> Vec<ExternalArtist> {
    let clean_query = query_filter.map(|q| q.trim().to_lowercase());
    let mut out: Vec<ExternalArtist> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for track in tracks {
        for raw_name in track.artist_names.split(',') {
            let name = raw_name.trim();
            if name.is_empty() || name.eq_ignore_ascii_case("unknown") {
                continue;
            }
            let norm = name.to_lowercase();
            let filtered_out = clean_query
                .as_ref()
                .is_some_and(|q| !q.is_empty() && !norm.contains(q) && !q.contains(&norm));
            if filtered_out {
                continue;
            }
            if let Some(&idx) = index_by_key.get(&norm) {
                if out[idx].sample_titles.len() < 3
                    && !out[idx].sample_titles.contains(&track.title)
                {
                    out[idx].sample_titles.push(track.title.clone());
                }
            } else if out.len() < limit {
                index_by_key.insert(norm.clone(), out.len());
                out.push(ExternalArtist {
                    provider: ProviderId::Vk,
                    external_id: format!("vk-art:{norm}"),
                    name: name.to_owned(),
                    avatar_url: None,
                    sample_titles: vec![track.title.clone()],
                });
            }
        }
    }

    out
}

fn parse_vk_audio_tuple(arr: &[serde_json::Value], is_liked: bool) -> Option<ExternalTrack> {
    let id = arr.first().and_then(|v| v.as_i64())?;
    let owner_id = arr.get(1).and_then(|v| v.as_i64())?;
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
    if title.is_empty() || id <= 0 {
        return None;
    }

    Some(ExternalTrack {
        provider: ProviderId::Vk,
        external_id: format!("{owner_id}_{id}"),
        isrc: None,
        title: decode_html_entities(title),
        artist_names: decode_html_entities(artist),
        duration_ms: duration_secs.saturating_mul(1000),
        cover_url: None,
        stream_quality: Some("mp3_320".to_owned()),
        is_liked,
    })
}

fn push_unique_track(tracks: &mut Vec<ExternalTrack>, track: ExternalTrack) {
    if !tracks
        .iter()
        .any(|existing| existing.external_id == track.external_id)
    {
        tracks.push(track);
    }
}

fn collect_vk_audio_values(
    value: &serde_json::Value,
    tracks: &mut Vec<ExternalTrack>,
    limit: usize,
    is_liked: bool,
) {
    if tracks.len() >= limit {
        return;
    }
    match value {
        serde_json::Value::Array(arr) => {
            if let Some(track) = parse_vk_audio_tuple(arr, is_liked) {
                push_unique_track(tracks, track);
                return;
            }
            for item in arr {
                collect_vk_audio_values(item, tracks, limit, is_liked);
                if tracks.len() >= limit {
                    break;
                }
            }
        }
        serde_json::Value::Object(map) => {
            for val in map.values() {
                collect_vk_audio_values(val, tracks, limit, is_liked);
                if tracks.len() >= limit {
                    break;
                }
            }
        }
        serde_json::Value::String(text) if text.contains("data-audio") => {
            let remaining = limit.saturating_sub(tracks.len());
            for track in parse_data_audio_tracks(text, remaining, is_liked) {
                push_unique_track(tracks, track);
            }
        }
        _ => {}
    }
}

fn parse_al_audio_response(body: &str, limit: usize, is_liked: bool) -> Vec<ExternalTrack> {
    let trimmed = body.trim();
    let json_candidate = trimmed.strip_prefix("<!--").unwrap_or(trimmed).trim();
    let mut tracks = Vec::new();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(json_candidate) {
        collect_vk_audio_values(&val, &mut tracks, limit, is_liked);
    }
    if tracks.is_empty() {
        return parse_data_audio_tracks(body, limit, is_liked);
    }
    tracks
}

fn extract_balanced_json_array(input: &str) -> Option<&str> {
    if !input.starts_with('[') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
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
        if ch == '[' {
            depth += 1;
        } else if ch == ']' {
            depth -= 1;
            if depth == 0 {
                return Some(&input[..=idx]);
            }
        }
    }
    None
}

fn parse_embedded_json_audio_tracks(
    html: &str,
    limit: usize,
    is_liked: bool,
) -> Vec<ExternalTrack> {
    let mut tracks = Vec::new();
    for needle in [
        "\"list\":[[",
        "\"audios\":[[",
        "\"list\": [",
        "\"audios\": [",
    ] {
        let mut rest = html;
        while tracks.len() < limit {
            let Some(pos) = rest.find(needle) else {
                break;
            };
            let Some(rel_bracket) = rest[pos..].find('[') else {
                break;
            };
            let bracket_start = &rest[pos + rel_bracket..];
            if let Some(arr_slice) = extract_balanced_json_array(bracket_start) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(arr_slice) {
                    collect_vk_audio_values(&val, &mut tracks, limit, is_liked);
                }
                rest = &bracket_start[arr_slice.len()..];
            } else {
                rest = &rest[pos + needle.len()..];
            }
        }
    }
    tracks
}

fn sanitize_web_token_error(raw: &str) -> String {
    if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(raw) {
        let Some(obj) = val.as_object_mut() else {
            return raw.chars().take(120).collect();
        };
        obj.remove("data");
        obj.remove("access_token");
        return serde_json::to_string(&val)
            .map(|s| s.chars().take(160).collect())
            .unwrap_or_else(|_| raw.chars().take(120).collect());
    }
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect()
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

        if let Some(track) = val
            .as_array()
            .and_then(|arr| parse_vk_audio_tuple(arr, is_liked))
        {
            push_unique_track(&mut tracks, track);
        }
    }

    tracks
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#039;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[derive(Debug, Deserialize)]
struct VkWebTokenResponse {
    #[serde(rename = "type")]
    kind: String,
    data: Option<VkWebTokenData>,
}

#[derive(Deserialize)]
struct VkWebTokenData {
    access_token: String,
    user_id: Option<i64>,
}

impl std::fmt::Debug for VkWebTokenData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VkWebTokenData")
            .field("access_token", &"[REDACTED]")
            .field("user_id", &self.user_id)
            .finish()
    }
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

fn extract_vk_reload_audio_url(body: &str, target_external_id: &str) -> Option<String> {
    let trimmed = body.trim();
    let json_candidate = trimmed.strip_prefix("<!--").unwrap_or(trimmed).trim();
    let val = serde_json::from_str::<serde_json::Value>(json_candidate).ok()?;
    find_audio_url_in_value(&val, target_external_id, true)
        .or_else(|| find_audio_url_in_value(&val, target_external_id, false))
}

fn find_audio_url_in_value(
    val: &serde_json::Value,
    target_external_id: &str,
    exact_only: bool,
) -> Option<String> {
    match val {
        serde_json::Value::Array(arr) => {
            if let (Some(id), Some(owner_id), Some(raw_url)) = (
                arr.first().and_then(|v| v.as_i64()),
                arr.get(1).and_then(|v| v.as_i64()),
                arr.get(2).and_then(|v| v.as_str()),
            ) {
                let candidate_id = format!("{owner_id}_{id}");
                let trimmed = raw_url.trim();
                let id_ok = if exact_only {
                    candidate_id == target_external_id
                } else {
                    true
                };
                if id_ok && (trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
                    return Some(trimmed.to_owned());
                }
            }
            arr.iter()
                .find_map(|item| find_audio_url_in_value(item, target_external_id, exact_only))
        }
        serde_json::Value::Object(map) => map
            .values()
            .find_map(|item| find_audio_url_in_value(item, target_external_id, exact_only)),
        _ => None,
    }
}

fn extract_vk_stream_hint(arr: &[serde_json::Value]) -> Option<(String, VkStreamHint)> {
    let id = arr.first().and_then(|v| v.as_i64())?;
    let owner_id = arr.get(1).and_then(|v| v.as_i64())?;
    if id <= 0 {
        return None;
    }
    let url = arr
        .get(2)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .map(str::to_owned);
    let hashes = arr.get(13).and_then(|v| v.as_str()).unwrap_or_default();
    let parts: Vec<&str> = hashes.split('/').collect();
    let action_hash = parts
        .get(2)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let url_hash = parts
        .get(5)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if url.is_none() && action_hash.is_none() {
        return None;
    }
    Some((
        format!("{owner_id}_{id}"),
        VkStreamHint {
            url,
            action_hash,
            url_hash,
        },
    ))
}

fn collect_hints_from_value(val: &serde_json::Value, out: &mut Vec<(String, VkStreamHint)>) {
    match val {
        serde_json::Value::Array(arr) => {
            if let Some(pair) = extract_vk_stream_hint(arr) {
                out.push(pair);
                return;
            }
            for item in arr {
                collect_hints_from_value(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                collect_hints_from_value(item, out);
            }
        }
        serde_json::Value::String(s) if s.contains("data-audio") => {
            out.extend(collect_hints_from_html_attrs(s));
        }
        _ => {}
    }
}

fn collect_hints_from_html_attrs(html: &str) -> Vec<(String, VkStreamHint)> {
    let mut out = Vec::new();
    let mut rest = html;
    while out.len() < 4000 {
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
        let decoded = decode_html_entities(raw_attr);
        if let Ok(serde_json::Value::Array(arr)) =
            serde_json::from_str::<serde_json::Value>(&decoded)
        {
            if let Some(pair) = extract_vk_stream_hint(&arr) {
                out.push(pair);
            }
        }
    }
    out
}

fn collect_hints_from_text(text: &str) -> Vec<(String, VkStreamHint)> {
    let trimmed = text.trim();
    let json_candidate = trimmed.strip_prefix("<!--").unwrap_or(trimmed).trim();
    let mut out = Vec::new();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(json_candidate) {
        collect_hints_from_value(&val, &mut out);
    }
    out.extend(collect_hints_from_html_attrs(text));
    out
}

fn vk_custom_b64_decode(input: &str) -> Option<String> {
    const VK_ALPHA: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMN0PQRSTUVWXYZO123456789+/=";
    const STD_ALPHA: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";

    let translated: String = input
        .chars()
        .map(|ch| {
            let norm = if ch == ' ' { '+' } else { ch };
            VK_ALPHA
                .find(norm)
                .and_then(|idx| STD_ALPHA.chars().nth(idx))
                .unwrap_or(norm)
        })
        .collect();
    let pad = (4 - (translated.len() % 4)) % 4;
    let padded = format!("{translated}{}", "=".repeat(pad));
    let bytes = STANDARD.decode(&padded).ok()?;
    Some(bytes.into_iter().map(char::from).collect())
}

fn vk_shuffle_chars(input: &str, seed: i64) -> String {
    let mut chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    if len == 0 {
        return String::new();
    }
    let len_i64 = len as i64;
    let mut indices = vec![0usize; len];
    let mut e = (seed.unsigned_abs() % (len as u64)) as i64;
    let mut a = len;
    while a > 0 {
        a -= 1;
        let a_i64 = a as i64;
        e = ((len_i64 * (a_i64 + 1)) ^ (e + a_i64)) % len_i64;
        indices[a] = e.unsigned_abs() as usize;
    }
    for i in 1..len {
        let j = indices[len - 1 - i];
        if j < len {
            chars.swap(i, j);
        }
    }
    chars.into_iter().collect()
}

fn vk_rotate_chars(input: &str, shift: i64) -> String {
    const RING: &str = concat!(
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMN0PQRSTUVWXYZO123456789+/",
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMN0PQRSTUVWXYZO123456789+/"
    );
    let ring: Vec<char> = RING.chars().collect();
    let shift_norm = shift.rem_euclid(64) as usize;
    input
        .chars()
        .map(|ch| {
            if let Some(pos) = ring.iter().rposition(|&c| c == ch) {
                if pos >= shift_norm {
                    return ring[pos - shift_norm];
                }
            }
            ch
        })
        .collect()
}

fn decode_vk_unmasked_url(raw_url: &str, vk_user_id: i64) -> Result<String, ProviderError> {
    let parsed = reqwest::Url::parse(raw_url).map_err(|_| ProviderError::StreamUnavailable {
        provider: ProviderId::Vk,
        reason: "invalid masked VK audio URL".to_owned(),
    })?;
    let extra = parsed
        .query_pairs()
        .find(|(k, _)| k == "extra")
        .map(|(_, v)| v.into_owned())
        .ok_or_else(|| ProviderError::StreamUnavailable {
            provider: ProviderId::Vk,
            reason: "masked VK audio URL without extra parameter".to_owned(),
        })?;
    let (first_part, inline_ops) = extra.split_once('#').unwrap_or((&extra, ""));
    let ops_part = if inline_ops.is_empty() {
        parsed.fragment().unwrap_or("")
    } else {
        inline_ops
    };
    let mut current =
        vk_custom_b64_decode(first_part).ok_or_else(|| ProviderError::StreamUnavailable {
            provider: ProviderId::Vk,
            reason: "failed decoding masked VK audio payload".to_owned(),
        })?;

    if !ops_part.is_empty() {
        if let Some(decoded_ops) = vk_custom_b64_decode(ops_part) {
            for op in decoded_ops.split('\t').rev() {
                let (cmd, arg) = op.split_once('\x0b').unwrap_or((op, ""));
                match cmd {
                    "v" => current = current.chars().rev().collect(),
                    "r" => {
                        if let Ok(shift) = arg.parse::<i64>() {
                            current = vk_rotate_chars(&current, shift);
                        }
                    }
                    "s" => {
                        if let Ok(seed) = arg.parse::<i64>() {
                            current = vk_shuffle_chars(&current, seed);
                        }
                    }
                    "i" => {
                        if let Ok(seed) = arg.parse::<i64>() {
                            current = vk_shuffle_chars(&current, seed ^ vk_user_id);
                        }
                    }
                    "x" => {
                        if let Some(key_ch) = arg.bytes().next() {
                            current = current.bytes().map(|b| char::from(b ^ key_ch)).collect();
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if current.starts_with("http://") || current.starts_with("https://") {
        Ok(current)
    } else {
        Err(ProviderError::StreamUnavailable {
            provider: ProviderId::Vk,
            reason: "VK returned protected stream requiring API token".to_owned(),
        })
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

    #[test]
    fn parses_al_audio_json_and_embedded_list_arrays() {
        let al_body =
            r#"<!--{"payload":[0,{"playlist":{"list":[[901,77,"","Starlight","Muse",240]]}}]}"#;
        let tracks = parse_al_audio_response(al_body, 10, false);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].external_id, "77_901");
        assert_eq!(tracks[0].title, "Starlight");
        assert_eq!(tracks[0].artist_names, "Muse");

        let html = concat!(
            r#"<html><script>window.__STATE__={"list":["#,
            r#"[902,88,"","Supermassive","Muse",209],"#,
            r#"[903,88,"","Hysteria","Muse",227]]};</script></html>"#,
        );
        let embedded = parse_embedded_json_audio_tracks(html, 10, false);
        assert_eq!(embedded.len(), 2);
        assert_eq!(embedded[0].external_id, "88_902");
        assert_eq!(embedded[0].duration_ms, 209_000);
        assert_eq!(embedded[1].external_id, "88_903");
    }

    #[test]
    fn extracts_stream_url_from_vk_reload_audio_payload() {
        let body = concat!(
            r#"<!--{"payload":[0,[[[456,123,"#,
            r#""https://cdn.example.vk/track.mp3","Title","Artist",210]]]]}"#
        );
        let url = extract_vk_reload_audio_url(body, "123_456").expect("reload url");
        assert_eq!(url, "https://cdn.example.vk/track.mp3");
    }

    #[test]
    fn decodes_vk_unmasked_url_with_reverse_op() {
        const VK_ALPHA: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMN0PQRSTUVWXYZO123456789+/=";
        const STD_ALPHA: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";
        let encode_vk = |s: &str| -> String {
            STANDARD
                .encode(s.as_bytes())
                .chars()
                .map(|c| {
                    STD_ALPHA
                        .find(c)
                        .and_then(|i| VK_ALPHA.chars().nth(i))
                        .unwrap_or(c)
                })
                .collect()
        };
        let rev_url: String = "https://cdn.example.vk/song.mp3".chars().rev().collect();
        let masked = format!(
            "https://vk.com/mp3/audio_api_unavailable.mp3?extra={}#{}",
            encode_vk(&rev_url),
            encode_vk("v")
        );
        let unmasked = decode_vk_unmasked_url(&masked, 0).expect("unmasked");
        assert_eq!(unmasked, "https://cdn.example.vk/song.mp3");
    }
}
