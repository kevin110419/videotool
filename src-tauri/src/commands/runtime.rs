use crate::commands::IpcResponse;
use crate::config::update_config;
use crate::runtime::hardware::BackendKind;
use crate::runtime::RuntimeStatusSnapshot;
use crate::AppState;
use tauri::State;

pub const RUNTIME_FALLBACK_EVENT: &str = "runtime://fallback";

#[tauri::command]
pub fn get_runtime_status(state: State<'_, AppState>) -> IpcResponse<RuntimeStatusSnapshot> {
    let manifest_url = state
        .config
        .lock()
        .expect("config mutex poisoned")
        .config
        .runtime
        .manifest_url
        .clone();

    IpcResponse::ok(state.runtime.status_snapshot(manifest_url.as_deref()))
}

#[tauri::command]
pub fn refresh_hardware_detection(
    state: State<'_, AppState>,
) -> IpcResponse<RuntimeStatusSnapshot> {
    state.runtime.refresh_hardware();
    get_runtime_status(state)
}

/// 백엔드와 GPU 선택을 config.toml에 저장하고 다음 작업부터 적용한다. 값이 없으면 자동 선택이다.
#[tauri::command]
pub fn set_runtime_selection(
    backend: Option<BackendKind>,
    gpu: Option<String>,
    state: State<'_, AppState>,
) -> IpcResponse<RuntimeStatusSnapshot> {
    match update_config(&state.paths.config_file, |config| {
        config.runtime.backend = backend;
        config.runtime.gpu = gpu;
    }) {
        Ok(loaded) => {
            state.runtime.apply_selection(&loaded.config.runtime);
            *state.config.lock().expect("config mutex poisoned") = loaded;
            get_runtime_status(state)
        }
        Err(err) => IpcResponse::err(
            "CONFIG_SAVE_FAILED",
            "백엔드와 GPU 선택을 저장하지 못했습니다.",
            Some(err.to_string()),
        ),
    }
}

#[tauri::command]
pub fn dismiss_fallback_notice(state: State<'_, AppState>) -> IpcResponse<bool> {
    state.runtime.clear_fallback();
    IpcResponse::ok(true)
}
