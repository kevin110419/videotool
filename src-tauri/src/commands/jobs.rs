use crate::commands::IpcResponse;
use crate::jobs::{
    build_sleep_subprocess, JobError, JobEventSink, JobKind, JobSnapshot,
};
use crate::AppState;
use std::sync::Arc;
use std::time::Duration;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, State};

pub const JOB_PROGRESS_EVENT: &str = "job://progress";

pub(crate) struct TauriJobEventSink {
    pub(crate) app: AppHandle,
    pub(crate) channel: Channel<JobSnapshot>,
}

impl JobEventSink for TauriJobEventSink {
    fn emit(&self, snapshot: JobSnapshot) {
        let _ = self.channel.send(snapshot.clone());
        let _ = self.app.emit(JOB_PROGRESS_EVENT, snapshot);
    }
}

pub(crate) fn map_job_error<T: serde::Serialize>(err: JobError) -> IpcResponse<T> {
    let code = match &err {
        JobError::AlreadyRunning { .. } => "JOB_ALREADY_RUNNING",
        JobError::AiInferenceBusy => "AI_INFERENCE_BUSY",
        JobError::NoActiveJob => "JOB_NOT_ACTIVE",
        JobError::Cancelled => "JOB_CANCELLED",
        JobError::TempIo { .. } => "JOB_TEMP_IO_FAILED",
        JobError::Subprocess(_) => "JOB_SUBPROCESS_FAILED",
        JobError::Execution(_) => "JOB_EXECUTION_FAILED",
    };
    IpcResponse::err(code, err.to_string(), None)
}

#[tauri::command]
pub fn get_current_job(state: State<'_, AppState>) -> IpcResponse<Option<JobSnapshot>> {
    IpcResponse::ok(state.job_runner.current_snapshot())
}

#[tauri::command]
pub fn cancel_current_job(state: State<'_, AppState>) -> IpcResponse<String> {
    match state.job_runner.cancel_active_job() {
        Ok(job_id) => IpcResponse::ok(job_id),
        Err(err) => map_job_error(err),
    }
}

// shortcut: Phase 1 검증용 모의 백그라운드 작업 커맨드. Phase 2~7 실제 미디어/AI 작업 연결 후 제거
#[tauri::command]
pub fn start_mock_job(
    state: State<'_, AppState>,
    app: AppHandle,
    on_event: Channel<JobSnapshot>,
    with_subprocess: Option<bool>,
    kind: Option<JobKind>,
) -> IpcResponse<JobSnapshot> {
    let run_subprocess = with_subprocess.unwrap_or(true);
    let job_kind = kind.unwrap_or(JobKind::General);
    let sink: Arc<dyn JobEventSink> = Arc::new(TauriJobEventSink {
        app,
        channel: on_event,
    });

    let job_name = if run_subprocess {
        "모의 작업 (하위 프로세스 포함)"
    } else {
        "모의 백그라운드 작업"
    };

    let result = state
        .job_runner
        .start_job(job_name, job_kind, sink, move |ctx| {
            Box::pin(async move {
                ctx.report_progress(10, "임시 작업 파일을 생성하는 중...");
                ctx.create_temp_file("mock-job.tmp", b"phase-1-mock-payload")?;
                ctx.register_cleanup_hook(|| {
                    // 작업 종료 시 모델/사이드카 메모리 언로드 훅 실행 지점
                });

                let steps: &[(u8, &str)] = &[
                    (25, "1단계: 입력 리소스 준비 중..."),
                    (50, "2단계: 백그라운드 처리 실행 중..."),
                    (75, "3단계: 결과 정합성 검증 중..."),
                    (90, "4단계: 출력 정리 중..."),
                ];

                for &(progress, stage) in steps {
                    ctx.check_cancelled()?;
                    ctx.report_progress(progress, stage);

                    if run_subprocess && progress == 50 {
                        ctx.run_subprocess(build_sleep_subprocess(2)).await?;
                    } else {
                        tokio::select! {
                            _ = ctx.cancel_token().cancelled() => {
                                return Err(JobError::Cancelled);
                            }
                            _ = tokio::time::sleep(Duration::from_millis(600)) => {}
                        }
                    }
                }

                Ok(())
            })
        });

    match result {
        Ok(handle) => IpcResponse::ok(handle.initial_snapshot),
        Err(err) => map_job_error(err),
    }
}
