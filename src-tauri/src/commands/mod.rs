use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use radio_core::crypto::SecretStore;
use radio_core::db::Database;
use radio_core::error::{CoreError, ProviderError};
use radio_core::models::{
    AccountDto, AuthPayload, CanonicalArtist, CanonicalTrack, ExternalArtist, PlaybackStatus,
    PlayerStateDto, PlaylistDto, PlaylistItemDto, ProviderDiagnosticReport, ProviderId,
    SearchResultDto, SyncQueueProgressEvent, TrackCandidateDto, TrackSourceInfo,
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

use crate::audio::HybridAudioSink;
use crate::auth_browser::start_browser_auth;
use crate::error::AppError;
use crate::os_media::OsMediaBridge;

/// Shared application state managed by Tauri.
pub struct AppState {
    pub db: Database,
    pub secrets: Arc<dyn SecretStore>,
    pub providers: ProviderRegistry,
    pub player: Mutex<PlayerController>,
    pub audio_sink: Arc<HybridAudioSink>,
    pub os_media: Arc<OsMediaBridge>,
    pub last_prebuffer_track: Mutex<Option<String>>,
}

/// Syncs OS media controls and broadcasts `player://state-changed` to the frontend.
pub fn emit_player_state(app: &tauri::AppHandle, os_media: &OsMediaBridge, dto: &PlayerStateDto) {
    os_media.sync_state(dto);
    let _ = app.emit("player://state-changed", dto);
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionExpiredPayload {
    provider: ProviderId,
    reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LibrarySyncFinishedPayload {
    succeeded: usize,
    failed: usize,
    expired: usize,
    error: Option<String>,
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0)
}

fn spawn_sync_queue_drain(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let app_state = app.state::<AppState>();
        for attempt in 0..8 {
            let batch_res =
                process_sync_queue_batch(&app_state.db, &app_state.providers, now_unix_secs())
                    .await;
            match batch_res {
                Ok(prog) => {
                    let _ = app.emit("sync://queue-updated", prog);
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
}

#[tauri::command]
pub async fn provider_get_preferred(
    state: tauri::State<'_, AppState>,
) -> Result<Option<ProviderId>, AppError> {
    state
        .db
        .get_preferred_provider()
        .await
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn provider_set_preferred(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    provider: Option<ProviderId>,
) -> Result<Option<ProviderId>, AppError> {
    state.db.set_preferred_provider(provider).await?;
    let mut guard = state.player.lock().await;
    guard.set_global_preferred_provider(provider);
    let dto = guard.state();
    emit_player_state(&app, &state.os_media, &dto);
    Ok(provider)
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
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    provider: ProviderId,
) -> Result<(), AppError> {
    disconnect_provider(&state.db, state.secrets.as_ref(), provider)
        .await
        .map_err(AppError::from)?;

    if state.db.get_preferred_provider().await.ok().flatten() == Some(provider) {
        let _ = state.db.set_preferred_provider(None).await;
        let mut guard = state.player.lock().await;
        guard.set_global_preferred_provider(None);
        let dto = guard.state();
        emit_player_state(&app, &state.os_media, &dto);
    }
    Ok(())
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
        let _ = app.emit(
            "library://sync-finished",
            LibrarySyncFinishedPayload {
                succeeded: 0,
                failed: 0,
                expired: 0,
                error: None,
            },
        );
        return Ok(());
    }

    tauri::async_runtime::spawn(async move {
        let app_state = app.state::<AppState>();
        let now_unix = now_unix_secs();
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        let mut expired = 0usize;
        let mut last_error: Option<String> = None;

        for target in targets {
            let res =
                sync_provider_library(&app_state.db, &app_state.providers, target, now_unix).await;
            match res {
                Ok(evt) => {
                    succeeded += 1;
                    let _ = app.emit("library://indexed", evt);
                }
                Err(CoreError::Provider(ProviderError::AuthExpired {
                    provider: expired_prov,
                })) => {
                    expired += 1;
                    let _ = app.emit(
                        "auth://session-expired",
                        SessionExpiredPayload {
                            provider: expired_prov,
                            reason: "Сессия истекла при синхронизации медиатеки".to_owned(),
                        },
                    );
                }
                Err(err) => {
                    failed += 1;
                    last_error = Some(format!("{target}: {err}"));
                    tracing::warn!(
                        provider = %target,
                        error = %err,
                        "library sync failed for provider"
                    );
                }
            }
        }

        let _ = app.emit(
            "library://sync-finished",
            LibrarySyncFinishedPayload {
                succeeded,
                failed,
                expired,
                error: last_error,
            },
        );
    });

    Ok(())
}

#[tauri::command]
pub async fn track_toggle_like(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    track_id: String,
    liked: bool,
) -> Result<CanonicalTrack, AppError> {
    let track = toggle_track_like_everywhere(&state.db, &state.providers, &track_id, liked)
        .await
        .map_err(AppError::from)?;

    if let Ok(prog) = state.db.sync_queue_progress().await {
        let _ = app.emit("sync://queue-updated", prog);
        if prog.pending > 0 {
            spawn_sync_queue_drain(app);
        }
    }

    Ok(track)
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
    spawn_sync_queue_drain(app);

    Ok(artist)
}

#[tauri::command]
pub async fn artist_link_source(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    artist_id: String,
    provider: ProviderId,
    external_id: String,
) -> Result<CanonicalArtist, AppError> {
    let artist = link_artist_source(
        &state.db,
        &state.providers,
        &artist_id,
        provider,
        &external_id,
    )
    .await
    .map_err(AppError::from)?;

    if let Ok(prog) = state.db.sync_queue_progress().await {
        let _ = app.emit("sync://queue-updated", prog);
        if prog.pending > 0 {
            spawn_sync_queue_drain(app);
        }
    }

    Ok(artist)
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
pub async fn player_play_queue(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    track_ids: Vec<String>,
    start_index: usize,
    preferred_provider: Option<ProviderId>,
) -> Result<PlayerStateDto, AppError> {
    if track_ids.is_empty() {
        return Err(AppError::new(
            "VALIDATION_ERROR",
            "track_ids cannot be empty",
            None,
        ));
    }
    let requested_id = track_ids.get(start_index).cloned();
    let tracks = state.db.get_tracks_by_ids(&track_ids).await?;
    if tracks.is_empty() {
        return Err(AppError::new(
            "NOT_FOUND",
            "requested tracks not found in library",
            None,
        ));
    }
    let resolved_start = requested_id
        .as_deref()
        .and_then(|target| tracks.iter().position(|t| t.id == target))
        .unwrap_or_else(|| start_index.min(tracks.len().saturating_sub(1)));

    let mut guard = state.player.lock().await;
    let res = guard
        .play_tracks(
            &*state.audio_sink,
            &state.providers,
            tracks,
            resolved_start,
            preferred_provider,
        )
        .await;
    *state.last_prebuffer_track.lock().await = None;
    let dto = match res {
        Ok(dto) => dto,
        Err(err) => {
            let fallback_state = guard.state();
            emit_player_state(&app, &state.os_media, &fallback_state);
            return Err(err.into());
        }
    };
    emit_player_state(&app, &state.os_media, &dto);
    Ok(dto)
}

#[tauri::command]
pub async fn player_play_tracks(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    tracks: Vec<CanonicalTrack>,
    start_index: usize,
    preferred_provider: Option<ProviderId>,
    per_track_preferences: Option<HashMap<String, ProviderId>>,
) -> Result<PlayerStateDto, AppError> {
    if tracks.is_empty() {
        return Err(AppError::new(
            "VALIDATION_ERROR",
            "tracks cannot be empty",
            None,
        ));
    }

    let mut guard = state.player.lock().await;
    let res = guard
        .play_tracks_with_preferences(
            &*state.audio_sink,
            &state.providers,
            tracks,
            start_index,
            preferred_provider,
            per_track_preferences.unwrap_or_default(),
        )
        .await;
    *state.last_prebuffer_track.lock().await = None;
    let dto = match res {
        Ok(dto) => dto,
        Err(err) => {
            let fallback_state = guard.state();
            emit_player_state(&app, &state.os_media, &fallback_state);
            return Err(err.into());
        }
    };
    emit_player_state(&app, &state.os_media, &dto);
    Ok(dto)
}

#[tauri::command]
pub async fn player_select_source(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    track_id: String,
    provider: ProviderId,
) -> Result<PlayerStateDto, AppError> {
    let mut guard = state.player.lock().await;
    let res = guard
        .select_source(&*state.audio_sink, &state.providers, &track_id, provider)
        .await;
    let dto = match res {
        Ok(dto) => dto,
        Err(err) => {
            let fallback_state = guard.state();
            emit_player_state(&app, &state.os_media, &fallback_state);
            return Err(err.into());
        }
    };
    emit_player_state(&app, &state.os_media, &dto);
    Ok(dto)
}

#[tauri::command]
pub async fn player_toggle_pause(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<PlayerStateDto, AppError> {
    let mut guard = state.player.lock().await;
    let res = guard
        .toggle_pause_or_restart(&*state.audio_sink, &state.providers)
        .await;
    let dto = match res {
        Ok(dto) => dto,
        Err(err) => {
            let fallback_state = guard.state();
            emit_player_state(&app, &state.os_media, &fallback_state);
            return Err(err.into());
        }
    };
    emit_player_state(&app, &state.os_media, &dto);
    Ok(dto)
}

#[tauri::command]
pub async fn player_next(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<PlayerStateDto, AppError> {
    let mut guard = state.player.lock().await;
    let res = guard.next(&*state.audio_sink, &state.providers).await;
    *state.last_prebuffer_track.lock().await = None;
    let dto = match res {
        Ok(dto) => dto,
        Err(err) => {
            let fallback_state = guard.state();
            emit_player_state(&app, &state.os_media, &fallback_state);
            return Err(err.into());
        }
    };
    emit_player_state(&app, &state.os_media, &dto);
    Ok(dto)
}

/// Spawns lock-free background pre-buffering for the next track at most once per active track ID.
pub async fn spawn_prebuffer_if_needed(
    app: &tauri::AppHandle,
    state: &AppState,
    current_track_id: String,
    next_track_id: String,
    candidates: Vec<TrackSourceInfo>,
) {
    {
        let mut last = state.last_prebuffer_track.lock().await;
        if last.as_deref() == Some(current_track_id.as_str()) {
            return;
        }
        *last = Some(current_track_id);
    }

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let app_state = app_handle.state::<AppState>();
        for src in candidates {
            let Some(adapter) = app_state.providers.get(src.provider) else {
                continue;
            };
            if let Ok(payload) = adapter.get_stream(&src.external_id).await {
                let mut guard = app_state.player.lock().await;
                guard.store_prebuffered(next_track_id, src.provider, payload);
                return;
            }
        }
    });
}

#[tauri::command]
pub async fn player_previous(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<PlayerStateDto, AppError> {
    let mut guard = state.player.lock().await;
    let res = guard.previous(&*state.audio_sink, &state.providers).await;
    *state.last_prebuffer_track.lock().await = None;
    let dto = match res {
        Ok(dto) => dto,
        Err(err) => {
            let fallback_state = guard.state();
            emit_player_state(&app, &state.os_media, &fallback_state);
            return Err(err.into());
        }
    };
    emit_player_state(&app, &state.os_media, &dto);
    Ok(dto)
}

#[tauri::command]
pub async fn player_seek(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    position_ms: u64,
) -> Result<PlayerStateDto, AppError> {
    let mut guard = state.player.lock().await;
    let dto = guard.seek(&*state.audio_sink, position_ms).await?;
    emit_player_state(&app, &state.os_media, &dto);
    Ok(dto)
}

#[tauri::command]
pub async fn player_set_volume(
    app: tauri::AppHandle,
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
    let dto = guard
        .set_volume_with_sink(&*state.audio_sink, volume)
        .await?;
    emit_player_state(&app, &state.os_media, &dto);
    Ok(dto)
}

#[tauri::command]
pub async fn player_report_progress(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    position_ms: u64,
    finished: bool,
) -> Result<PlayerStateDto, AppError> {
    let mut guard = state.player.lock().await;
    if finished && guard.state().status != PlaybackStatus::Stopped {
        let res = guard.next(&*state.audio_sink, &state.providers).await;
        *state.last_prebuffer_track.lock().await = None;
        let dto = match res {
            Ok(dto) => dto,
            Err(err) => {
                let fallback_state = guard.state();
                emit_player_state(&app, &state.os_media, &fallback_state);
                return Err(err.into());
            }
        };
        emit_player_state(&app, &state.os_media, &dto);
        return Ok(dto);
    }

    guard.update_position(position_ms);
    let prebuffer_plan = if guard.should_prebuffer() {
        guard
            .state()
            .current_track
            .map(|t| t.id)
            .zip(guard.next_prebuffer_plan())
    } else {
        None
    };
    let dto = guard.state();
    drop(guard);

    if let Some((current_track_id, (next_track_id, candidates))) = prebuffer_plan {
        spawn_prebuffer_if_needed(&app, &state, current_track_id, next_track_id, candidates).await;
    }
    state.os_media.sync_state(&dto);
    Ok(dto)
}

#[tauri::command]
pub async fn player_report_playback_error(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    provider: ProviderId,
    reason: String,
) -> Result<PlayerStateDto, AppError> {
    tracing::warn!(
        provider = %provider,
        reason = %reason,
        "frontend reported playback error; attempting fallback source"
    );
    let mut guard = state.player.lock().await;
    let res = guard
        .report_runtime_failure(&*state.audio_sink, &state.providers, provider)
        .await;
    *state.last_prebuffer_track.lock().await = None;
    let dto = match res {
        Ok(dto) => dto,
        Err(err) => {
            let fallback_state = guard.state();
            emit_player_state(&app, &state.os_media, &fallback_state);
            return Err(err.into());
        }
    };
    emit_player_state(&app, &state.os_media, &dto);
    Ok(dto)
}

#[tauri::command]
pub async fn player_get_audio_diagnostic(
    state: tauri::State<'_, AppState>,
) -> Result<Option<String>, AppError> {
    Ok(state.audio_sink.last_diagnostic().await)
}

#[tauri::command]
pub async fn player_get_yt_embed_base(
    state: tauri::State<'_, AppState>,
) -> Result<String, AppError> {
    Ok(state.audio_sink.yt_embed_base_url())
}
