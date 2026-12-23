use crate::commands::IpcResponse;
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

    match state
        .runtime
        .status_snapshot(&state.db, manifest_url.as_deref())
    {
        Ok(snapshot) => IpcResponse::ok(snapshot),
        Err(err) => IpcResponse::err("RUNTIME_DB_FAILED", err.to_string(), None),
    }
}

#[tauri::command]
pub fn refresh_hardware_detection(
    state: State<'_, AppState>,
) -> IpcResponse<RuntimeStatusSnapshot> {
    state.runtime.refresh_hardware();
    get_runtime_status(state)
}

#[tauri::command]
pub fn dismiss_fallback_notice(state: State<'_, AppState>) -> IpcResponse<bool> {
    state.runtime.clear_fallback();
    IpcResponse::ok(true)
}
