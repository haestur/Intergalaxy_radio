//! System-browser authentication and OAuth 2.0 PKCE loopback receiver.
//!
//! Opens the device's default system browser (never an embedded WebView) for all
//! streaming provider sign-in flows. For Spotify OAuth PKCE, binds a fixed loopback
//! callback port (`http://127.0.0.1:43821/callback`) so the Redirect URI matches the
//! Spotify Developer Dashboard deterministically.

use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use radio_core::models::{AccountDto, AuthPayload, ProviderId};
use radio_core::providers::connect_provider;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{Emitter, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::commands::AppState;
use crate::error::AppError;

const DEFAULT_YANDEX_CLIENT_ID: &str = "23cabbbdc6cd418abb4b39c32c41195d";

/// Fixed loopback port for Spotify OAuth 2.0 PKCE Redirect URI (`http://127.0.0.1:43821/callback`).
pub const SPOTIFY_PKCE_PORT: u16 = 43821;

/// Event payload emitted on `auth://browser-completed` once external browser login finishes.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAuthResult {
    pub provider: ProviderId,
    pub account: Option<AccountDto>,
    pub error: Option<String>,
}

/// Opens `url` in the device's default system browser (Desktop OS or Android `ACTION_VIEW`).
pub fn open_in_system_browser(url: &str) -> Result<(), AppError> {
    let parsed = Url::parse(url).map_err(|err| {
        AppError::new(
            "VALIDATION_ERROR",
            format!("некорректный URL для открытия в браузере: {err}"),
            None,
        )
    })?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err(AppError::new(
            "VALIDATION_ERROR",
            "разрешено открывать только http/https ссылки",
            None,
        ));
    }

    #[cfg(target_os = "android")]
    {
        if crate::android_media::open_external_url(parsed.as_str()) {
            return Ok(());
        }
        return Err(AppError::new(
            "BROWSER_ERROR",
            "не удалось открыть основной браузер Android",
            None,
        ));
    }

    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", parsed.as_str()])
            .spawn()
            .map_err(|err| {
                AppError::new(
                    "BROWSER_ERROR",
                    format!("не удалось открыть браузер Windows: {err}"),
                    None,
                )
            })?;
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(parsed.as_str())
            .spawn()
            .map_err(|err| {
                AppError::new(
                    "BROWSER_ERROR",
                    format!("не удалось открыть браузер macOS: {err}"),
                    None,
                )
            })?;
        return Ok(());
    }

    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    {
        std::process::Command::new("xdg-open")
            .arg(parsed.as_str())
            .spawn()
            .map_err(|err| {
                AppError::new(
                    "BROWSER_ERROR",
                    format!("не удалось открыть системный браузер (xdg-open): {err}"),
                    None,
                )
            })?;
        Ok(())
    }
}

/// Starts sign-in by launching the user's primary system browser.
///
/// - For **Spotify**: starts a fixed-port OAuth 2.0 PKCE callback listener on
///   `http://127.0.0.1:43821/callback` and opens Spotify authorization in the system browser.
/// - For **Yandex / VK / YouTube Music / SoundCloud / Apple Music**: opens the official
///   sign-in page in the device's default system browser so the user can authenticate
///   natively (without embedded WebView restrictions) and paste the token/URL/cookies.
pub async fn start_browser_auth(
    app: tauri::AppHandle,
    provider: ProviderId,
    client_id: Option<String>,
    _developer_jwt: Option<String>,
) -> Result<(), AppError> {
    let clean_client_id = client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if provider == ProviderId::Spotify {
        let cid = clean_client_id.ok_or_else(|| {
            AppError::new(
                "VALIDATION_ERROR",
                "Для Spotify OAuth PKCE укажите Client ID из Spotify Developer Dashboard (Redirect URI: http://127.0.0.1:43821/callback)",
                Some(ProviderId::Spotify),
            )
        })?;
        return start_spotify_pkce_auth(app, cid).await;
    }

    let login_url = build_login_url(provider, clean_client_id.as_deref())?;
    open_in_system_browser(login_url.as_str()).map_err(|mut err| {
        err.provider = Some(provider);
        err
    })?;

    Ok(())
}

fn build_login_url(provider: ProviderId, clean_client_id: Option<&str>) -> Result<Url, AppError> {
    match provider {
        ProviderId::Yandex => {
            let cid = clean_client_id.unwrap_or(DEFAULT_YANDEX_CLIENT_ID);
            let mut url = Url::parse("https://oauth.yandex.ru/authorize").map_err(|err| {
                AppError::new("VALIDATION_ERROR", err.to_string(), Some(provider))
            })?;
            url.query_pairs_mut()
                .append_pair("response_type", "token")
                .append_pair("client_id", cid)
                .append_pair("force_confirm", "yes");
            Ok(url)
        }
        ProviderId::Vk => Url::parse("https://m.vk.com/audio")
            .map_err(|err| AppError::new("VALIDATION_ERROR", err.to_string(), Some(provider))),
        ProviderId::Ytmusic => Url::parse("https://music.youtube.com")
            .map_err(|err| AppError::new("VALIDATION_ERROR", err.to_string(), Some(provider))),
        ProviderId::Soundcloud => Url::parse("https://soundcloud.com/signin")
            .map_err(|err| AppError::new("VALIDATION_ERROR", err.to_string(), Some(provider))),
        ProviderId::Apple => Url::parse("https://music.apple.com")
            .map_err(|err| AppError::new("VALIDATION_ERROR", err.to_string(), Some(provider))),
        ProviderId::Spotify => Url::parse("https://accounts.spotify.com/authorize")
            .map_err(|err| AppError::new("VALIDATION_ERROR", err.to_string(), Some(provider))),
    }
}

