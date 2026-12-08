//! Browser-based and OAuth PKCE authentication helpers for desktop and mobile.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(not(desktop))]
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use radio_core::models::{AccountDto, AuthPayload, ProviderId};
use radio_core::providers::connect_provider;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::webview::PageLoadEvent;
#[cfg(not(desktop))]
use tauri::webview::PageLoadPayload;
use tauri::{Emitter, Manager};
#[cfg(desktop)]
use tauri::{WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::commands::AppState;
use crate::error::AppError;

const DEFAULT_YANDEX_CLIENT_ID: &str = "23cabbbdc6cd418abb4b39c32c41195d";

/// Event payload emitted on `auth://browser-completed` once browser login finishes.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAuthResult {
    pub provider: ProviderId,
    pub account: Option<AccountDto>,
    pub error: Option<String>,
}

#[cfg(not(desktop))]
struct MobileAuthSession {
    provider: ProviderId,
    dev_jwt: Option<String>,
    return_url: Url,
    completed: Arc<AtomicBool>,
}

#[cfg(not(desktop))]
static MOBILE_AUTH: OnceLock<StdMutex<Option<MobileAuthSession>>> = OnceLock::new();

#[cfg(not(desktop))]
fn mobile_auth_slot() -> &'static StdMutex<Option<MobileAuthSession>> {
    MOBILE_AUTH.get_or_init(|| StdMutex::new(None))
}

/// Global `on_page_load` hook used on mobile to capture OAuth redirects and session cookies.
#[cfg(not(desktop))]
pub fn handle_global_page_load(webview: &tauri::Webview, payload: &PageLoadPayload<'_>) {
    if payload.event() != PageLoadEvent::Finished {
        return;
    }
    let snapshot = {
        let Ok(guard) = mobile_auth_slot().lock() else {
            return;
        };
        guard.as_ref().map(|s| {
            (
                s.provider,
                s.dev_jwt.clone(),
                s.return_url.clone(),
                Arc::clone(&s.completed),
            )
        })
    };
    let Some((provider, dev_jwt, return_url, completed)) = snapshot else {
        return;
    };

    let url = payload.url().clone();
    if url.host_str() == return_url.host_str() && url.scheme() == return_url.scheme() {
        if !completed.swap(true, Ordering::SeqCst) {
            if let Ok(mut guard) = mobile_auth_slot().lock() {
                *guard = None;
            }
            let _ = webview.app_handle().emit(
                "auth://browser-completed",
                BrowserAuthResult {
                    provider,
                    account: None,
                    error: None,
                },
            );
        }
        return;
    }

    if provider == ProviderId::Yandex {
        if let Some(token) = extract_oauth_token_from_url(&url) {
            if !completed.swap(true, Ordering::SeqCst) {
                if let Ok(mut guard) = mobile_auth_slot().lock() {
                    *guard = None;
                }
                let app_handle = webview.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    complete_auth(
                        &app_handle,
                        provider,
                        AuthPayload::Token {
                            access_token: token,
                            refresh_token: None,
                        },
                    )
                    .await;
                    if let Some(win) = app_handle.get_webview_window("main") {
                        let _ = win.navigate(return_url);
                    }
                });
            }
            return;
        }
    }

    if completed.load(Ordering::SeqCst) {
        return;
    }
    let app_handle = webview.app_handle().clone();
    tauri::async_runtime::spawn(async move {
        let Some(main_win) = app_handle.get_webview_window("main") else {
            return;
        };
        let win_clone = main_win.clone();
        let maybe_payload = tokio::task::spawn_blocking(move || {
            extract_cookie_auth_for_provider(&win_clone, &url, provider, dev_jwt.as_deref())
        })
        .await
        .ok()
        .flatten();

        if let Some(auth_payload) = maybe_payload {
            if !completed.swap(true, Ordering::SeqCst) {
                if let Ok(mut guard) = mobile_auth_slot().lock() {
                    *guard = None;
                }
                complete_auth(&app_handle, provider, auth_payload).await;
                let _ = main_win.navigate(return_url);
            }
        }
    });
}

