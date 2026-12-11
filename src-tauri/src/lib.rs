#[cfg(target_os = "android")]
mod android_media;
mod audio;
mod auth_browser;
mod commands;
mod error;
mod os_media;
mod secrets;

use std::sync::Arc;
use std::time::Duration;

use radio_core::crypto::SecretStore;
use radio_core::db::Database;
use radio_core::models::PlaybackStatus;
use radio_core::player::{AudioSink, PlayerController};
use radio_core::providers::ProviderRegistry;
use tauri::Manager;
use tokio::sync::{mpsc, Mutex};
use tracing::warn;
use tracing_subscriber::EnvFilter;

use crate::audio::HybridAudioSink;
use crate::commands::{emit_player_state, spawn_prebuffer_if_needed, AppState};
use crate::os_media::{OsMediaAction, OsMediaBridge};
use crate::secrets::PlatformSecretStore;

/// Initializes tracing, SQLite storage, platform secret store, and starts Tauri.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();

    let builder = tauri::Builder::default()
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let db_path = data_dir.join("intergalactic_radio.db");

            let db = tauri::async_runtime::block_on(Database::connect(&db_path))
                .map_err(|err| Box::new(err) as Box<dyn std::error::Error>)?;
            let initial_pref = tauri::async_runtime::block_on(db.get_preferred_provider())
                .ok()
                .flatten();

            let secrets: Arc<dyn SecretStore> = Arc::new(PlatformSecretStore::new(&data_dir));
            let providers = ProviderRegistry::with_default_providers(Arc::clone(&secrets))
                .map_err(|err| Box::new(err) as Box<dyn std::error::Error>)?;

            let audio_sink = Arc::new(
                tauri::async_runtime::block_on(HybridAudioSink::new())
                    .map_err(|err| Box::new(err) as Box<dyn std::error::Error>)?,
            );

            let (media_tx, media_rx) = mpsc::unbounded_channel();
            let main_win = app.webview_windows().into_values().next();
            #[cfg(target_os = "android")]
            if let Some(ref win) = main_win {
                android_media::init_bridge(win);
            }
            let os_media = Arc::new(OsMediaBridge::new(main_win.as_ref(), media_tx.clone()));

            let mut controller = PlayerController::new();
            controller.set_global_preferred_provider(initial_pref);

            app.manage(AppState {
                db,
                secrets,
                providers,
                player: Mutex::new(controller),
                audio_sink,
                os_media,
                last_prebuffer_track: Mutex::new(None),
            });

            let handle_for_media = app.handle().clone();
            tauri::async_runtime::spawn(run_os_media_loop(handle_for_media, media_rx));

            let handle_for_ticker = app.handle().clone();
            tauri::async_runtime::spawn(run_playback_ticker(handle_for_ticker, media_tx));

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::provider_get_preferred,
            commands::provider_set_preferred,
            commands::provider_list_accounts,
            commands::provider_connect,
            commands::provider_start_browser_auth,
            commands::provider_disconnect,
            commands::provider_diagnose,
            commands::provider_sync_library,
            commands::library_search,
            commands::library_get_liked_tracks,
            commands::library_get_artists,
            commands::track_toggle_like,
            commands::artist_toggle_like,
            commands::artist_link_source,
            commands::artist_search_candidates,
            commands::sync_queue_run,
            commands::playlist_list,
            commands::playlist_create,
            commands::playlist_get_items,
            commands::playlist_add_track,
            commands::playlist_remove_item,
            commands::playlist_reorder_item,
            commands::playlist_export_json,
            commands::playlist_import_json,
            commands::player_get_state,
            commands::player_play_queue,
            commands::player_play_tracks,
            commands::player_select_source,
            commands::player_toggle_pause,
            commands::player_next,
            commands::player_previous,
            commands::player_seek,
            commands::player_set_volume,
            commands::player_report_progress,
            commands::player_report_playback_error,
            commands::player_get_audio_diagnostic,
            commands::player_get_yt_embed_base,
        ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        tracing::error!("tauri runtime failed: {err}");
    }
}

