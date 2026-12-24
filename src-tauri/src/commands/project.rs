use crate::commands::IpcResponse;
use crate::project::{self, LoadedProject, Project, ProjectError, RecoverableAutosave};
use crate::AppState;
use serde::Serialize;
use std::path::Path;
use tauri::State;

fn respond<T: Serialize>(result: Result<T, ProjectError>) -> IpcResponse<T> {
    result.map_or_else(
        |err| {
            let code = match &err {
                ProjectError::Io { .. } => "PROJECT_IO_FAILED",
                ProjectError::Invalid { .. } => "PROJECT_INVALID",
                ProjectError::NewerVersion(_) => "PROJECT_NEWER_VERSION",
                ProjectError::AlreadyExists(_) => "PROJECT_ALREADY_EXISTS",
                ProjectError::AutosaveUnavailable => "AUTOSAVE_UNAVAILABLE",
            };
            IpcResponse::err(code, err.to_string(), None)
        },
        IpcResponse::ok,
    )
}

/// 저장한 파일의 경로를 반환한다.
#[tauri::command(async)]
pub fn save_project(
    state: State<'_, AppState>,
    path: String,
    project: Project,
) -> IpcResponse<String> {
    respond(
        project::save_project(Path::new(&path), &project).map(|saved| {
            // 삭제에 실패해도 저장은 끝났다. 남은 파일은 다음 실행 때 복구 목록에 표시된다.
            let _ = state.autosave.discard();
            saved.to_string_lossy().into_owned()
        }),
    )
}

#[tauri::command(async)]
pub fn open_project(path: String) -> IpcResponse<LoadedProject> {
    respond(project::load_project(Path::new(&path)))
}

#[tauri::command(async)]
pub fn write_autosave(
    state: State<'_, AppState>,
    project: Project,
    project_path: Option<String>,
) -> IpcResponse<()> {
    respond(
        state
            .autosave
            .write(&project, project_path.as_deref().map(Path::new)),
    )
}

#[tauri::command(async)]
pub fn discard_autosave(state: State<'_, AppState>) -> IpcResponse<()> {
    respond(state.autosave.discard())
}

#[tauri::command(async)]
pub fn list_autosaves(state: State<'_, AppState>) -> IpcResponse<Vec<RecoverableAutosave>> {
    IpcResponse::ok(state.autosave.list_recoverable())
}

#[tauri::command(async)]
pub fn recover_autosave(state: State<'_, AppState>, id: String) -> IpcResponse<LoadedProject> {
    respond(state.autosave.recover(&id))
}

#[tauri::command(async)]
pub fn delete_autosave(state: State<'_, AppState>, id: String) -> IpcResponse<()> {
    respond(state.autosave.delete(&id))
}
