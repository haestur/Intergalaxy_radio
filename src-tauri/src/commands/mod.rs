use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use radio_core::crypto::SecretStore;
use radio_core::db::Database;
use radio_core::models::{
    AccountDto, AuthPayload, CanonicalArtist, CanonicalTrack, PlayerStateDto, PlaylistDto,
    ProviderDiagnosticReport, ProviderId, SearchResultDto,
};
use radio_core::player::PlayerController;
use radio_core::providers::{
    connect_provider, diagnose_provider, disconnect_provider, list_accounts_decrypted,
    ProviderRegistry,
};
use radio_core::search::aggregated_search;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::auth_browser::start_browser_auth;
use crate::error::AppError;

/// Shared application state managed by Tauri.
pub struct AppState {
    pub db: Database,
    pub secrets: Arc<dyn SecretStore>,
    pub providers: ProviderRegistry,
    pub player: Mutex<PlayerController>,
}

#[tauri::command]
pub async fn provider_list_accounts(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<AccountDto>, AppError> {
    list_accounts_decrypted(&state.db, state.secrets.as_ref())
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn provider_connect(
    state: tauri::State<'_, AppState>,
    provider: ProviderId,
    credentials: AuthPayload,
) -> Result<AccountDto, AppError> {
    connect_provider(
        &state.db,
        state.secrets.as_ref(),
        &state.providers,
        provider,
        credentials,
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
pub async fn provider_start_browser_auth(
    app: tauri::AppHandle,
    provider: ProviderId,
    client_id: Option<String>,
    developer_jwt: Option<String>,
) -> Result<(), AppError> {
    start_browser_auth(app, provider, client_id, developer_jwt).await
}

#[tauri::command]
pub async fn provider_disconnect(
    state: tauri::State<'_, AppState>,
    provider: ProviderId,
) -> Result<(), AppError> {
    disconnect_provider(&state.db, state.secrets.as_ref(), provider)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn provider_diagnose(
    state: tauri::State<'_, AppState>,
    provider: ProviderId,
) -> Result<ProviderDiagnosticReport, AppError> {
    diagnose_provider(state.secrets.as_ref(), &state.providers, provider)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn library_search(
    state: tauri::State<'_, AppState>,
    query: String,
    include_online: bool,
) -> Result<SearchResultDto, AppError> {
    aggregated_search(&state.db, &state.providers, &query, include_online)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn library_get_liked_tracks(
    state: tauri::State<'_, AppState>,
    limit: u32,
    offset: u32,
) -> Result<Vec<CanonicalTrack>, AppError> {
    let safe_limit = limit.clamp(1, 500);
    state
        .db
        .get_liked_tracks(safe_limit, offset)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn library_get_artists(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<CanonicalArtist>, AppError> {
    state.db.list_artists().await.map_err(AppError::from)
}

#[tauri::command]
pub async fn playlist_list(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<PlaylistDto>, AppError> {
    state.db.list_playlists().await.map_err(AppError::from)
}

#[tauri::command]
pub async fn playlist_create(
    state: tauri::State<'_, AppState>,
    title: String,
    description: Option<String>,
) -> Result<PlaylistDto, AppError> {
    let clean_title = title.trim();
    if clean_title.is_empty() {
        return Err(AppError::new(
            "VALIDATION_ERROR",
            "playlist title must not be empty",
            None,
        ));
    }

    let id = Uuid::new_v4().to_string();
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0);

    let clean_desc = description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    state
        .db
        .create_playlist(&id, clean_title, clean_desc, now_unix)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn player_get_state(
    state: tauri::State<'_, AppState>,
) -> Result<PlayerStateDto, AppError> {
    let guard = state.player.lock().await;
    Ok(guard.state())
}

#[tauri::command]
pub async fn player_set_volume(
    state: tauri::State<'_, AppState>,
    volume: f32,
) -> Result<PlayerStateDto, AppError> {
    if !volume.is_finite() {
        return Err(AppError::new(
            "VALIDATION_ERROR",
            "volume must be a finite number",
            None,
        ));
    }

    let mut guard = state.player.lock().await;
    Ok(guard.set_volume(volume))
}
