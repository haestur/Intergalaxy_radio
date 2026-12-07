use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use radio_core::crypto::SecretStore;
use radio_core::db::Database;
use radio_core::error::{CoreError, ProviderError};
use radio_core::models::{
    AccountDto, AuthPayload, CanonicalArtist, CanonicalTrack, ExternalArtist, PlayerStateDto,
    PlaylistDto, PlaylistItemDto, ProviderDiagnosticReport, ProviderId, SearchResultDto,
    SyncQueueProgressEvent, TrackCandidateDto,
};
use radio_core::player::PlayerController;
use radio_core::providers::{
    connect_provider, diagnose_provider, disconnect_provider, list_accounts_decrypted,
    ProviderRegistry,
};
use radio_core::search::aggregated_search;
use radio_core::sync::{
    link_artist_source, list_sync_targets, process_sync_queue_batch, search_artist_candidates,
    sync_provider_library, toggle_artist_like_and_enqueue, toggle_track_like_everywhere,
};
use serde::Serialize;
use tauri::{Emitter, Manager};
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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionExpiredPayload {
    provider: ProviderId,
    reason: String,
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0)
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
    let safe_limit = limit.clamp(1, 50_000);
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
    let now_unix = now_unix_secs();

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
pub async fn provider_sync_library(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    provider: Option<ProviderId>,
) -> Result<(), AppError> {
    let targets = list_sync_targets(&state.db, provider)
        .await
        .map_err(AppError::from)?;
    if targets.is_empty() {
        return Ok(());
    }

    tauri::async_runtime::spawn(async move {
        let app_state = app.state::<AppState>();
        let now_unix = now_unix_secs();
        for target in targets {
            let res =
                sync_provider_library(&app_state.db, &app_state.providers, target, now_unix).await;
            match res {
                Ok(evt) => {
                    let _ = app.emit("library://indexed", evt);
                }
                Err(CoreError::Provider(ProviderError::AuthExpired { provider: expired })) => {
                    let _ = app.emit(
                        "auth://session-expired",
                        SessionExpiredPayload {
                            provider: expired,
                            reason: "Сессия истекла при синхронизации медиатеки".to_owned(),
                        },
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        provider = %target,
                        error = %err,
                        "library sync failed for provider"
                    );
                }
            }
        }
    });

    Ok(())
}

#[tauri::command]
pub async fn track_toggle_like(
    state: tauri::State<'_, AppState>,
    track_id: String,
    liked: bool,
) -> Result<CanonicalTrack, AppError> {
    toggle_track_like_everywhere(&state.db, &state.providers, &track_id, liked)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn artist_toggle_like(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    artist_id: String,
    liked: bool,
    sync_all_providers: bool,
) -> Result<CanonicalArtist, AppError> {
    let artist = toggle_artist_like_and_enqueue(
        &state.db,
        &artist_id,
        liked,
        sync_all_providers,
        now_unix_secs(),
    )
    .await
    .map_err(AppError::from)?;

    if let Ok(prog) = state.db.sync_queue_progress().await {
        let _ = app.emit("sync://queue-updated", prog);
    }

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let app_state = app_handle.state::<AppState>();
        for attempt in 0..8 {
            let batch_res =
                process_sync_queue_batch(&app_state.db, &app_state.providers, now_unix_secs())
                    .await;
            match batch_res {
                Ok(prog) => {
                    let _ = app_handle.emit("sync://queue-updated", prog);
                    if prog.pending == 0 || attempt == 7 {
                        break;
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "sync_queue batch failed");
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    });

    Ok(artist)
}

#[tauri::command]
pub async fn artist_link_source(
    state: tauri::State<'_, AppState>,
    artist_id: String,
    provider: ProviderId,
    external_id: String,
) -> Result<CanonicalArtist, AppError> {
    link_artist_source(
        &state.db,
        &state.providers,
        &artist_id,
        provider,
        &external_id,
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
pub async fn artist_search_candidates(
    state: tauri::State<'_, AppState>,
    provider: ProviderId,
    query: String,
) -> Result<Vec<ExternalArtist>, AppError> {
    search_artist_candidates(&state.providers, provider, &query)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn sync_queue_run(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<SyncQueueProgressEvent, AppError> {
    let prog = process_sync_queue_batch(&state.db, &state.providers, now_unix_secs())
        .await
        .map_err(AppError::from)?;
    let _ = app.emit("sync://queue-updated", prog);
    Ok(prog)
}

#[tauri::command]
pub async fn playlist_get_items(
    state: tauri::State<'_, AppState>,
    playlist_id: String,
) -> Result<Vec<PlaylistItemDto>, AppError> {
    state
        .db
        .list_playlist_items(&playlist_id)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn playlist_add_track(
    state: tauri::State<'_, AppState>,
    playlist_id: String,
    track: TrackCandidateDto,
    preferred_provider: ProviderId,
) -> Result<PlaylistItemDto, AppError> {
    state
        .db
        .add_track_to_playlist(&playlist_id, &track, preferred_provider, now_unix_secs())
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn playlist_remove_item(
    state: tauri::State<'_, AppState>,
    playlist_id: String,
    item_id: String,
) -> Result<(), AppError> {
    state
        .db
        .remove_playlist_item(&playlist_id, &item_id, now_unix_secs())
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn playlist_reorder_item(
    state: tauri::State<'_, AppState>,
    playlist_id: String,
    item_id: String,
    new_position: u32,
) -> Result<(), AppError> {
    state
        .db
        .reorder_playlist_item(&playlist_id, &item_id, new_position, now_unix_secs())
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn playlist_export_json(
    state: tauri::State<'_, AppState>,
    playlist_id: String,
) -> Result<String, AppError> {
    state
        .db
        .export_playlist_json(&playlist_id)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn playlist_import_json(
    state: tauri::State<'_, AppState>,
    raw_json: String,
) -> Result<PlaylistDto, AppError> {
    state
        .db
        .import_playlist_json(&raw_json, now_unix_secs())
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