/// No-op global `on_page_load` hook on desktop (desktop uses dedicated incognito popups).
#[cfg(desktop)]
pub fn handle_global_page_load(
    _webview: &tauri::Webview,
    payload: &tauri::webview::PageLoadPayload<'_>,
) {
    let _ = payload.event();
}

/// Starts an interactive browser/WebView sign-in flow for the selected provider.
#[cfg(desktop)]
pub async fn start_browser_auth(
    app: tauri::AppHandle,
    provider: ProviderId,
    client_id: Option<String>,
    developer_jwt: Option<String>,
) -> Result<(), AppError> {
    let (clean_client_id, clean_dev_jwt) = normalize_auth_params(&client_id, &developer_jwt);

    if provider == ProviderId::Spotify {
        let cid = clean_client_id
            .ok_or_else(spotify_missing_client_id_err)?
            .to_owned();
        return start_spotify_pkce_auth(app, cid).await;
    }

    let parsed_url = build_login_url(provider, clean_client_id)?;
    let window_label = format!("auth-{}", provider.as_str());
    if let Some(existing) = app.get_webview_window(&window_label) {
        let _ = existing.close();
    }

    let completed = Arc::new(AtomicBool::new(false));
    let app_for_nav = app.clone();
    let label_for_nav = window_label.clone();
    let completed_for_nav = Arc::clone(&completed);

    let app_for_load = app.clone();
    let label_for_load = window_label.clone();
    let completed_for_load = Arc::clone(&completed);
    let dev_jwt_for_load = clean_dev_jwt.clone();

    let app_for_close = app.clone();
    let completed_for_close = Arc::clone(&completed);
    let app_for_poll = app.clone();
    let label_for_poll = window_label.clone();
    let completed_for_poll = Arc::clone(&completed);
    let dev_jwt_for_poll = clean_dev_jwt;

    let title = format!("Вход — {}", provider_title(provider));
    let auth_win = WebviewWindowBuilder::new(&app, &window_label, WebviewUrl::External(parsed_url))
        .title(title)
        .inner_size(520.0, 720.0)
        .incognito(true)
        .on_navigation(move |url| {
            if provider == ProviderId::Yandex {
                if let Some(token) = extract_oauth_token_from_url(url) {
                    if !completed_for_nav.swap(true, Ordering::SeqCst) {
                        let app_handle = app_for_nav.clone();
                        let label = label_for_nav.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Some(win) = app_handle.get_webview_window(&label) {
                                let _ = win.close();
                            }
                            complete_auth(
                                &app_handle,
                                provider,
                                AuthPayload::Token {
                                    access_token: token,
                                    refresh_token: None,
                                },
                            )
                            .await;
                        });
                    }
                    return false;
                }
            }
            true
        })
        .on_page_load(move |window, payload| {
            if payload.event() != PageLoadEvent::Finished {
                return;
            }
            let url = payload.url().clone();

            if provider == ProviderId::Yandex {
                if let Some(token) = extract_oauth_token_from_url(&url) {
                    if !completed_for_load.swap(true, Ordering::SeqCst) {
                        let app_handle = app_for_load.clone();
                        let label = label_for_load.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Some(win) = app_handle.get_webview_window(&label) {
                                let _ = win.close();
                            }
                            complete_auth(
                                &app_handle,
                                provider,
                                AuthPayload::Token {
                                    access_token: token,
                                    refresh_token: None,
                                },
                            )
                            .await;
                        });
                    }
                    return;
                }
            }

            if completed_for_load.load(Ordering::SeqCst) {
                return;
            }
            let app_handle = app_for_load.clone();
            let label = label_for_load.clone();
            let completed_flag = Arc::clone(&completed_for_load);
            let dev_jwt = dev_jwt_for_load.clone();
            tauri::async_runtime::spawn(async move {
                let win_clone = window.clone();
                let maybe_payload = tokio::task::spawn_blocking(move || {
                    extract_cookie_auth_for_provider(&win_clone, &url, provider, dev_jwt.as_deref())
                })
                .await
                .ok()
                .flatten();

                if let Some(auth_payload) = maybe_payload {
                    if !completed_flag.swap(true, Ordering::SeqCst) {
                        if let Some(win) = app_handle.get_webview_window(&label) {
                            let _ = win.close();
                        }
                        complete_auth(&app_handle, provider, auth_payload).await;
                    }
                }
            });
        })
        .build()
        .map_err(|err| {
            AppError::new(
                "WINDOW_ERROR",
                format!("не удалось открыть окно авторизации: {err}"),
                Some(provider),
            )
        })?;

    auth_win.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed)
            && !completed_for_close.swap(true, Ordering::SeqCst)
        {
            let _ = app_for_close.emit(
                "auth://browser-completed",
                BrowserAuthResult {
                    provider,
                    account: None,
                    error: None,
                },
            );
        }
    });

    if matches!(
        provider,
        ProviderId::Vk | ProviderId::Ytmusic | ProviderId::Soundcloud | ProviderId::Apple
    ) {
        tauri::async_runtime::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(900));
            for _ in 0..200 {
                interval.tick().await;
                if completed_for_poll.load(Ordering::SeqCst) {
                    break;
                }
                let Some(win) = app_for_poll.get_webview_window(&label_for_poll) else {
                    break;
                };
                let Ok(current_url) = win.url() else {
                    continue;
                };
                let dev_jwt_clone = dev_jwt_for_poll.clone();
                let win_for_check = win.clone();
                let maybe_payload = tokio::task::spawn_blocking(move || {
                    extract_cookie_auth_for_provider(
                        &win_for_check,
                        &current_url,
                        provider,
                        dev_jwt_clone.as_deref(),
                    )
                })
                .await
                .ok()
                .flatten();

                if let Some(auth_payload) = maybe_payload {
                    if !completed_for_poll.swap(true, Ordering::SeqCst) {
                        let _ = win.close();
                        complete_auth(&app_for_poll, provider, auth_payload).await;
                    }
                    break;
                }
            }
        });
    }

    Ok(())
}

