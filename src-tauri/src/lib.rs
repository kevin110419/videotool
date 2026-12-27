pub mod commands;
pub mod config;
pub mod db;
pub mod jobs;
pub mod media;
pub mod paths;
pub mod project;
pub mod runtime;
pub mod stt;
pub mod subtitle;
pub mod translate;

use commands::update::PendingUpdate;
use config::{load_or_init_config, ConfigLoadResult};
use db::Database;
use jobs::JobRunner;
use media::strip::StripGenerator;
use media::MediaRegistry;
use paths::AppPaths;
use project::AutosaveStore;
use runtime::RuntimeManager;
use std::fs::File;
use std::sync::Mutex;
use tauri::Manager;

pub struct AppState {
    pub paths: AppPaths,
    pub db: Database,
    pub config: Mutex<ConfigLoadResult>,
    pub job_runner: JobRunner,
    pub media_registry: MediaRegistry,
    pub strips: StripGenerator,
    pub runtime: RuntimeManager,
    pub autosave: AutosaveStore,
    pub pending_update: PendingUpdate,
    cache_lock: Option<File>,
}

impl AppState {
    pub fn bootstrap(paths: AppPaths) -> Result<Self, Box<dyn std::error::Error>> {
        paths.ensure_dirs()?;
        let cache_lock = paths.lock_and_clear_cache();
        let db = Database::initialize(&paths.db_file)?;
        let config_result = load_or_init_config(&paths.config_file)?;
        let job_runner = JobRunner::new(paths.cache_dir.clone());
        let media_registry = MediaRegistry::new();
        let strips = StripGenerator::new(paths.cache_dir.clone());
        let runtime = RuntimeManager::initialize();
        runtime.apply_selection(&config_result.config.runtime);
        let autosave = AutosaveStore::new(paths.autosave_dir.clone());

        Ok(Self {
            paths,
            db,
            config: Mutex::new(config_result),
            job_runner,
            media_registry,
            strips,
            runtime,
            autosave,
            pending_update: PendingUpdate::default(),
            cache_lock,
        })
    }

    /// 실행 중인 작업을 멈춘 뒤 미리보기 변환 파일, 썸네일·파형, 작업 임시 폴더를 비운다.
    pub fn shutdown(&self) {
        self.strips.shutdown();
        self.job_runner.shutdown();
        if let Some(lock) = &self.cache_lock {
            self.paths.clear_cache_if_unused(lock);
        }
    }

    /// 이 창 말고 실행 중인 앱 창이 있는지 확인한다.
    pub fn other_window_open(&self) -> bool {
        let Some(lock) = &self.cache_lock else {
            return false;
        };
        let _ = lock.unlock();
        let alone = lock.try_lock().is_ok();
        let _ = lock.unlock();
        let _ = lock.lock_shared();
        !alone
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let paths = AppPaths::resolve_default().expect("failed to resolve OS app data directory");
    let state = AppState::bootstrap(paths).expect("failed to initialize videotool core state");

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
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
            commands::jobs::set_download_paused,
            commands::save_stt_settings,
            commands::save_translate_settings,
            commands::save_export_settings,
            commands::media::check_ffmpeg_status,
            commands::media::ensure_ffmpeg_runtime,
            commands::media::load_media_files,
            commands::media::list_media_items,
            commands::media::remove_media_item,
            commands::media::probe_media_keyframes,
            commands::media::load_timeline_strip,
            commands::media::prepare_media_proxy,
            commands::media::check_export_compatibility,
            commands::media::start_export_job,
            commands::subtitle::import_subtitle_file,
            commands::subtitle::export_subtitle_file,
            commands::project::save_project,
            commands::project::open_project,
            commands::project::write_autosave,
            commands::project::discard_autosave,
            commands::project::list_autosaves,
            commands::project::recover_autosave,
            commands::project::delete_autosave,
            commands::runtime::get_runtime_status,
            commands::runtime::refresh_hardware_detection,
            commands::runtime::dismiss_fallback_notice,
            commands::runtime::set_runtime_selection,
            commands::assets::get_asset_overview,
            commands::assets::start_asset_install,
            commands::assets::delete_asset,
            commands::assets::delete_partial_downloads,
            commands::stt::start_stt_job,
            commands::translate::start_translate_job,
            commands::update::check_app_update,
            commands::update::start_update_download,
            commands::update::install_app_update,
            commands::update::set_update_check_on_startup,
        ])
        .build(tauri::generate_context!())
        .expect("error while building videotool application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                app.state::<AppState>().shutdown();
            }
        });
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
            .status_snapshot(None)
            .hardware
            .available_backends
            .contains(&runtime::hardware::BackendKind::Cpu));

        let config_state = state.config.lock().expect("config lock");
        assert!(!config_state.recovered);
    }

    #[test]
    fn bootstrap_clears_leftover_cache_only_when_no_other_window_is_open() {
        let temp = TempDir::new().expect("temp dir");
        let paths = AppPaths::from_root(temp.path().join("videotool"));
        let leftovers = [
            paths.cache_dir.join("proxies").join("proxy_old.mp4"),
            paths.cache_dir.join("strips").join("old.jpg"),
            paths.cache_dir.join("jobs").join("old-job").join("audio.wav"),
        ];
        let open_window = || AppState::bootstrap(paths.clone()).expect("bootstrap");
        let create_leftovers = || {
            for file in &leftovers {
                std::fs::create_dir_all(file.parent().expect("parent")).expect("create dir");
                std::fs::write(file, b"old").expect("write leftover");
            }
        };

        create_leftovers();
        let first = open_window();
        assert!(leftovers.iter().all(|file| !file.exists()));

        create_leftovers();
        let second = open_window();
        drop(first);
        let third = open_window();
        assert!(leftovers.iter().all(|file| file.exists()));

        drop((second, third));
        let _fourth = open_window();
        assert!(leftovers.iter().all(|file| !file.exists()));
    }

    #[test]
    fn other_window_open_is_true_only_while_another_window_runs() {
        let temp = TempDir::new().expect("temp dir");
        let paths = AppPaths::from_root(temp.path().join("videotool"));
        let first = AppState::bootstrap(paths.clone()).expect("bootstrap");
        assert!(!first.other_window_open());

        let second = AppState::bootstrap(paths).expect("bootstrap");
        assert!(first.other_window_open());
        // 확인한 뒤에도 자신의 잠금을 유지해야 다른 창이 이 창을 알 수 있다.
        assert!(second.other_window_open());

        drop(second);
        assert!(!first.other_window_open());
    }

    #[test]
    fn shutdown_deletes_previews_when_the_last_window_closes() {
        let temp = TempDir::new().expect("temp dir");
        let paths = AppPaths::from_root(temp.path().join("videotool"));
        let first = AppState::bootstrap(paths.clone()).expect("bootstrap");
        let second = AppState::bootstrap(paths.clone()).expect("bootstrap");

        let preview = paths.cache_dir.join("proxies").join("proxy_new.mp4");
        std::fs::create_dir_all(preview.parent().expect("parent")).expect("create dir");
        std::fs::write(&preview, b"preview").expect("write preview");
        // 종료 시점에 WebView가 아직 읽고 있어도 삭제되어야 한다.
        let _still_streaming = File::open(&preview).expect("open preview");

        first.shutdown();
        assert!(preview.exists());

        second.shutdown();
        assert!(!preview.exists());
    }
}