async fn run_os_media_loop(app: tauri::AppHandle, mut rx: mpsc::UnboundedReceiver<OsMediaAction>) {
    while let Some(action) = rx.recv().await {
        let state = app.state::<AppState>();
        let mut guard = state.player.lock().await;
        let current_status = guard.state().status;
        let res = match action {
            OsMediaAction::Play => match current_status {
                PlaybackStatus::Paused | PlaybackStatus::Stopped => {
                    guard
                        .toggle_pause_or_restart(&*state.audio_sink, &state.providers)
                        .await
                }
                PlaybackStatus::Playing | PlaybackStatus::Buffering => Ok(guard.state()),
            },
            OsMediaAction::Pause => {
                if matches!(
                    current_status,
                    PlaybackStatus::Playing | PlaybackStatus::Buffering
                ) {
                    guard.toggle_pause(&*state.audio_sink).await
                } else {
                    Ok(guard.state())
                }
            }
            OsMediaAction::Toggle => {
                guard
                    .toggle_pause_or_restart(&*state.audio_sink, &state.providers)
                    .await
            }
            OsMediaAction::Next => {
                *state.last_prebuffer_track.lock().await = None;
                guard.next(&*state.audio_sink, &state.providers).await
            }
            OsMediaAction::Previous => {
                *state.last_prebuffer_track.lock().await = None;
                guard.previous(&*state.audio_sink, &state.providers).await
            }
            OsMediaAction::SeekTo(ms) => guard.seek(&*state.audio_sink, ms).await,
            OsMediaAction::Stop => guard.stop(&*state.audio_sink).await,
        };
        match res {
            Ok(dto) => emit_player_state(&app, &state.os_media, &dto),
            Err(err) => warn!("OS media action failed: {err}"),
        }
    }
}

async fn run_playback_ticker(
    app: tauri::AppHandle,
    media_tx: mpsc::UnboundedSender<OsMediaAction>,
) {
    #[cfg(not(target_os = "android"))]
    let _ = media_tx;

    let mut interval = tokio::time::interval(Duration::from_millis(500));
    let mut last_emitted_pos: Option<u64> = None;

    loop {
        interval.tick().await;
        #[cfg(target_os = "android")]
        while let Some(action) = android_media::poll_action() {
            let _ = media_tx.send(action);
        }

        let state = app.state::<AppState>();

        #[cfg(target_os = "android")]
        if let Some(android_err) = android_media::consume_error() {
            warn!("Android MediaPlayer runtime error: {android_err}");
            let mut guard = state.player.lock().await;
            let active_provider = guard.state().active_provider;
            if let Some(failed_provider) = active_provider {
                last_emitted_pos = None;
                *state.last_prebuffer_track.lock().await = None;
                match guard
                    .report_runtime_failure(&*state.audio_sink, &state.providers, failed_provider)
                    .await
                {
                    Ok(dto) => emit_player_state(&app, &state.os_media, &dto),
                    Err(err) => {
                        warn!("Android runtime fallback failed: {err}");
                        let dto = guard.state();
                        emit_player_state(&app, &state.os_media, &dto);
                    }
                }
            }
            continue;
        }

        let Ok(mut guard) = state.player.try_lock() else {
            continue;
        };

        if state.audio_sink.is_finished().await {
            last_emitted_pos = None;
            *state.last_prebuffer_track.lock().await = None;
            match guard.next(&*state.audio_sink, &state.providers).await {
                Ok(dto) => emit_player_state(&app, &state.os_media, &dto),
                Err(err) => {
                    warn!("auto-advance after track end failed: {err}");
                    let dto = guard.state();
                    emit_player_state(&app, &state.os_media, &dto);
                }
            }
            continue;
        }

        if guard.state().status != PlaybackStatus::Playing {
            continue;
        }

        if let Some(pos) = state.audio_sink.position_ms().await {
            guard.update_position(pos);
            let prebuffer_plan = if guard.should_prebuffer() {
                guard
                    .state()
                    .current_track
                    .map(|t| t.id)
                    .zip(guard.next_prebuffer_plan())
            } else {
                None
            };
            let should_emit = match last_emitted_pos {
                None => true,
                Some(prev) => pos.abs_diff(prev) >= 900,
            };
            let dto_to_emit = if should_emit {
                last_emitted_pos = Some(pos);
                Some(guard.state())
            } else {
                None
            };
            drop(guard);

            if let Some((current_track_id, (next_track_id, candidates))) = prebuffer_plan {
                spawn_prebuffer_if_needed(
                    &app,
                    &state,
                    current_track_id,
                    next_track_id,
                    candidates,
                )
                .await;
            }
            if let Some(dto) = dto_to_emit {
                emit_player_state(&app, &state.os_media, &dto);
            }
        }
    }
}