/// Starts an interactive WebView sign-in flow on Android by navigating the main WebView.
#[cfg(not(desktop))]
pub async fn start_browser_auth(
    app: tauri::AppHandle,
    provider: ProviderId,
    client_id: Option<String>,
    developer_jwt: Option<String>,
) -> Result<(), AppError> {
    let (clean_client_id, clean_dev_jwt) = normalize_auth_params(&client_id, &developer_jwt);

    if provider == ProviderId::Spotify {
        let cid = clean_client_id
            .ok_or_else(spotify_missing_client_id_err)?
            .to_owned();
        return start_spotify_pkce_auth(app, cid).await;
    }

    let parsed_url = build_login_url(provider, clean_client_id)?;
    let main_win = app.get_webview_window("main").ok_or_else(|| {
        AppError::new(
            "WINDOW_ERROR",
            "главное окно приложения недоступно",
            Some(provider),
        )
    })?;
    let return_url = match main_win.url() {
        Ok(u) => u,
        Err(_) => Url::parse("http://tauri.localhost/")
            .map_err(|err| AppError::new("URL_ERROR", err.to_string(), Some(provider)))?,
    };
    let completed = Arc::new(AtomicBool::new(false));

    if let Ok(mut guard) = mobile_auth_slot().lock() {
        *guard = Some(MobileAuthSession {
            provider,
            dev_jwt: clean_dev_jwt.clone(),
            return_url: return_url.clone(),
            completed: Arc::clone(&completed),
        });
    }

    main_win.navigate(parsed_url).map_err(|err| {
        if let Ok(mut guard) = mobile_auth_slot().lock() {
            *guard = None;
        }
        AppError::new(
            "WINDOW_ERROR",
            format!("не удалось открыть страницу авторизации: {err}"),
            Some(provider),
        )
    })?;

    if matches!(
        provider,
        ProviderId::Vk | ProviderId::Ytmusic | ProviderId::Soundcloud | ProviderId::Apple
    ) {
        let app_for_poll = app.clone();
        tauri::async_runtime::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(900));
            for _ in 0..200 {
                interval.tick().await;
                if completed.load(Ordering::SeqCst) {
                    break;
                }
                let Some(win) = app_for_poll.get_webview_window("main") else {
                    break;
                };
                let Ok(current_url) = win.url() else {
                    continue;
                };
                if current_url.host_str() == return_url.host_str() {
                    continue;
                }
                let dev_jwt_clone = clean_dev_jwt.clone();
                let win_for_check = win.clone();
                let maybe_payload = tokio::task::spawn_blocking(move || {
                    extract_cookie_auth_for_provider(
                        &win_for_check,
                        &current_url,
                        provider,
                        dev_jwt_clone.as_deref(),
                    )
                })
                .await
                .ok()
                .flatten();

                if let Some(auth_payload) = maybe_payload {
                    if !completed.swap(true, Ordering::SeqCst) {
                        if let Ok(mut guard) = mobile_auth_slot().lock() {
                            *guard = None;
                        }
                        complete_auth(&app_for_poll, provider, auth_payload).await;
                        let _ = win.navigate(return_url);
                    }
                    break;
                }
            }
        });
    }

    Ok(())
}

