mod auth_browser;
mod commands;
mod error;
mod os_media;
mod secrets;

use std::sync::Arc;

use radio_core::crypto::SecretStore;
use radio_core::db::Database;
use radio_core::player::PlayerController;
use radio_core::providers::ProviderRegistry;
use tauri::Manager;
use tokio::sync::Mutex;
use tracing_subscriber::EnvFilter;

use crate::commands::AppState;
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

            let secrets: Arc<dyn SecretStore> = Arc::new(PlatformSecretStore::new(&data_dir));
            let providers = ProviderRegistry::with_default_providers(Arc::clone(&secrets))
                .map_err(|err| Box::new(err) as Box<dyn std::error::Error>)?;

            app.manage(AppState {
                db,
                secrets,
                providers,
                player: Mutex::new(PlayerController::new()),
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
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
            commands::player_set_volume,
        ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        tracing::error!("error while running tauri application: {err}");
    }
}
