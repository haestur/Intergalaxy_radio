//! Yandex Music REST API (`api.music.yandex.net`) provider adapter.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use md5::{Digest, Md5};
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

const DEFAULT_API_BASE: &str = "https://api.music.yandex.net";

/// Adapter for Yandex Music REST API.
pub struct YandexMusicProvider {
    client: Client,
    secrets: Arc<dyn SecretStore>,
    api_base: String,
}

impl YandexMusicProvider {
    /// Creates a production [`YandexMusicProvider`] pointing to `api.music.yandex.net`.
    pub fn new(secrets: Arc<dyn SecretStore>) -> Result<Self, ProviderError> {
        Self::with_base_url(secrets, DEFAULT_API_BASE)
    }

    /// Creates a [`YandexMusicProvider`] with a custom base URL (for `wiremock` tests).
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

    fn auth_header(token: &str) -> String {
        format!("OAuth {token}")
    }
}

#[async_trait]
impl MusicProvider for YandexMusicProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Yandex
    }

    async fn authenticate(&self, payload: AuthPayload) -> Result<AccountProfile, ProviderError> {
        let (access_token, refresh_token) = match payload {
            AuthPayload::Token {
                access_token,
                refresh_token,
            } => (access_token, refresh_token),
            AuthPayload::OAuthCode { .. } | AuthPayload::SessionHeaders { .. } => {
                return Err(ProviderError::AuthExpired {
                    provider: ProviderId::Yandex,
                });
            }
        };

        let url = join_url(ProviderId::Yandex, &self.api_base, "account/status")?;
        let resp = self
            .client
            .get(url)
            .header("Authorization", Self::auth_header(&access_token))
            .send()
            .await?;
        let status: YandexEnvelope<YandexAccountStatus> =
            decode_json(ProviderId::Yandex, resp).await?;
        let uid = status.result.account.uid.to_string();
        let display_name = status
            .result
            .account
            .display_name
            .or(status.result.account.login);

        let creds = StoredCredentials {
            access_token: Some(access_token),
            refresh_token,
            external_user_id: Some(uid.clone()),
            ..StoredCredentials::default()
        };
        save_credentials(self.secrets.as_ref(), ProviderId::Yandex, &creds)
            .await
            .map_err(|err| ProviderError::InvalidResponse {
                provider: ProviderId::Yandex,
                details: format!("secret save failed: {err}"),
            })?;

        info!(provider = "yandex", "authenticated yandex music account");
        Ok(AccountProfile {
            external_user_id: uid,
            display_name,
        })
    }

    async fn refresh_session(&self) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Yandex).await?;
        let _ = require_access_token(ProviderId::Yandex, &creds)?;
        Ok(())
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalTrack>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Yandex).await?;
        let token = require_access_token(ProviderId::Yandex, &creds)?;
        let mut url = join_url(ProviderId::Yandex, &self.api_base, "search")?;
        url.query_pairs_mut()
            .append_pair("text", query)
            .append_pair("type", "track")
            .append_pair("page", "0")
            .append_pair("pageSize", &limit.clamp(1, 50).to_string());

        let resp = self
            .client
            .get(url)
            .header("Authorization", Self::auth_header(token))
            .send()
            .await?;
        let parsed: YandexEnvelope<YandexSearchResult> =
            decode_json(ProviderId::Yandex, resp).await?;

        Ok(parsed
            .result
            .tracks
            .map(|t| t.results.into_iter().map(Into::into).collect())
            .unwrap_or_default())
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalArtist>, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Yandex).await?;
        let token = require_access_token(ProviderId::Yandex, &creds)?;
        let mut url = join_url(ProviderId::Yandex, &self.api_base, "search")?;
        url.query_pairs_mut()
            .append_pair("text", query)
            .append_pair("type", "artist")
            .append_pair("page", "0")
            .append_pair("pageSize", &limit.clamp(1, 50).to_string());

        let resp = self
            .client
            .get(url)
            .header("Authorization", Self::auth_header(token))
            .send()
            .await?;
        let parsed: YandexEnvelope<YandexSearchResult> =
            decode_json(ProviderId::Yandex, resp).await?;

        let mut artists: Vec<ExternalArtist> = parsed
            .result
            .artists
            .map(|a| a.results.into_iter().map(Into::into).collect())
            .unwrap_or_default();

        if artists.is_empty() && self.api_base == DEFAULT_API_BASE {
            let mut all_url = join_url(ProviderId::Yandex, &self.api_base, "search")?;
            all_url
                .query_pairs_mut()
                .append_pair("text", query)
                .append_pair("type", "all")
                .append_pair("page", "0")
                .append_pair("pageSize", &limit.clamp(1, 50).to_string());
            if let Ok(all_resp) = self
                .client
                .get(all_url)
                .header("Authorization", Self::auth_header(token))
                .send()
                .await
            {
                if let Ok(all_parsed) =
                    decode_json::<YandexEnvelope<YandexSearchResult>>(ProviderId::Yandex, all_resp)
                        .await
                {
                    artists = all_parsed
                        .result
                        .artists
                        .map(|a| a.results.into_iter().map(Into::into).collect())
                        .unwrap_or_default();
                }
            }
        }

        Ok(artists)
    }

    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Yandex).await?;
        let token = require_access_token(ProviderId::Yandex, &creds)?;
        let url = join_url(
            ProviderId::Yandex,
            &self.api_base,
            &format!("tracks/{external_id}/download-info"),
        )?;

        let resp = self
            .client
            .get(url)
            .header("Authorization", Self::auth_header(token))
            .send()
            .await?;
        let info_list: YandexEnvelope<Vec<YandexDownloadInfo>> =
            decode_json(ProviderId::Yandex, resp).await?;

        let best = info_list
            .result
            .into_iter()
            .filter(|d| {
                d.direct_url
                    .as_deref()
                    .is_some_and(|u| !u.trim().is_empty())
                    || !d.download_info_url.trim().is_empty()
            })
            .max_by_key(|d| d.bitrate_in_kbps)
            .ok_or_else(|| ProviderError::StreamUnavailable {
                provider: ProviderId::Yandex,
                reason: "no download-info variants returned".to_owned(),
            })?;

        let stream_url =
            match best.direct_url {
                Some(url) if !url.trim().is_empty() => url,
                _ => {
                    let parsed_info_url = reqwest::Url::parse(best.download_info_url.trim())
                        .map_err(|err| ProviderError::InvalidResponse {
                            provider: ProviderId::Yandex,
                            details: format!("invalid download-info URL: {err}"),
                        })?;
                    let mut xml_req = self.client.get(parsed_info_url.clone());
                    let is_trusted_host = parsed_info_url.host_str().is_some_and(|h| {
                        h.ends_with(".yandex.net")
                            || h.ends_with(".yandex.ru")
                            || h == "127.0.0.1"
                            || h == "localhost"
                    });
                    if is_trusted_host {
                        xml_req = xml_req.header("Authorization", Self::auth_header(token));
                    }
                    let xml_resp = xml_req.send().await?;
                    let xml_body = ensure_success(ProviderId::Yandex, xml_resp)
                        .await?
                        .text()
                        .await
                        .map_err(|err| ProviderError::InvalidResponse {
                            provider: ProviderId::Yandex,
                            details: format!("failed to read download-info XML: {err}"),
                        })?;
                    build_yandex_signed_stream_url(&xml_body)?
                }
            };

        Ok(StreamPayload::DirectUrl {
            url: stream_url,
            format: best.codec,
            bitrate_kbps: best.bitrate_in_kbps,
            headers: HashMap::new(),
        })
    }

    async fn set_track_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Yandex).await?;
        let token = require_access_token(ProviderId::Yandex, &creds)?;
        let uid = creds
            .external_user_id
            .as_deref()
            .ok_or(ProviderError::AuthExpired {
                provider: ProviderId::Yandex,
            })?;
        let action = if liked { "add" } else { "remove" };
        let url = join_url(
            ProviderId::Yandex,
            &self.api_base,
            &format!("users/{uid}/likes/tracks/{action}"),
        )?;

        let resp = self
            .client
            .post(url)
            .header("Authorization", Self::auth_header(token))
            .form(&[("track-ids", external_id)])
            .send()
            .await?;
        ensure_success(ProviderId::Yandex, resp).await.map(|_| ())
    }

    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Yandex).await?;
        let token = require_access_token(ProviderId::Yandex, &creds)?;
        let uid = creds
            .external_user_id
            .as_deref()
            .ok_or(ProviderError::AuthExpired {
                provider: ProviderId::Yandex,
            })?;
        let action = if liked { "add" } else { "remove" };
        let url = join_url(
            ProviderId::Yandex,
            &self.api_base,
            &format!("users/{uid}/likes/artists/{action}"),
        )?;

        let resp = self
            .client
            .post(url)
            .header("Authorization", Self::auth_header(token))
            .form(&[("artist-ids", external_id)])
            .send()
            .await?;
        ensure_success(ProviderId::Yandex, resp).await.map(|_| ())
    }

    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
        let creds = require_credentials(self.secrets.as_ref(), ProviderId::Yandex).await?;
        let token = require_access_token(ProviderId::Yandex, &creds)?;
        let uid = creds
            .external_user_id
            .as_deref()
            .ok_or(ProviderError::AuthExpired {
                provider: ProviderId::Yandex,
            })?;

        let tracks_url = join_url(
            ProviderId::Yandex,
            &self.api_base,
            &format!("users/{uid}/likes/tracks"),
        )?;
        let tracks_resp = self
            .client
            .get(tracks_url)
            .header("Authorization", Self::auth_header(token))
            .send()
            .await?;
        let liked_tracks_env: YandexEnvelope<YandexLikedTracksResponse> =
            decode_json(ProviderId::Yandex, tracks_resp).await?;

        let artists_url = join_url(
            ProviderId::Yandex,
            &self.api_base,
            &format!("users/{uid}/likes/artists"),
        )?;
        let artists_resp = self
            .client
            .get(artists_url)
            .header("Authorization", Self::auth_header(token))
            .send()
            .await?;
        let liked_artists_env: YandexEnvelope<Vec<YandexArtist>> =
            decode_json(ProviderId::Yandex, artists_resp).await?;

        let raw_tracks = liked_tracks_env.result.library.tracks;
        let ids_missing_meta: Vec<String> = raw_tracks
            .iter()
            .filter(|t| t.title.as_deref().is_none_or(|s| s.trim().is_empty()))
            .map(|t| json_id_to_string(t.id.clone()))
            .collect();

        let mut liked_tracks: Vec<ExternalTrack> = raw_tracks
            .into_iter()
            .filter(|t| t.title.as_deref().is_some_and(|s| !s.trim().is_empty()))
            .map(|t| {
                let mut ext: ExternalTrack = t.into();
                ext.is_liked = true;
                ext
            })
            .collect();

        if !ids_missing_meta.is_empty() {
            let meta_url = join_url(ProviderId::Yandex, &self.api_base, "tracks")?;
            for chunk in ids_missing_meta.chunks(100) {
                let joined = chunk.join(",");
                let resp = self
                    .client
                    .post(meta_url.clone())
                    .header("Authorization", Self::auth_header(token))
                    .form(&[("track-ids", joined.as_str())])
                    .send()
                    .await?;
                let hydrated: YandexEnvelope<Vec<YandexTrack>> =
                    decode_json(ProviderId::Yandex, resp).await?;
                for item in hydrated.result {
                    let mut ext: ExternalTrack = item.into();
                    ext.is_liked = true;
                    if !ext.title.trim().is_empty() {
                        liked_tracks.push(ext);
                    }
                }
            }
        }

        Ok(UserLibrarySnapshot {
            liked_tracks,
            liked_artists: liked_artists_env
                .result
                .into_iter()
                .map(Into::into)
                .collect(),
        })
    }
}

