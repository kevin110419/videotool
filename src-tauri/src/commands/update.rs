use crate::commands::jobs::{map_job_error, TauriJobEventSink};
use crate::commands::{get_app_bootstrap, AppBootstrap, IpcResponse};
use crate::config::update_config;
use crate::jobs::{JobError, JobKind, JobSnapshot, JobStatus};
use crate::AppState;
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::ipc::Channel;
use tauri::utils::config::BundleType;
use tauri::utils::platform::bundle_type;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_updater::{Error as UpdaterError, Update, UpdaterExt};

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// admin 설치 파일에만 들어 있는 표시 파일 (tauri.admin.conf.json)
const ADMIN_MARKER: &str = "admin-install.txt";

/// 마지막으로 확인한 새 버전과, 내려받았으면 서명 검증을 통과한 설치 파일
pub type PendingUpdate = Arc<Mutex<Option<(Update, Option<Vec<u8>>)>>>;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub notes: Option<String>,
    /// false면 앱에서 설치할 수 없어 내려받을 곳만 안내한다.
    pub can_install: bool,
}

/// 두 Windows 설치본은 실행 파일이 같으므로 latest.json의 항목을 설치 폴더의 표시 파일로 고른다.
fn windows_update_target(install_dir: &Path) -> &'static str {
    if install_dir.join(ADMIN_MARKER).is_file() {
        "windows-x86_64-admin"
    } else {
        "windows-x86_64-user"
    }
}

async fn find_update(app: &AppHandle) -> Result<Option<Update>, UpdaterError> {
    let strips_app = app.clone();
    let mut builder = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        // 기본 동작은 창을 먼저 숨기므로, 관리자 권한 요청을 거절하면 앱이 보이지 않는 채로 남는다.
        .on_before_exit(move || strips_app.state::<AppState>().strips.shutdown());
    if cfg!(windows) {
        let exe = std::env::current_exe()?;
        builder = builder.target(windows_update_target(exe.parent().unwrap_or(&exe)));
    }
    builder.build()?.check().await
}

#[tauri::command]
pub async fn check_app_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<IpcResponse<Option<UpdateInfo>>, ()> {
    Ok(match find_update(&app).await {
        Ok(found) => {
            let info = found.as_ref().map(|update| UpdateInfo {
                version: format!("v{}", update.version),
                notes: update.body.clone(),
                can_install: bundle_type() != Some(BundleType::Deb),
            });
            *state.pending_update.lock().expect("pending update poisoned") =
                found.map(|update| (update, None));
            IpcResponse::ok(info)
        }
        Err(err @ (UpdaterError::TargetNotFound(_) | UpdaterError::TargetsNotFound(_))) => {
            IpcResponse::err(
                "UPDATE_TARGET_MISSING",
                "새 버전이 있지만 현재 설치 형식에 맞는 업데이트 파일이 없습니다.",
                Some(err.to_string()),
            )
        }
        Err(err) => IpcResponse::err(
            "UPDATE_CHECK_FAILED",
            "새 버전을 확인하지 못했습니다. 인터넷 연결을 확인한 뒤 다시 시도해 주세요.",
            Some(err.to_string()),
        ),
    })
}

/// 확인한 새 버전의 설치 파일을 내려받고 서명을 검증한다.
#[tauri::command]
pub async fn start_update_download(
    app: AppHandle,
    state: State<'_, AppState>,
    on_event: Channel<JobSnapshot>,
) -> Result<IpcResponse<JobSnapshot>, ()> {
    let pending = state.pending_update.clone();
    let found = pending
        .lock()
        .expect("pending update poisoned")
        .as_ref()
        .map(|(update, _)| update.clone());
    let Some(update) = found else {
        return Ok(not_ready());
    };
    let sink = Arc::new(TauriJobEventSink {
        app,
        channel: on_event,
    });

    let result = state.job_runner.start_job(
        format!("업데이트 다운로드 (v{})", update.version),
        JobKind::General,
        sink,
        move |ctx| {
            Box::pin(async move {
                let mut received = 0;
                let mut last_percent = None;
                let on_chunk = |len: usize, total: Option<u64>| {
                    received += len as u64;
                    let percent =
                        total.map_or(0, |total| (received * 100 / total.max(1)).min(100) as u8);
                    if last_percent.replace(percent) != Some(percent) {
                        ctx.report_progress(percent, "설치 파일을 내려받는 중");
                    }
                };
                let bytes = tokio::select! {
                    _ = ctx.cancel_token().cancelled() => return Err(JobError::Cancelled),
                    downloaded = update.download(on_chunk, || {}) => downloaded
                        .map_err(|err| JobError::Execution(download_error_message(&err)))?,
                };
                *pending.lock().expect("pending update poisoned") = Some((update, Some(bytes)));
                Ok(())
            })
        },
    );
    Ok(match result {
        Ok(handle) => IpcResponse::ok(handle.initial_snapshot),
        Err(err) => map_job_error(err),
    })
}

