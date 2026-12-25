use crate::commands::IpcResponse;
use crate::jobs::{JobError, JobEventSink, JobSnapshot};
use crate::AppState;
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
        JobError::NotPausable => "JOB_NOT_PAUSABLE",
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
pub fn set_download_paused(paused: bool, state: State<'_, AppState>) -> IpcResponse<bool> {
    match state.job_runner.set_download_paused(paused) {
        Ok(()) => IpcResponse::ok(paused),
        Err(err) => map_job_error(err),
    }
}

#[tauri::command]
pub fn cancel_current_job(state: State<'_, AppState>) -> IpcResponse<String> {
    match state.job_runner.cancel_active_job() {
        Ok(job_id) => IpcResponse::ok(job_id),
        Err(err) => map_job_error(err),
    }
}
