use crate::commands::runtime::RUNTIME_FALLBACK_EVENT;
use crate::commands::IpcResponse;
use crate::jobs::{JobError, JobEventSink, JobKind, JobSnapshot};
use crate::stt::{run_stt_pipeline, SttError};
use crate::AppState;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State};

pub const STT_COMPLETED_EVENT: &str = "stt://completed";

struct SttJobEventSink {
    app: AppHandle,
    channel: Channel<JobSnapshot>,
}

impl JobEventSink for SttJobEventSink {
    fn emit(&self, snapshot: JobSnapshot) {
        let _ = self.channel.send(snapshot.clone());
        let _ = self
            .app
            .emit(crate::commands::jobs::JOB_PROGRESS_EVENT, snapshot);
    }
}

#[tauri::command]
pub async fn start_stt_job(
    state: State<'_, AppState>,
    app: AppHandle,
    on_event: Channel<JobSnapshot>,
    media_path: String,
    manifest_override: Option<String>,
) -> Result<IpcResponse<JobSnapshot>, ()> {
    let trimmed = media_path.trim();
    if trimmed.is_empty() {
        return Ok(IpcResponse::err(
            "STT_INVALID_PATH",
            "STT를 실행할 동영상 파일을 먼저 선택해 주세요.",
            None,
        ));
    }

    let source_path = PathBuf::from(trimmed);
    if !source_path.is_file() {
        return Ok(IpcResponse::err(
            "STT_FILE_NOT_FOUND",
            format!("동영상 파일을 찾을 수 없습니다: {trimmed}"),
            None,
        ));
    }

    let file_label = source_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("동영상")
        .to_string();

    let paths = state.paths.clone();
    let db = state.db.clone();
    let app_for_task = app.clone();
    let sink: Arc<dyn JobEventSink> = Arc::new(SttJobEventSink {
        app,
        channel: on_event,
    });

    let job_result = state.job_runner.start_job(
        format!("Whisper STT 자막 생성 ({file_label})"),
        JobKind::AiInference,
        sink,
        move |ctx| {
            Box::pin(async move {
                let app_state = app_for_task.state::<AppState>();
                let outcome = run_stt_pipeline(
                    &paths,
                    &db,
                    &app_state.runtime,
                    &source_path,
                    manifest_override.as_deref(),
                    &ctx,
                    |fallback_event| {
                        let _ = app_for_task.emit(RUNTIME_FALLBACK_EVENT, fallback_event.clone());
                    },
                )
                .await;

                match outcome {
                    Ok((stt_result, latest_config)) => {
                        if let Ok(mut guard) = app_state.config.lock() {
                            *guard = latest_config;
                        }
                        let _ = app_for_task.emit(STT_COMPLETED_EVENT, stt_result);
                        Ok(())
                    }
                    Err(SttError::Cancelled) => Err(JobError::Cancelled),
                    Err(err) => Err(JobError::Execution(err.to_string())),
                }
            })
        },
    );

    Ok(match job_result {
        Ok(handle) => IpcResponse::ok(handle.initial_snapshot),
        Err(JobError::AlreadyRunning { active_job_id }) => IpcResponse::err(
            "JOB_ALREADY_RUNNING",
            "이미 실행 중인 작업이 있습니다. 기존 작업이 완료되거나 취소된 후 다시 시도해 주세요.",
            Some(active_job_id),
        ),
        Err(JobError::AiInferenceBusy) => IpcResponse::err(
            "AI_INFERENCE_BUSY",
            "다른 AI 추론 작업이 실행 중입니다.",
            None,
        ),
        Err(err) => IpcResponse::err("STT_JOB_START_FAILED", err.to_string(), None),
    })
}
