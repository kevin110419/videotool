pub mod assets;
pub mod jobs;
pub mod media;
pub mod project;
pub mod runtime;
pub mod stt;
pub mod subtitle;
pub mod translate;
pub mod update;

use crate::config::{
    load_or_init_config, update_export_config, update_stt_config, update_translate_config, AppConfig,
};
use crate::AppState;
use serde::Serialize;
use serde_json::{Map, Value};
use tauri::State;

pub const APP_VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcResponse<T: Serialize> {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<IpcError>,
}

impl<T: Serialize> IpcResponse<T> {
    pub fn ok(data: T) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(code: impl Into<String>, message: impl Into<String>, details: Option<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(IpcError {
                code: code.into(),
                message: message.into(),
                details,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppBootstrap {
    pub app_version: String,
    pub data_dir: String,
    pub db_path: String,
    pub config_path: String,
    pub db_schema_version: i64,
    pub config: AppConfig,
    pub default_config: AppConfig,
    pub config_recovered: bool,
    pub config_recovery_notes: Vec<String>,
}

#[tauri::command]
pub fn get_app_bootstrap(state: State<'_, AppState>) -> IpcResponse<AppBootstrap> {
    let db_schema_version = match state.db.schema_version() {
        Ok(version) => version,
        Err(err) => {
            return IpcResponse::err(
                "DB_READ_FAILED",
                "데이터베이스 상태를 확인할 수 없습니다.",
                Some(err.to_string()),
            );
        }
    };

    let config_state = state.config.lock().expect("config mutex poisoned");
    IpcResponse::ok(AppBootstrap {
        app_version: APP_VERSION.to_string(),
        data_dir: state.paths.root.to_string_lossy().into_owned(),
        db_path: state.paths.db_file.to_string_lossy().into_owned(),
        config_path: state.paths.config_file.to_string_lossy().into_owned(),
        db_schema_version,
        config: config_state.config.clone(),
        default_config: AppConfig::default(),
        config_recovered: config_state.recovered,
        config_recovery_notes: config_state.recovery_notes.clone(),
    })
}

#[tauri::command]
pub fn reload_config(state: State<'_, AppState>) -> IpcResponse<AppBootstrap> {
    match load_or_init_config(&state.paths.config_file) {
        Ok(loaded) => {
            state.runtime.apply_selection(&loaded.config.runtime);
            let mut config_state = state.config.lock().expect("config mutex poisoned");
            *config_state = loaded;
        }
        Err(err) => {
            return IpcResponse::err(
                "CONFIG_RELOAD_FAILED",
                "내장 설정 파일을 다시 불러오지 못했습니다.",
                Some(err.to_string()),
            );
        }
    }

    get_app_bootstrap(state)
}

/// 설정 화면에서 바꾼 VAD·Whisper 항목을 config.toml에 저장한다. 다음 STT 실행부터 적용된다.
#[tauri::command]
pub fn save_stt_settings(
    vad: Map<String, Value>,
    whisper: Map<String, Value>,
    state: State<'_, AppState>,
) -> IpcResponse<AppBootstrap> {
    match update_stt_config(&state.paths.config_file, vad, whisper) {
        Ok(saved) => {
            *state.config.lock().expect("config mutex poisoned") = saved;
            get_app_bootstrap(state)
        }
        Err(err) => IpcResponse::err("CONFIG_SAVE_FAILED", err.to_string(), None),
    }
}

/// 번역 탭에서 바꾼 항목을 config.toml에 저장한다. 다음 번역 실행부터 적용된다.
#[tauri::command]
pub fn save_translate_settings(
    translate: Map<String, Value>,
    state: State<'_, AppState>,
) -> IpcResponse<AppBootstrap> {
    match update_translate_config(&state.paths.config_file, translate) {
        Ok(saved) => {
            *state.config.lock().expect("config mutex poisoned") = saved;
            get_app_bootstrap(state)
        }
        Err(err) => IpcResponse::err("CONFIG_SAVE_FAILED", err.to_string(), None),
    }
}

/// 영상 저장 설정 창에서 정한 항목을 config.toml에 저장한다.
#[tauri::command]
pub fn save_export_settings(
    export: Map<String, Value>,
    state: State<'_, AppState>,
) -> IpcResponse<AppBootstrap> {
    match update_export_config(&state.paths.config_file, export) {
        Ok(saved) => {
            *state.config.lock().expect("config mutex poisoned") = saved;
            get_app_bootstrap(state)
        }
        Err(err) => IpcResponse::err("CONFIG_SAVE_FAILED", err.to_string(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_response_serializes_ok_and_error_variants() {
        let ok_json = serde_json::to_value(IpcResponse::ok("ready")).expect("serialize ok");
        assert_eq!(ok_json["ok"], true);
        assert_eq!(ok_json["data"], "ready");
        assert!(ok_json.get("error").is_none());

        let err_json = serde_json::to_value(IpcResponse::<()>::err(
            "CONFIG_ERROR",
            "설정 오류",
            Some("details".to_string()),
        ))
        .expect("serialize err");
        assert_eq!(err_json["ok"], false);
        assert!(err_json.get("data").is_none());
        assert_eq!(err_json["error"]["code"], "CONFIG_ERROR");
        assert_eq!(err_json["error"]["message"], "설정 오류");
        assert_eq!(err_json["error"]["details"], "details");
    }
}