async fn start_spotify_pkce_auth(app: tauri::AppHandle, client_id: String) -> Result<(), AppError> {
    let bind_addr = format!("127.0.0.1:{SPOTIFY_PKCE_PORT}");
    let listener = TcpListener::bind(&bind_addr).await.map_err(|err| {
        AppError::new(
            "NETWORK_ERROR",
            format!(
                "не удалось занять локальный порт {SPOTIFY_PKCE_PORT} для Spotify OAuth callback: {err}"
            ),
            Some(ProviderId::Spotify),
        )
    })?;

    let redirect_uri = format!("http://127.0.0.1:{SPOTIFY_PKCE_PORT}/callback");
    let code_verifier = generate_random_urlsafe(48)
        .map_err(|err| AppError::new("CRYPTO_ERROR", err, Some(ProviderId::Spotify)))?;
    let state_token = generate_random_urlsafe(24)
        .map_err(|err| AppError::new("CRYPTO_ERROR", err, Some(ProviderId::Spotify)))?;
    let challenge_hash = Sha256::digest(code_verifier.as_bytes());
    let code_challenge = URL_SAFE_NO_PAD.encode(challenge_hash);

    let mut auth_url = Url::parse("https://accounts.spotify.com/authorize").map_err(|err| {
        AppError::new(
            "VALIDATION_ERROR",
            err.to_string(),
            Some(ProviderId::Spotify),
        )
    })?;
    auth_url
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &client_id)
        .append_pair(
            "scope",
            "user-read-private user-library-read user-library-modify user-follow-read user-follow-modify streaming",
        )
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("state", &state_token)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &code_challenge);

    open_in_system_browser(auth_url.as_str()).map_err(|mut err| {
        err.provider = Some(ProviderId::Spotify);
        err
    })?;

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let accept_res = tokio::time::timeout(Duration::from_secs(180), listener.accept()).await;
        let result = match accept_res {
            Ok(Ok((mut stream, _))) => {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let first_line = req_str.lines().next().unwrap_or("");
                let target_path = first_line.split_whitespace().nth(1).unwrap_or("");

                let response_html = concat!(
                    "HTTP/1.1 200 OK\r\n",
                    "Content-Type: text/html; charset=utf-8\r\n",
                    "Connection: close\r\n\r\n",
                    "<!doctype html><html lang='ru'><body style='background:#0B1120;color:#F1F5F9;",
                    "font-family:Inter,system-ui,sans-serif;display:flex;align-items:center;",
                    "justify-content:center;min-height:100vh;margin:0'>",
                    "<div style='background:rgba(17,24,39,0.8);border:1px solid rgba(125,211,252,0.35);",
                    "border-radius:24px;padding:32px 36px;max-width:420px;text-align:center'>",
                    "<h2 style='margin:0 0 12px;color:#7DD3FC'>Авторизация завершена</h2>",
                    "<p style='margin:0;color:#CBD5E1'>Закройте эту вкладку и вернитесь в ",
                    "«Межгалактическое радио».</p></div></body></html>"
                );
                let _ = stream.write_all(response_html.as_bytes()).await;

                if let Ok(parsed) = Url::parse(&format!("http://127.0.0.1{target_path}")) {
                    let mut code_opt = None;
                    let mut got_state = None;
                    let mut oauth_err = None;
                    for (k, v) in parsed.query_pairs() {
                        if k == "code" {
                            code_opt = Some(v.into_owned());
                        } else if k == "state" {
                            got_state = Some(v.into_owned());
                        } else if k == "error" {
                            oauth_err = Some(v.into_owned());
                        }
                    }
                    if let Some(err_code) = oauth_err {
                        Err(format!("Spotify отклонил вход: {err_code}"))
                    } else if got_state.as_deref() == Some(state_token.as_str()) {
                        code_opt.ok_or_else(|| "Spotify не вернул код авторизации".to_owned())
                    } else {
                        Err("Несовпадение OAuth state".to_owned())
                    }
                } else {
                    Err("Некорректный callback от Spotify".to_owned())
                }
            }
            Ok(Err(err)) => Err(format!("Ошибка локального callback-сервера: {err}")),
            Err(_) => Err("Время ожидания входа Spotify истекло (3 мин)".to_owned()),
        };

        match result {
            Ok(code) => {
                complete_auth(
                    &app_handle,
                    ProviderId::Spotify,
                    AuthPayload::OAuthCode {
                        code,
                        code_verifier: Some(code_verifier),
                        redirect_uri: Some(redirect_uri),
                        client_id: Some(client_id),
                    },
                )
                .await;
            }
            Err(err_msg) => {
                let _ = app_handle.emit(
                    "auth://browser-completed",
                    BrowserAuthResult {
                        provider: ProviderId::Spotify,
                        account: None,
                        error: Some(err_msg),
                    },
                );
            }
        }
    });

    Ok(())
}

async fn complete_auth(app: &tauri::AppHandle, provider: ProviderId, payload: AuthPayload) {
    let state = app.state::<AppState>();
    let res = connect_provider(
        &state.db,
        state.secrets.as_ref(),
        &state.providers,
        provider,
        payload,
    )
    .await;

    let event = match res {
        Ok(account) => BrowserAuthResult {
            provider,
            account: Some(account),
            error: None,
        },
        Err(err) => BrowserAuthResult {
            provider,
            account: None,
            error: Some(AppError::from(err).message),
        },
    };
    let _ = app.emit("auth://browser-completed", event);
}

fn generate_random_urlsafe(num_bytes: usize) -> Result<String, String> {
    let mut bytes = vec![0u8; num_bytes];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("rng error: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