fn normalize_auth_params<'a>(
    client_id: &'a Option<String>,
    developer_jwt: &'a Option<String>,
) -> (Option<&'a str>, Option<String>) {
    let clean_client_id = client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let clean_dev_jwt = developer_jwt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    (clean_client_id, clean_dev_jwt)
}

fn spotify_missing_client_id_err() -> AppError {
    AppError::new(
        "VALIDATION_ERROR",
        "Для Spotify OAuth PKCE укажите Client ID вашего приложения Spotify Developer",
        Some(ProviderId::Spotify),
    )
}

fn build_login_url(provider: ProviderId, clean_client_id: Option<&str>) -> Result<Url, AppError> {
    let login_url = match provider {
        ProviderId::Yandex => {
            let cid = clean_client_id.unwrap_or(DEFAULT_YANDEX_CLIENT_ID);
            format!(
                "https://oauth.yandex.ru/authorize?response_type=token&client_id={cid}&force_confirm=yes"
            )
        }
        ProviderId::Vk => "https://vk.com/music".to_owned(),
        ProviderId::Ytmusic => "https://music.youtube.com".to_owned(),
        ProviderId::Soundcloud => "https://soundcloud.com/signin".to_owned(),
        ProviderId::Apple => "https://music.apple.com".to_owned(),
        ProviderId::Spotify => "https://accounts.spotify.com/authorize".to_owned(),
    };
    Url::parse(&login_url).map_err(|err| {
        AppError::new(
            "VALIDATION_ERROR",
            format!("некорректный URL авторизации: {err}"),
            Some(provider),
        )
    })
}

