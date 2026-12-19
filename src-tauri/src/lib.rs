pub mod commands;
pub mod config;
pub mod db;
pub mod jobs;
pub mod paths;
pub mod runtime;

use config::{load_or_init_config, ConfigLoadResult};
use db::Database;
use jobs::JobRunner;
use paths::AppPaths;
use runtime::RuntimeManager;
use std::sync::Mutex;

pub struct AppState {
    pub paths: AppPaths,
    pub db: Database,
    pub config: Mutex<ConfigLoadResult>,
    pub job_runner: JobRunner,
    pub runtime: RuntimeManager,
}

impl AppState {
    pub fn bootstrap(paths: AppPaths) -> Result<Self, Box<dyn std::error::Error>> {
        paths.ensure_dirs()?;
        let db = Database::initialize(&paths.db_file)?;
        let config_result = load_or_init_config(&paths.config_file)?;
        let job_runner = JobRunner::new(paths.cache_dir.clone());
        let runtime = RuntimeManager::initialize();

        Ok(Self {
            paths,
            db,
            config: Mutex::new(config_result),
            job_runner,
            runtime,
        })
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let paths = AppPaths::resolve_default().expect("failed to resolve OS app data directory");
    let state = AppState::bootstrap(paths).expect("failed to initialize videotool core state");

    tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            commands::get_app_bootstrap,
            commands::reload_config,
            commands::jobs::get_current_job,
            commands::jobs::cancel_current_job,
            commands::jobs::start_mock_job,
            commands::runtime::get_runtime_status,
            commands::runtime::refresh_hardware_detection,
            commands::runtime::prepare_runtime_asset,
            commands::runtime::check_backend_health,
            commands::runtime::dismiss_fallback_notice,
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
