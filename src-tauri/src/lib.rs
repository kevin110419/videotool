pub mod commands;
pub mod config;
pub mod db;
pub mod jobs;
pub mod media;
pub mod paths;
pub mod runtime;
pub mod stt;
pub mod subtitle;
pub mod translate;

use config::{load_or_init_config, ConfigLoadResult};
use db::Database;
use jobs::JobRunner;
use media::MediaRegistry;
use paths::AppPaths;
use runtime::RuntimeManager;
use std::sync::Mutex;
use tauri::Manager;

pub struct AppState {
    pub paths: AppPaths,
    pub db: Database,
    pub config: Mutex<ConfigLoadResult>,
    pub job_runner: JobRunner,
    pub media_registry: MediaRegistry,
    pub runtime: RuntimeManager,
}

impl AppState {
    pub fn bootstrap(paths: AppPaths) -> Result<Self, Box<dyn std::error::Error>> {
        paths.ensure_dirs()?;
        let db = Database::initialize(&paths.db_file)?;
        let config_result = load_or_init_config(&paths.config_file)?;
        let job_runner = JobRunner::new(paths.cache_dir.clone());
        let media_registry = MediaRegistry::new();
        let runtime = RuntimeManager::initialize();

        Ok(Self {
            paths,
            db,
            config: Mutex::new(config_result),
            job_runner,
            media_registry,
            runtime,
        })
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let paths = AppPaths::resolve_default().expect("failed to resolve OS app data directory");
    let state = AppState::bootstrap(paths).expect("failed to initialize videotool core state");

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .register_asynchronous_uri_scheme_protocol(
            media::protocol::MEDIA_PROTOCOL_NAME,
            |ctx, request, responder| {
                let registry = ctx.app_handle().state::<AppState>().media_registry.clone();
                let method = request.method().clone();
                let uri_path = request.uri().path().to_string();
                let range_header = request
                    .headers()
                    .get(tauri::http::header::RANGE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);

                tauri::async_runtime::spawn_blocking(move || {
                    let response = media::protocol::serve_media_request(
                        &registry,
                        &method,
                        &uri_path,
                        range_header.as_deref(),
                    );
                    responder.respond(response);
                });
            },
        )
        .invoke_handler(tauri::generate_handler![
            commands::get_app_bootstrap,
            commands::reload_config,
            commands::jobs::get_current_job,
            commands::jobs::cancel_current_job,
            commands::jobs::start_mock_job,
            commands::media::check_ffmpeg_status,
            commands::media::ensure_ffmpeg_runtime,
            commands::media::load_media_files,
            commands::media::list_media_items,
            commands::media::remove_media_item,
            commands::media::probe_media_keyframes,
            commands::media::prepare_media_proxy,
            commands::media::check_export_compatibility,
            commands::media::start_export_job,
            commands::subtitle::import_subtitle_file,
            commands::subtitle::export_subtitle_file,
            commands::runtime::get_runtime_status,
            commands::runtime::refresh_hardware_detection,
            commands::runtime::prepare_runtime_asset,
            commands::runtime::check_backend_health,
            commands::runtime::dismiss_fallback_notice,
            commands::stt::start_stt_job,
            commands::translate::start_translate_job,
        ])
        .run(tauri::generate_context!())
        .expect("error while running videotool application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn app_state_bootstrap_initializes_dirs_db_and_config() {
        let temp = TempDir::new().expect("temp dir");
        let paths = AppPaths::from_root(temp.path().join("videotool"));
        let state = AppState::bootstrap(paths).expect("bootstrap");

        assert!(state.paths.db_file.is_file());
        assert!(state.paths.config_file.is_file());
        assert_eq!(state.db.schema_version().expect("schema version"), 2);
        assert!(state
            .runtime
            .hardware_report()
            .available_backends
            .contains(&runtime::hardware::BackendKind::Cpu));

        let config_state = state.config.lock().expect("config lock");
        assert!(!config_state.recovered);
    }
}