async fn start_spotify_pkce_auth(app: tauri::AppHandle, client_id: String) -> Result<(), AppError> {
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|err| {
        AppError::new(
            "NETWORK_ERROR",
            format!("не удалось запустить локальный OAuth сервер: {err}"),
            Some(ProviderId::Spotify),
        )
    })?;
    let port = listener
        .local_addr()
        .map_err(|err| AppError::new("NETWORK_ERROR", err.to_string(), Some(ProviderId::Spotify)))?
        .port();

    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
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

    #[cfg(desktop)]
    let return_url: Option<Url> = {
        let window_label = "auth-spotify".to_owned();
        if let Some(existing) = app.get_webview_window(&window_label) {
            let _ = existing.close();
        }
        WebviewWindowBuilder::new(&app, &window_label, WebviewUrl::External(auth_url))
            .title("Вход — Spotify")
            .inner_size(520.0, 720.0)
            .incognito(true)
            .build()
            .map_err(|err| {
                AppError::new(
                    "WINDOW_ERROR",
                    format!("не удалось открыть окно Spotify OAuth: {err}"),
                    Some(ProviderId::Spotify),
                )
            })?;
        None
    };

    #[cfg(not(desktop))]
    let return_url: Option<Url> = {
        let main_win = app.get_webview_window("main").ok_or_else(|| {
            AppError::new(
                "WINDOW_ERROR",
                "главное окно приложения недоступно",
                Some(ProviderId::Spotify),
            )
        })?;
        let ret = main_win.url().ok();
        main_win.navigate(auth_url).map_err(|err| {
            AppError::new(
                "WINDOW_ERROR",
                format!("не удалось открыть страницу Spotify OAuth: {err}"),
                Some(ProviderId::Spotify),
            )
        })?;
        ret
    };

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

                let response_html = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body style='background:#0D0F14;color:#F1F5F9;font-family:sans-serif;padding:40px'><h2>Авторизация завершена</h2><p>Можно вернуться в «Межгалактическое радио».</p></body></html>";
                let _ = stream.write_all(response_html.as_bytes()).await;

                if let Ok(parsed) = Url::parse(&format!("http://127.0.0.1{target_path}")) {
                    let mut code_opt = None;
                    let mut got_state = None;
                    for (k, v) in parsed.query_pairs() {
                        if k == "code" {
                            code_opt = Some(v.into_owned());
                        } else if k == "state" {
                            got_state = Some(v.into_owned());
                        }
                    }
                    if got_state.as_deref() == Some(state_token.as_str()) {
                        code_opt.ok_or_else(|| "Spotify не вернул код авторизации".to_owned())
                    } else {
                        Err("Несовпадение OAuth state".to_owned())
                    }
                } else {
                    Err("Некорректный callback от Spotify".to_owned())
                }
            }
            Ok(Err(err)) => Err(format!("Ошибка локального callback-сервера: {err}")),
            Err(_) => Err("Время ожидания входа Spotify истекло".to_owned()),
        };

        #[cfg(desktop)]
        if let Some(win) = app_handle.get_webview_window("auth-spotify") {
            let _ = win.close();
        }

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

        if let Some(ret) = return_url {
            if let Some(win) = app_handle.get_webview_window("main") {
                let _ = win.navigate(ret);
            }
        }
    });

    Ok(())
}

async fn complete_auth(app: &tauri::AppHandle, provider: ProviderId, payload: AuthPayload) {
    let state = app.state::<AppState>();
    let outcome = connect_provider(
        &state.db,
        state.secrets.as_ref(),
        &state.providers,
        provider,
        payload,
    )
    .await;

    let event_payload = match outcome {
        Ok(account) => BrowserAuthResult {
            provider,
            account: Some(account),
            error: None,
        },
        Err(err) => BrowserAuthResult {
            provider,
            account: None,
            error: Some(err.to_string()),
        },
    };
    let _ = app.emit("auth://browser-completed", event_payload);
}

fn extract_oauth_token_from_url(url: &Url) -> Option<String> {
    if let Some(frag) = url.fragment() {
        for (k, v) in url::form_urlencoded::parse(frag.as_bytes()) {
            if k == "access_token" && !v.trim().is_empty() {
                return Some(v.into_owned());
            }
        }
    }
    for (k, v) in url.query_pairs() {
        if k == "access_token" && !v.trim().is_empty() {
            return Some(v.into_owned());
        }
    }
    None
}

#[cfg(desktop)]
fn fetch_cookies_for_url(window: &tauri::WebviewWindow, url: &Url) -> Vec<(String, String)> {
    window
        .cookies_for_url(url.clone())
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.name().to_owned(), c.value().to_owned()))
        .collect()
}

