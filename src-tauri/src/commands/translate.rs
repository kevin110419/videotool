use crate::commands::runtime::RUNTIME_FALLBACK_EVENT;
use crate::commands::IpcResponse;
use crate::jobs::{JobError, JobEventSink, JobKind, JobSnapshot};
use crate::subtitle::SubtitleSegment;
use crate::translate::{run_translate_pipeline, TranslateError, TranslateInputSource};
use crate::AppState;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State};

pub const TRANSLATE_COMPLETED_EVENT: &str = "translate://completed";

struct TranslateJobEventSink {
    app: AppHandle,
    channel: Channel<JobSnapshot>,
}

impl JobEventSink for TranslateJobEventSink {
    fn emit(&self, snapshot: JobSnapshot) {
        let _ = self.channel.send(snapshot.clone());
        let _ = self
            .app
            .emit(crate::commands::jobs::JOB_PROGRESS_EVENT, snapshot);
    }
}

#[tauri::command]
pub async fn start_translate_job(
    state: State<'_, AppState>,
    app: AppHandle,
    on_event: Channel<JobSnapshot>,
    source: TranslateInputSource,
    file_path: Option<String>,
    segments: Vec<SubtitleSegment>,
    target_range: Option<Range<usize>>,
    manifest_override: Option<String>,
) -> Result<IpcResponse<JobSnapshot>, ()> {
    if segments.is_empty() {
        return Ok(IpcResponse::err(
            "TRANSLATE_EMPTY_SUBTITLES",
            "번역할 자막 세그먼트가 없습니다.",
            None,
        ));
    }
    let source_path = file_path
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    let job_label = match source {
        TranslateInputSource::ExternalFile => source_path
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("외부 자막"),
        TranslateInputSource::SttSubtitles => "STT 자막",
    }
    .to_string();

    let paths = state.paths.clone();
    let db = state.db.clone();
    let app_for_task = app.clone();
    let sink: Arc<dyn JobEventSink> = Arc::new(TranslateJobEventSink {
        app,
        channel: on_event,
    });

    let job_result = state.job_runner.start_job(
        format!("로컬 LLM 자막 번역 ({job_label})"),
        JobKind::AiInference,
        sink,
        move |ctx| {
            Box::pin(async move {
                let app_state = app_for_task.state::<AppState>();
                let outcome = run_translate_pipeline(
                    &paths,
                    &db,
                    &app_state.runtime,
                    segments,
                    target_range,
                    source,
                    source_path,
                    manifest_override.as_deref(),
                    &ctx,
                    |fallback_event| {
                        let _ = app_for_task.emit(RUNTIME_FALLBACK_EVENT, fallback_event.clone());
                    },
                )
                .await;

                match outcome {
                    Ok(translate_result) => {
                        let _ = app_for_task.emit(TRANSLATE_COMPLETED_EVENT, translate_result);
                        Ok(())
                    }
                    Err(TranslateError::Cancelled) => Err(JobError::Cancelled),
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
        Err(err) => IpcResponse::err("TRANSLATE_JOB_START_FAILED", err.to_string(), None),
    })
}
