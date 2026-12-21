use crate::commands::IpcResponse;
use crate::jobs::{JobError, JobEventSink, JobKind, JobSnapshot};
use crate::runtime::downloader::{
    ensure_asset_installed, lookup_offline_installed_asset,
};
use crate::runtime::fallback::{
    evaluate_backend_health, BackendFailureKind, BackendHealthReport,
};
use crate::runtime::hardware::BackendKind;
use crate::runtime::inventory::InstalledAsset;
use crate::runtime::manifest::{resolve_manifest_source, RuntimeComponent};
use crate::runtime::{RuntimeError, RuntimeStatusSnapshot};
use crate::AppState;
use serde::Serialize;
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, State};

pub const RUNTIME_FALLBACK_EVENT: &str = "runtime://fallback";

struct RuntimeJobEventSink {
    app: AppHandle,
    channel: Channel<JobSnapshot>,
}

impl JobEventSink for RuntimeJobEventSink {
    fn emit(&self, snapshot: JobSnapshot) {
        let _ = self.channel.send(snapshot.clone());
        let _ = self
            .app
            .emit(crate::commands::jobs::JOB_PROGRESS_EVENT, snapshot);
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareAssetResponse {
    pub already_installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_asset: Option<InstalledAsset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<JobSnapshot>,
}

fn map_runtime_error<T: Serialize>(err: RuntimeError) -> IpcResponse<T> {
    let code = match &err {
        RuntimeError::ManifestParse(_) => "RUNTIME_MANIFEST_PARSE_FAILED",
        RuntimeError::ManifestInvalid(_) => "RUNTIME_MANIFEST_INVALID",
        RuntimeError::ManifestLoad(_) => "RUNTIME_MANIFEST_LOAD_FAILED",
        RuntimeError::AssetNotFound { .. } => "RUNTIME_ASSET_NOT_FOUND",
        RuntimeError::Network(_) => "RUNTIME_DOWNLOAD_FAILED",
        RuntimeError::ChecksumMismatch { .. } => "RUNTIME_CHECKSUM_MISMATCH",
        RuntimeError::Archive(_) => "RUNTIME_ARCHIVE_FAILED",
        RuntimeError::UnsafeArchivePath(_) => "RUNTIME_UNSAFE_PATH",
        RuntimeError::Io { .. } => "RUNTIME_IO_FAILED",
        RuntimeError::Db(_) => "RUNTIME_DB_FAILED",
        RuntimeError::Job(JobError::AlreadyRunning { .. }) => "JOB_ALREADY_RUNNING",
        RuntimeError::Job(JobError::AiInferenceBusy) => "AI_INFERENCE_BUSY",
        RuntimeError::Job(_) => "JOB_EXECUTION_FAILED",
        RuntimeError::Cancelled => "JOB_CANCELLED",
        RuntimeError::BackendFailed { .. } => "RUNTIME_BACKEND_FAILED",
    };
    IpcResponse::err(code, err.to_string(), None)
}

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
        Err(err) => map_runtime_error(err),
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
pub async fn prepare_runtime_asset(
    state: State<'_, AppState>,
    app: AppHandle,
    on_event: Channel<JobSnapshot>,
    component: RuntimeComponent,
    backend: Option<BackendKind>,
    manifest_override: Option<String>,
) -> Result<IpcResponse<PrepareAssetResponse>, ()> {
    let target_backend = if component.is_backend_specific() {
        Some(backend.unwrap_or_else(|| state.runtime.active_backend()))
    } else {
        None
    };

    // 이미 로컬에 설치되어 디스크 검증을 통과한 자산은 네트워크 요청·작업 실행 없이 오프라인으로 즉시 반환한다.
    match lookup_offline_installed_asset(&state.db, component, target_backend) {
        Ok(Some(installed)) => {
            return Ok(IpcResponse::ok(PrepareAssetResponse {
                already_installed: true,
                installed_asset: Some(installed),
                job: None,
            }));
        }
        Ok(None) => {}
        Err(err) => return Ok(map_runtime_error(err)),
    }

    let config_manifest_url = state
        .config
        .lock()
        .expect("config mutex poisoned")
        .config
        .runtime
        .manifest_url
        .clone();
    let manifest_source =
        resolve_manifest_source(manifest_override.as_deref(), config_manifest_url.as_deref());

    let paths = state.paths.clone();
    let db = state.db.clone();
    let sink: Arc<dyn JobEventSink> = Arc::new(RuntimeJobEventSink {
        app,
        channel: on_event,
    });
    let job_name = match target_backend {
        Some(b) => format!("런타임 준비 ({}, {})", component.as_str(), b.as_str()),
        None => format!("모델 준비 ({})", component.as_str()),
    };

    let job_result = state
        .job_runner
        .start_job(job_name, JobKind::General, sink, move |ctx| {
            Box::pin(async move {
                match ensure_asset_installed(
                    &paths,
                    &db,
                    &manifest_source,
                    component,
                    target_backend,
                    &ctx,
                )
                .await
                {
                    Ok(_) => Ok(()),
                    Err(RuntimeError::Cancelled) => Err(JobError::Cancelled),
                    Err(err) => Err(JobError::Execution(err.to_string())),
                }
            })
        });

    Ok(match job_result {
        Ok(handle) => IpcResponse::ok(PrepareAssetResponse {
            already_installed: false,
            installed_asset: None,
            job: Some(handle.initial_snapshot),
        }),
        Err(err) => map_runtime_error(RuntimeError::Job(err)),
    })
}

#[tauri::command]
pub fn check_backend_health(
    state: State<'_, AppState>,
    app: AppHandle,
    backend: Option<BackendKind>,
    simulate_failure: Option<BackendFailureKind>,
) -> IpcResponse<BackendHealthReport> {
    let hardware = state.runtime.hardware_report();
    let requested = backend.unwrap_or_else(|| state.runtime.active_backend());

    match evaluate_backend_health(&hardware, requested, simulate_failure) {
        Ok(report) => {
            if let Some(event) = report.fallback_event.clone() {
                state.runtime.record_fallback(event.clone());
                let _ = app.emit(RUNTIME_FALLBACK_EVENT, event);
            }
            IpcResponse::ok(report)
        }
        Err(err) => map_runtime_error(err),
    }
}

#[tauri::command]
pub fn dismiss_fallback_notice(state: State<'_, AppState>) -> IpcResponse<bool> {
    state.runtime.clear_fallback();
    IpcResponse::ok(true)
}