fn download_error_message(err: &UpdaterError) -> String {
    match err {
        UpdaterError::Minisign(_)
        | UpdaterError::Base64(_)
        | UpdaterError::SignatureUtf8(_)
        | UpdaterError::SignedVersionMismatch { .. }
        | UpdaterError::MissingSignedVersion => {
            format!("서명을 확인할 수 없는 업데이트 파일이어서 사용하지 않았습니다. ({err})")
        }
        _ => format!("업데이트 파일을 내려받지 못했습니다. ({err})"),
    }
}

fn not_ready<T: Serialize>() -> IpcResponse<T> {
    IpcResponse::err(
        "UPDATE_NOT_READY",
        "업데이트 정보가 없습니다. 새 버전을 다시 확인해 주세요.",
        None,
    )
}

/// 내려받은 업데이트를 설치하고 앱을 다시 시작한다. Windows에서는 설치 프로그램을 실행하면서 앱이 종료되어 반환하지 않는다.
#[tauri::command]
pub async fn install_app_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<IpcResponse<()>, ()> {
    if state
        .job_runner
        .current_snapshot()
        .is_some_and(|job| job.status == JobStatus::Running)
    {
        return Ok(IpcResponse::err(
            "JOB_ALREADY_RUNNING",
            "실행 중인 작업이 끝나거나 취소된 뒤에 업데이트를 설치할 수 있습니다.",
            None,
        ));
    }
    // 설치 프로그램은 실행 중인 앱을 모두 종료하므로 다른 창의 작업을 잃을 수 있다.
    if state.other_window_open() {
        return Ok(IpcResponse::err(
            "OTHER_WINDOW_OPEN",
            "다른 videotool 창을 모두 닫은 뒤에 업데이트를 설치해 주세요.",
            None,
        ));
    }
    let pending = state.pending_update.lock().expect("pending update poisoned").clone();
    let Some((update, Some(bytes))) = pending else {
        return Ok(not_ready());
    };

    let installed = tauri::async_runtime::spawn_blocking(move || update.install(bytes)).await;
    let error = match installed {
        Ok(Ok(())) => {
            app.request_restart();
            return Ok(IpcResponse::ok(()));
        }
        Ok(Err(err)) => err.to_string(),
        Err(err) => err.to_string(),
    };
    Ok(IpcResponse::err(
        "UPDATE_INSTALL_FAILED",
        "업데이트를 설치하지 못했습니다. 관리자 권한 요청이 표시되면 허용해 주세요.",
        Some(error),
    ))
}

#[tauri::command]
pub fn set_update_check_on_startup(
    enabled: bool,
    state: State<'_, AppState>,
) -> IpcResponse<AppBootstrap> {
    match update_config(&state.paths.config_file, |config| {
        config.general.check_updates_on_startup = enabled;
    }) {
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
    use tempfile::TempDir;

    #[test]
    fn admin_marker_from_the_admin_installer_selects_the_admin_update() {
        let admin_config: serde_json::Value =
            serde_json::from_str(include_str!("../../tauri.admin.conf.json")).expect("config");
        let marker = admin_config["bundle"]["resources"]["resources/admin-install.txt"]
            .as_str()
            .expect("marker file");
        let install_dir = TempDir::new().expect("temp dir");

        assert_eq!(windows_update_target(install_dir.path()), "windows-x86_64-user");
        std::fs::write(install_dir.path().join(marker), "").expect("write marker");
        assert_eq!(windows_update_target(install_dir.path()), "windows-x86_64-admin");
    }
}