#[cfg(target_os = "android")]
fn fetch_cookies_for_url(window: &tauri::WebviewWindow, url: &Url) -> Vec<(String, String)> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<String>(1);
    let url_str = url.as_str().to_owned();
    let res = window.with_webview(move |webview| {
        webview.jni_handle().exec(move |env, _context, _wv| {
            let _ = env.exception_clear();
            let cookie_str = (|| -> Option<String> {
                let cls = env.find_class("android/webkit/CookieManager").ok()?;
                let mgr = env
                    .call_static_method(cls, "getInstance", "()Landroid/webkit/CookieManager;", &[])
                    .ok()?
                    .l()
                    .ok()?;
                let j_url = env.new_string(&url_str).ok()?;
                let j_val = env
                    .call_method(
                        &mgr,
                        "getCookie",
                        "(Ljava/lang/String;)Ljava/lang/String;",
                        &[jni::objects::JValue::Object(&j_url)],
                    )
                    .ok()?
                    .l()
                    .ok()?;
                if j_val.is_null() {
                    return None;
                }
                let jstr = jni::objects::JString::from(j_val);
                env.get_string(&jstr).ok().map(Into::into)
            })();
            let _ = env.exception_clear();
            let _ = tx.send(cookie_str.unwrap_or_default());
        });
    });
    if res.is_err() {
        return Vec::new();
    }
    let raw = rx
        .recv_timeout(Duration::from_millis(800))
        .unwrap_or_default();
    raw.split(';')
        .filter_map(|part| {
            let (name, val) = part.trim().split_once('=')?;
            let clean_name = name.trim();
            let clean_val = val.trim();
            if clean_name.is_empty() || clean_val.is_empty() {
                None
            } else {
                Some((clean_name.to_owned(), clean_val.to_owned()))
            }
        })
        .collect()
}

#[cfg(all(not(desktop), not(target_os = "android")))]
fn fetch_cookies_for_url(_window: &tauri::WebviewWindow, _url: &Url) -> Vec<(String, String)> {
    Vec::new()
}

fn extract_cookie_token(
    window: &tauri::WebviewWindow,
    url: &Url,
    cookie_name: &str,
) -> Option<String> {
    fetch_cookies_for_url(window, url)
        .into_iter()
        .find(|(name, val)| name == cookie_name && !val.trim().is_empty())
        .map(|(_, val)| val)
}

fn extract_cookie_auth_for_provider(
    window: &tauri::WebviewWindow,
    url: &Url,
    provider: ProviderId,
    dev_jwt: Option<&str>,
) -> Option<AuthPayload> {
    match provider {
        ProviderId::Ytmusic => {
            if url.host_str() == Some("music.youtube.com") {
                extract_ytmusic_headers(window)
            } else {
                None
            }
        }
        ProviderId::Vk => {
            let on_vk_host = url.host_str().is_some_and(|h| {
                matches!(
                    h,
                    "vk.com" | "m.vk.com" | "music.vk.com" | "vk.ru" | "m.vk.ru" | "music.vk.ru"
                )
            });
            if on_vk_host && !url.path().contains("login") {
                extract_vk_headers(window, url)
            } else {
                None
            }
        }
        ProviderId::Soundcloud => {
            if url
                .host_str()
                .is_some_and(|h| h.ends_with("soundcloud.com"))
            {
                extract_cookie_token(window, url, "oauth_token").map(|tok| AuthPayload::Token {
                    access_token: tok,
                    refresh_token: None,
                })
            } else {
                None
            }
        }
        ProviderId::Apple => {
            if url.host_str().is_some_and(|h| h.ends_with("apple.com")) {
                extract_cookie_token(window, url, "media-user-token").map(|tok| {
                    AuthPayload::Token {
                        access_token: tok,
                        refresh_token: dev_jwt.map(str::to_owned),
                    }
                })
            } else {
                None
            }
        }
        ProviderId::Yandex | ProviderId::Spotify => None,
    }
}

fn build_cookie_header(pairs: impl IntoIterator<Item = (String, String)>) -> Option<String> {
    let cookie_header = pairs
        .into_iter()
        .filter_map(|(name, value)| {
            let clean_name = name.trim();
            let clean_val = sanitize_header_value(&value);
            if clean_name.is_empty() || clean_val.is_empty() {
                None
            } else {
                Some(format!("{clean_name}={clean_val}"))
            }
        })
        .collect::<Vec<_>>()
        .join("; ");

    if cookie_header.is_empty() {
        None
    } else {
        Some(cookie_header)
    }
}