#[derive(Debug, Deserialize)]
struct YandexEnvelope<T> {
    result: T,
}

#[derive(Debug, Deserialize)]
struct YandexAccountStatus {
    account: YandexAccount,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YandexAccount {
    uid: u64,
    login: Option<String>,
    display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct YandexSearchResult {
    tracks: Option<YandexPaged<YandexTrack>>,
    artists: Option<YandexPaged<YandexArtist>>,
}

#[derive(Debug, Deserialize)]
struct YandexPaged<T> {
    results: Vec<T>,
}

#[derive(Debug, Deserialize)]
struct YandexLikedTracksResponse {
    library: YandexLibraryInner,
}

#[derive(Debug, Deserialize)]
struct YandexLibraryInner {
    tracks: Vec<YandexTrack>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YandexTrack {
    id: serde_json::Value,
    title: Option<String>,
    duration_ms: Option<u64>,
    #[serde(default)]
    artists: Vec<YandexArtistRef>,
    cover_uri: Option<String>,
}

#[derive(Debug, Deserialize)]
struct YandexArtistRef {
    name: String,
}

#[derive(Debug, Deserialize)]
struct YandexArtistCover {
    uri: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YandexArtist {
    id: serde_json::Value,
    #[serde(default)]
    name: Option<String>,
    cover_uri: Option<String>,
    cover: Option<YandexArtistCover>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YandexDownloadInfo {
    codec: String,
    bitrate_in_kbps: u32,
    #[serde(default)]
    download_info_url: String,
    direct_url: Option<String>,
}

fn json_id_to_string(val: serde_json::Value) -> String {
    match val {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    }
}

fn format_yandex_cover_url(raw: Option<String>) -> Option<String> {
    let trimmed = raw?.trim().to_owned();
    if trimmed.is_empty() {
        return None;
    }
    let sized = trimmed.replace("%%", "400x400");
    if sized.starts_with("https://") || sized.starts_with("http://") {
        Some(sized)
    } else {
        Some(format!("https://{}", sized.trim_start_matches('/')))
    }
}

fn extract_xml_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml.get(start..)?.find(&close)? + start;
    let val = xml.get(start..end)?.trim();
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

fn build_yandex_signed_stream_url(xml: &str) -> Result<String, ProviderError> {
    let host = extract_xml_tag(xml, "host").ok_or_else(|| ProviderError::InvalidResponse {
        provider: ProviderId::Yandex,
        details: "download-info XML missing <host>".to_owned(),
    })?;
    let path = extract_xml_tag(xml, "path").ok_or_else(|| ProviderError::InvalidResponse {
        provider: ProviderId::Yandex,
        details: "download-info XML missing <path>".to_owned(),
    })?;
    let ts = extract_xml_tag(xml, "ts").ok_or_else(|| ProviderError::InvalidResponse {
        provider: ProviderId::Yandex,
        details: "download-info XML missing <ts>".to_owned(),
    })?;
    let s = extract_xml_tag(xml, "s").ok_or_else(|| ProviderError::InvalidResponse {
        provider: ProviderId::Yandex,
        details: "download-info XML missing <s>".to_owned(),
    })?;

    let clean_path = path.strip_prefix('/').unwrap_or(path);
    let sign_input = format!("XGRlBW9FXlekgbPrRHuSiA{clean_path}{s}");
    let digest = Md5::digest(sign_input.as_bytes());
    let sign_hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let formatted_path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    Ok(format!(
        "https://{host}/get-mp3/{sign_hex}/{ts}{formatted_path}"
    ))
}

impl From<YandexTrack> for ExternalTrack {
    fn from(item: YandexTrack) -> Self {
        let artist_names = item
            .artists
            .into_iter()
            .map(|a| a.name)
            .collect::<Vec<_>>()
            .join(", ");
        let cover_url = format_yandex_cover_url(item.cover_uri);
        Self {
            provider: ProviderId::Yandex,
            external_id: json_id_to_string(item.id),
            isrc: None,
            title: item.title.unwrap_or_default(),
            artist_names,
            duration_ms: item.duration_ms.unwrap_or(0),
            cover_url,
            stream_quality: Some("mp3_320".to_owned()),
            is_liked: false,
        }
    }
}

impl From<YandexArtist> for ExternalArtist {
    fn from(item: YandexArtist) -> Self {
        let raw_cover = item.cover_uri.or_else(|| item.cover.and_then(|c| c.uri));
        let avatar_url = format_yandex_cover_url(raw_cover);
        Self {
            provider: ProviderId::Yandex,
            external_id: json_id_to_string(item.id),
            name: item.name.unwrap_or_default(),
            avatar_url,
            sample_titles: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_yandex_download_info_xml_and_signs_url() {
        let xml = concat!(
            "<download-info>",
            "<host>s100vla.storage.yandex.net</host>",
            "<path>/rmusic/U2FsdGVk/track.mp3</path>",
            "<ts>0006123456</ts>",
            "<s >abc123</s>",
            "</download-info>",
        )
        .replace("<s >", "<s>");
        let url = build_yandex_signed_stream_url(&xml).expect("signed url");
        assert!(url.starts_with("https://s100vla.storage.yandex.net/get-mp3/"));
        assert!(url.ends_with("/0006123456/rmusic/U2FsdGVk/track.mp3"));
    }
}
