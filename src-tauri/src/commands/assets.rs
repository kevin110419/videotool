use crate::commands::jobs::{map_job_error, TauriJobEventSink};
use crate::commands::IpcResponse;
use crate::jobs::{JobError, JobKind, JobSnapshot, JobStatus, NoopEventSink};
use crate::media::downloader::{download_and_install_ffmpeg_with_job, FfmpegDownloadSource};
use crate::paths::AppPaths;
use crate::runtime::assets::{self, asset_overview, AssetOverview, FFMPEG_ASSET_ID};
use crate::runtime::downloader::install_asset;
use crate::runtime::manifest::{resolve_manifest_source, ManifestSource};
use crate::runtime::RuntimeError;
use crate::AppState;
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};

fn manifest_source(state: &AppState) -> ManifestSource {
    let config = state.config.lock().expect("config mutex poisoned");
    resolve_manifest_source(None, config.config.runtime.manifest_url.as_deref())
}

#[tauri::command]
pub async fn get_asset_overview(
    state: State<'_, AppState>,
) -> Result<IpcResponse<AssetOverview>, ()> {
    let source = manifest_source(&state);
    let hardware = state.runtime.hardware();
    Ok(
        match asset_overview(&state.paths, &state.db, &source, &hardware).await {
            Ok(overview) => IpcResponse::ok(overview),
            Err(err) => IpcResponse::err("ASSET_LIST_FAILED", err.to_string(), None),
        },
    )
}

/// 자산을 내려받아 설치한다. 이미 설치되어 있으면 카탈로그의 버전으로 교체한다.
#[tauri::command]
pub async fn start_asset_install(
    state: State<'_, AppState>,
    app: AppHandle,
    on_event: Channel<JobSnapshot>,
    asset_id: String,
) -> Result<IpcResponse<JobSnapshot>, ()> {
    let source = manifest_source(&state);
    let paths = state.paths.clone();
    let db = state.db.clone();
    let sink = Arc::new(TauriJobEventSink {
        app,
        channel: on_event,
    });

    let result = state.job_runner.start_job(
        format!("다운로드 및 설치 ({asset_id})"),
        JobKind::General,
        sink,
        move |ctx| {
            Box::pin(async move {
                if asset_id == FFMPEG_ASSET_ID {
                    let source = FfmpegDownloadSource::default_for_current_platform()
                        .map_err(JobError::Execution)?;
                    download_and_install_ffmpeg_with_job(&ctx, &paths, &source).await?;
                    return Ok(());
                }
                install_asset(&paths, &db, &source, &asset_id, &ctx)
                    .await
                    .map(|_| ())
                    .map_err(|err| match err {
                        RuntimeError::Cancelled => JobError::Cancelled,
                        other => JobError::Execution(other.to_string()),
                    })
            })
        },
    );
    Ok(match result {
        Ok(handle) => IpcResponse::ok(handle.initial_snapshot),
        Err(err) => map_job_error(err),
    })
}

#[tauri::command]
pub async fn delete_asset(
    state: State<'_, AppState>,
    asset_id: String,
) -> Result<IpcResponse<AssetOverview>, ()> {
    let db = state.db.clone();
    delete_exclusively(state, move |paths| {
        assets::delete_asset(paths, &db, &asset_id)
    })
    .await
}

#[tauri::command]
pub async fn delete_partial_downloads(
    state: State<'_, AppState>,
) -> Result<IpcResponse<AssetOverview>, ()> {
    delete_exclusively(state, assets::delete_partial_downloads).await
}

/// 작업은 한 번에 하나만 실행되므로, 작업으로 삭제하면 다른 작업이 사용 중인 파일을 지우지 않는다.
async fn delete_exclusively(
    state: State<'_, AppState>,
    delete: impl FnOnce(&AppPaths) -> Result<(), RuntimeError> + Send + 'static,
) -> Result<IpcResponse<AssetOverview>, ()> {
    let paths = state.paths.clone();
    let started = state.job_runner.start_job(
        "다운로드한 파일 삭제",
        JobKind::General,
        Arc::new(NoopEventSink),
        move |_ctx| {
            Box::pin(async move {
                tokio::task::spawn_blocking(move || delete(&paths))
                    .await
                    .map_err(|err| JobError::Execution(err.to_string()))?
                    .map_err(|err| JobError::Execution(err.to_string()))
            })
        },
    );
    let handle = match started {
        Ok(handle) => handle,
        Err(err) => return Ok(map_job_error(err)),
    };
    match handle.join_handle.await {
        Ok(snapshot) if snapshot.status == JobStatus::Completed => get_asset_overview(state).await,
        Ok(snapshot) => Ok(IpcResponse::err(
            "ASSET_DELETE_FAILED",
            "삭제하지 못했습니다. 앱을 다시 실행한 뒤 시도해 주세요.",
            snapshot.message,
        )),
        Err(err) => Ok(IpcResponse::err(
            "ASSET_DELETE_FAILED",
            err.to_string(),
            None,
        )),
    }
}