fn extract_ytmusic_headers(window: &tauri::WebviewWindow) -> Option<AuthPayload> {
    let mut seen = HashSet::new();
    let mut cookies = Vec::new();
    for base in ["https://music.youtube.com", "https://www.youtube.com"] {
        let Ok(ytm_url) = Url::parse(base) else {
            continue;
        };
        for (name, value) in fetch_cookies_for_url(window, &ytm_url) {
            if seen.insert(name.clone()) {
                cookies.push((name, value));
            }
        }
    }

    let has_sapisid = cookies.iter().any(|(name, value)| {
        (name == "SAPISID" || name == "__Secure-3PAPISID") && !value.trim().is_empty()
    });
    let has_sid = cookies.iter().any(|(name, value)| {
        (name == "SID" || name == "__Secure-3PSID") && !value.trim().is_empty()
    });
    if !has_sapisid || !has_sid {
        return None;
    }

    let cookie_header = build_cookie_header(cookies)?;
    let headers = HashMap::from([
        ("Cookie".to_owned(), cookie_header),
        ("X-Goog-AuthUser".to_owned(), "0".to_owned()),
    ]);

    Some(AuthPayload::SessionHeaders { headers })
}

fn extract_vk_headers(window: &tauri::WebviewWindow, current_url: &Url) -> Option<AuthPayload> {
    let mut has_main_session = false;
    for base in [
        current_url.as_str(),
        "https://vk.com",
        "https://m.vk.com",
        "https://vk.ru",
        "https://m.vk.ru",
    ] {
        let Ok(vk_url) = Url::parse(base) else {
            continue;
        };
        let cookies = fetch_cookies_for_url(window, &vk_url);
        if cookies.iter().any(|(name, val)| {
            (name == "remixsid" || name == "remixdsid") && !val.trim().is_empty()
        }) {
            has_main_session = true;
            break;
        }
    }
    if !has_main_session {
        return None;
    }

    let prefer_ru = current_url.host_str().is_some_and(|h| h.ends_with(".ru"));
    let origins: [&str; 9] = if prefer_ru {
        [
            current_url.as_str(),
            "https://vk.ru",
            "https://m.vk.ru",
            "https://login.vk.ru",
            "https://id.vk.ru",
            "https://vk.com",
            "https://m.vk.com",
            "https://login.vk.com",
            "https://id.vk.com",
        ]
    } else {
        [
            current_url.as_str(),
            "https://vk.com",
            "https://m.vk.com",
            "https://login.vk.com",
            "https://id.vk.com",
            "https://vk.ru",
            "https://m.vk.ru",
            "https://login.vk.ru",
            "https://id.vk.ru",
        ]
    };

    let mut seen_names = HashSet::new();
    let mut pairs = Vec::new();
    for base in origins {
        let Ok(vk_url) = Url::parse(base) else {
            continue;
        };
        for (name, val) in fetch_cookies_for_url(window, &vk_url) {
            if seen_names.insert(name.clone()) {
                pairs.push((name, val));
            }
        }
    }

    build_cookie_header(pairs).map(|cookie_header| {
        let headers = HashMap::from([("Cookie".to_owned(), cookie_header)]);
        AuthPayload::SessionHeaders { headers }
    })
}

fn sanitize_header_value(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !c.is_control() && c != '\r' && c != '\n')
        .collect::<String>()
        .trim()
        .to_owned()
}

fn generate_random_urlsafe(byte_len: usize) -> Result<String, String> {
    let mut bytes = vec![0u8; byte_len];
    getrandom::getrandom(&mut bytes).map_err(|err| format!("RNG error: {err}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

#[cfg(desktop)]
fn provider_title(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Yandex => "Яндекс Музыка",
        ProviderId::Vk => "VK Музыка",
        ProviderId::Ytmusic => "YouTube Music",
        ProviderId::Spotify => "Spotify",
        ProviderId::Soundcloud => "SoundCloud",
        ProviderId::Apple => "Apple Music",
    }
}
