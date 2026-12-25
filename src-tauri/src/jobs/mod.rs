use serde::{Deserialize, Serialize};
use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{watch, Mutex as AsyncMutex, OwnedMutexGuard};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type CleanupHook = Box<dyn FnOnce() + Send + 'static>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    General,
    AiInference,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSnapshot {
    pub job_id: String,
    pub name: String,
    pub kind: JobKind,
    pub status: JobStatus,
    pub progress: u8,
    pub stage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 다운로드 중이면 일시정지 여부, 다운로드 중이 아니면 없음
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_paused: Option<bool>,
}

#[derive(Debug, Error)]
pub enum JobError {
    #[error("이미 실행 중인 작업이 있습니다 ({active_job_id}).")]
    AlreadyRunning { active_job_id: String },
    #[error("AI 추론 작업이 이미 실행 중이어서 새 AI 작업을 시작할 수 없습니다.")]
    AiInferenceBusy,
    #[error("현재 실행 중인 작업이 없습니다.")]
    NoActiveJob,
    #[error("지금은 일시정지할 수 있는 다운로드가 없습니다.")]
    NotPausable,
    #[error("작업이 사용자 요청으로 취소되었습니다.")]
    Cancelled,
    #[error("임시 작업 경로 생성 실패 ({path}): {source}")]
    TempIo {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("하위 프로세스 실행 실패: {0}")]
    Subprocess(String),
    #[error("작업 실행 실패: {0}")]
    Execution(String),
}

pub trait JobEventSink: Send + Sync + 'static {
    fn emit(&self, snapshot: JobSnapshot);
}

#[derive(Default)]
pub struct NoopEventSink;

impl JobEventSink for NoopEventSink {
    fn emit(&self, _snapshot: JobSnapshot) {}
}

struct ActiveJob {
    id: String,
    cancel_token: CancellationToken,
    resources: Arc<JobResources>,
    download_paused: Arc<watch::Sender<Option<bool>>>,
}

#[derive(Clone)]
pub struct JobRunner {
    cache_root: PathBuf,
    active_job: Arc<Mutex<Option<ActiveJob>>>,
    last_snapshot: Arc<Mutex<Option<JobSnapshot>>>,
    ai_inference_lock: Arc<AsyncMutex<()>>,
}

struct JobResources {
    temp_dir: PathBuf,
    temp_paths: Mutex<Vec<PathBuf>>,
    tracked_pids: Mutex<Vec<u32>>,
    cleanup_hooks: Mutex<Vec<CleanupHook>>,
}

impl JobResources {
    fn new(temp_dir: PathBuf) -> Self {
        Self {
            temp_dir,
            temp_paths: Mutex::new(Vec::new()),
            tracked_pids: Mutex::new(Vec::new()),
            cleanup_hooks: Mutex::new(Vec::new()),
        }
    }

    fn cleanup_all(&self) {
        // 1. 파일 핸들 해제를 위해 실행 중인 하위 프로세스 트리를 먼저 종료한다.
        let pids: Vec<u32> = {
            let mut guard = self.tracked_pids.lock().expect("tracked_pids poisoned");
            std::mem::take(&mut *guard)
        };
        for pid in pids {
            let _ = terminate_process_tree(pid);
        }

        // 2. 모델/사이드카 메모리 언로드 훅을 LIFO 순서로 실행한다.
        let hooks: Vec<CleanupHook> = {
            let mut guard = self.cleanup_hooks.lock().expect("cleanup_hooks poisoned");
            std::mem::take(&mut *guard)
        };
        for hook in hooks.into_iter().rev() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(hook));
        }

        // 3. 등록된 임시 파일 및 작업 전용 임시 디렉터리를 삭제한다.
        let extra_paths: Vec<PathBuf> = {
            let mut guard = self.temp_paths.lock().expect("temp_paths poisoned");
            std::mem::take(&mut *guard)
        };
        for path in extra_paths {
            remove_path_if_exists(&path);
        }
        remove_path_if_exists(&self.temp_dir);
    }
}

/// 작업이 정상 종료·실패·취소·패닉 어느 경로로 끝나든 리소스 정리를 보장하는 RAII 가드.
struct CleanupGuard {
    resources: Arc<JobResources>,
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        self.resources.cleanup_all();
    }
}

#[derive(Clone)]
pub struct JobContext {
    job_id: String,
    name: String,
    kind: JobKind,
    cancel_token: CancellationToken,
    resources: Arc<JobResources>,
    last_snapshot: Arc<Mutex<Option<JobSnapshot>>>,
    sink: Arc<dyn JobEventSink>,
    download_paused: Arc<watch::Sender<Option<bool>>>,
}

impl JobContext {
    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel_token
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_token.is_cancelled()
    }

    pub fn check_cancelled(&self) -> Result<(), JobError> {
        if self.cancel_token.is_cancelled() {
            Err(JobError::Cancelled)
        } else {
            Ok(())
        }
    }

    pub fn temp_dir(&self) -> &Path {
        &self.resources.temp_dir
    }

    pub fn create_temp_file(&self, file_name: &str, contents: &[u8]) -> Result<PathBuf, JobError> {
        fs::create_dir_all(&self.resources.temp_dir).map_err(|source| JobError::TempIo {
            path: self.resources.temp_dir.clone(),
            source,
        })?;

        let file_path = self.resources.temp_dir.join(file_name);
        fs::write(&file_path, contents).map_err(|source| JobError::TempIo {
            path: file_path.clone(),
            source,
        })?;
        self.register_temp_path(file_path.clone());
        Ok(file_path)
    }

    pub fn register_temp_path(&self, path: PathBuf) {
        let mut guard = self
            .resources
            .temp_paths
            .lock()
            .expect("temp_paths poisoned");
        guard.push(path);
    }

    pub fn register_cleanup_hook<F>(&self, hook: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let mut guard = self
            .resources
            .cleanup_hooks
            .lock()
            .expect("cleanup_hooks poisoned");
        guard.push(Box::new(hook));
    }

    pub fn track_pid(&self, pid: u32) {
        let mut guard = self
            .resources
            .tracked_pids
            .lock()
            .expect("tracked_pids poisoned");
        if !guard.contains(&pid) {
            guard.push(pid);
        }
    }

    pub fn untrack_pid(&self, pid: u32) {
        let mut guard = self
            .resources
            .tracked_pids
            .lock()
            .expect("tracked_pids poisoned");
        guard.retain(|&tracked| tracked != pid);
    }

    /// 다운로드의 시작과 끝을 알린다. 그 사이에만 일시정지할 수 있다.
    pub fn set_downloading(&self, downloading: bool) {
        self.download_paused
            .send_replace(downloading.then_some(false));
    }

    /// 다운로드가 일시정지되거나(`true`) 재개될(`false`) 때까지 기다린다.
    pub async fn wait_download_paused(&self, paused: bool) {
        let mut receiver = self.download_paused.subscribe();
        // 송신 측을 이 컨텍스트가 가지고 있으므로 대기 중에 닫히지 않는다.
        let _ = receiver.wait_for(|state| *state == Some(paused)).await;
    }

    pub fn report_progress(&self, progress: u8, stage: impl Into<String>) {
        let clamped = progress.min(100);
        let snapshot = JobSnapshot {
            job_id: self.job_id.clone(),
            name: self.name.clone(),
            kind: self.kind,
            status: JobStatus::Running,
            progress: clamped,
            stage: stage.into(),
            message: None,
            download_paused: *self.download_paused.borrow(),
        };
        publish_snapshot(&self.last_snapshot, &self.sink, snapshot);
    }

    /// 하위 프로세스의 stdout 줄을 실시간 처리하며 실행한다(FFmpeg 진행률 파싱 등).
    /// 취소 시 프로세스 트리 전체를 종료하고 회수한다.
    pub async fn run_subprocess_with_stdout_lines<F>(
        &self,
        mut command: Command,
        mut on_line: F,
    ) -> Result<(), JobError>
    where
        F: FnMut(&str) + Send,
    {
        self.check_cancelled()?;

        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        configure_command_for_tree_kill(&mut command);

        let mut child = command
            .spawn()
            .map_err(|err| JobError::Subprocess(err.to_string()))?;
        let pid = child.id();

        if let Some(pid) = pid {
            let mut guard = self
                .resources
                .tracked_pids
                .lock()
                .expect("tracked_pids poisoned");
            guard.push(pid);
        }

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| JobError::Subprocess("하위 프로세스 stdout을 열 수 없습니다.".to_string()))?;
        let stderr = child.stderr.take();

        // stderr 파이프 버퍼가 가득 차서 데드락이 나지 않도록 별도 태스크로 끝부분만 수집한다.
        let stderr_task = tokio::spawn(async move {
            let mut collected = Vec::new();
            if let Some(mut err_stream) = stderr {
                let mut buf = [0u8; 4096];
                while let Ok(n) = err_stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    collected.extend_from_slice(&buf[..n]);
                    if collected.len() > 8192 {
                        let excess = collected.len() - 8192;
                        collected.drain(..excess);
                    }
                }
            }
            String::from_utf8_lossy(&collected).trim().to_string()
        });

        let mut lines = BufReader::new(stdout).lines();
        let mut cancelled = false;

        loop {
            tokio::select! {
                _ = self.cancel_token.cancelled() => {
                    cancelled = true;
                    break;
                }
                next = lines.next_line() => {
                    match next {
                        Ok(Some(line)) => on_line(&line),
                        Ok(None) => break,
                        Err(_) => break,
                    }
                }
            }
        }

        let wait_result = if cancelled {
            if let Some(pid) = pid {
                let _ = terminate_process_tree(pid);
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            stderr_task.abort();
            Err(JobError::Cancelled)
        } else {
            tokio::select! {
                _ = self.cancel_token.cancelled() => {
                    if let Some(pid) = pid {
                        let _ = terminate_process_tree(pid);
                    }
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    stderr_task.abort();
                    Err(JobError::Cancelled)
                }
                status = child.wait() => {
                    let stderr_tail = stderr_task.await.unwrap_or_default();
                    match status {
                        Ok(exit) if exit.success() => Ok(()),
                        Ok(exit) => {
                            let detail = if stderr_tail.is_empty() {
                                format!("하위 프로세스가 오류 코드로 종료되었습니다: {exit}")
                            } else {
                                format!("하위 프로세스가 오류 코드로 종료되었습니다 ({exit}): {stderr_tail}")
                            };
                            Err(JobError::Subprocess(detail))
                        }
                        Err(err) => Err(JobError::Subprocess(err.to_string())),
                    }
                }
            }
        };

        if let Some(pid) = pid {
            let mut guard = self
                .resources
                .tracked_pids
                .lock()
                .expect("tracked_pids poisoned");
            guard.retain(|&tracked| tracked != pid);
        }

        wait_result
    }

    /// 하위 프로세스의 stderr 줄을 실시간 처리하면서 종료 코드와 stderr 끝부분을 수집한다(whisper.cpp 진행률 및 GPU 오류 분류용).
    pub async fn run_subprocess_with_stderr_lines<F>(
        &self,
        mut command: Command,
        mut on_line: F,
    ) -> Result<SubprocessCaptureOutput, JobError>
    where
        F: FnMut(&str) + Send,
    {
        self.check_cancelled()?;

        command.stdin(Stdio::null());
        command.stdout(Stdio::null());
        command.stderr(Stdio::piped());
        configure_command_for_tree_kill(&mut command);

        let mut child = command
            .spawn()
            .map_err(|err| JobError::Subprocess(err.to_string()))?;
        let pid = child.id();

        if let Some(pid) = pid {
            let mut guard = self
                .resources
                .tracked_pids
                .lock()
                .expect("tracked_pids poisoned");
            guard.push(pid);
        }

        let mut stderr = child.stderr.take().ok_or_else(|| {
            JobError::Subprocess("하위 프로세스 stderr를 열 수 없습니다.".to_string())
        })?;

        let mut collected = Vec::new();
        let mut line_buf = Vec::new();
        let mut read_buf = [0u8; 2048];
        let mut cancelled = false;

        loop {
            tokio::select! {
                _ = self.cancel_token.cancelled() => {
                    cancelled = true;
                    break;
                }
                res = stderr.read(&mut read_buf) => {
                    match res {
                        Ok(0) => {
                            if !line_buf.is_empty() {
                                let line = String::from_utf8_lossy(&line_buf);
                                on_line(line.trim());
                                line_buf.clear();
                            }
                            break;
                        }
                        Ok(n) => {
                            let chunk = &read_buf[..n];
                            collected.extend_from_slice(chunk);
                            if collected.len() > 16384 {
                                let excess = collected.len() - 16384;
                                collected.drain(..excess);
                            }
                            for &b in chunk {
                                if b == b'\n' || b == b'\r' {
                                    if !line_buf.is_empty() {
                                        let line = String::from_utf8_lossy(&line_buf);
                                        on_line(line.trim());
                                        line_buf.clear();
                                    }
                                } else if line_buf.len() < 4096 {
                                    line_buf.push(b);
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        }

        let wait_result = if cancelled {
            if let Some(pid) = pid {
                let _ = terminate_process_tree(pid);
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            Err(JobError::Cancelled)
        } else {
            tokio::select! {
                _ = self.cancel_token.cancelled() => {
                    if let Some(pid) = pid {
                        let _ = terminate_process_tree(pid);
                    }
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    Err(JobError::Cancelled)
                }
                status = child.wait() => {
                    match status {
                        Ok(exit) => Ok(SubprocessCaptureOutput {
                            exit_code: exit.code(),
                            success: exit.success(),
                            stderr: String::from_utf8_lossy(&collected).trim().to_string(),
                        }),
                        Err(err) => Err(JobError::Subprocess(err.to_string())),
                    }
                }
            }
        };

        if let Some(pid) = pid {
            let mut guard = self
                .resources
                .tracked_pids
                .lock()
                .expect("tracked_pids poisoned");
            guard.retain(|&tracked| tracked != pid);
        }

        wait_result
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubprocessCaptureOutput {
    pub exit_code: Option<i32>,
    pub success: bool,
    pub stderr: String,
}

pub struct RunningJobHandle {
    pub initial_snapshot: JobSnapshot,
    pub join_handle: JoinHandle<JobSnapshot>,
}

impl JobRunner {
    pub fn new(cache_root: PathBuf) -> Self {
        Self {
            cache_root,
            active_job: Arc::new(Mutex::new(None)),
            last_snapshot: Arc::new(Mutex::new(None)),
            ai_inference_lock: Arc::new(AsyncMutex::new(())),
        }
    }

    pub fn current_snapshot(&self) -> Option<JobSnapshot> {
        self.last_snapshot
            .lock()
            .expect("last_snapshot poisoned")
            .clone()
    }

    pub fn cancel_active_job(&self) -> Result<String, JobError> {
        let guard = self.active_job.lock().expect("active_job poisoned");
        if let Some(active) = guard.as_ref() {
            active.cancel_token.cancel();
            Ok(active.id.clone())
        } else {
            Err(JobError::NoActiveJob)
        }
    }

    /// 실행 중인 다운로드를 일시정지하거나 재개한다.
    pub fn set_download_paused(&self, paused: bool) -> Result<(), JobError> {
        let guard = self.active_job.lock().expect("active_job poisoned");
        let active = guard.as_ref().ok_or(JobError::NoActiveJob)?;
        let changed = active.download_paused.send_if_modified(|state| {
            let downloading = state.is_some();
            if downloading {
                *state = Some(paused);
            }
            downloading
        });
        if changed {
            Ok(())
        } else {
            Err(JobError::NotPausable)
        }
    }

    /// 앱이 종료될 때 실행 중인 작업을 취소하고, 하위 프로세스와 임시 파일을 정리한 뒤 반환한다.
    pub fn shutdown(&self) {
        let resources = {
            let guard = self.active_job.lock().expect("active_job poisoned");
            let Some(active) = guard.as_ref() else {
                return;
            };
            active.cancel_token.cancel();
            active.resources.clone()
        };

        // 작업이 스스로 정리할 시간을 준다. 프로세스부터 종료하면 번역 작업이 GPU 오류로 보고 CPU 서버를 새로 띄운다.
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline
            && self.active_job.lock().expect("active_job poisoned").is_some()
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        resources.cleanup_all();
    }

    /// AI 추론 작업이 반드시 순차 실행되도록 전용 비동기 락을 획득한다.
    pub async fn acquire_ai_lock(&self) -> OwnedMutexGuard<()> {
        self.ai_inference_lock.clone().lock_owned().await
    }

    pub fn start_job<F>(
        &self,
        name: impl Into<String>,
        kind: JobKind,
        sink: Arc<dyn JobEventSink>,
        task: F,
    ) -> Result<RunningJobHandle, JobError>
    where
        F: FnOnce(JobContext) -> BoxFuture<'static, Result<(), JobError>> + Send + 'static,
    {
        let name = name.into();
        let job_id = Uuid::new_v4().to_string();
        let cancel_token = CancellationToken::new();

        let ai_guard = if kind == JobKind::AiInference {
            Some(
                self.ai_inference_lock
                    .clone()
                    .try_lock_owned()
                    .map_err(|_| JobError::AiInferenceBusy)?,
            )
        } else {
            None
        };

        let temp_dir = self.cache_root.join("jobs").join(&job_id);
        let resources = Arc::new(JobResources::new(temp_dir));
        let download_paused = Arc::new(watch::Sender::new(None));

        {
            let mut active = self.active_job.lock().expect("active_job poisoned");
            if let Some(existing) = active.as_ref() {
                return Err(JobError::AlreadyRunning {
                    active_job_id: existing.id.clone(),
                });
            }
            *active = Some(ActiveJob {
                id: job_id.clone(),
                cancel_token: cancel_token.clone(),
                resources: resources.clone(),
                download_paused: download_paused.clone(),
            });
        }

        let initial_snapshot = JobSnapshot {
            job_id: job_id.clone(),
            name: name.clone(),
            kind,
            status: JobStatus::Running,
            progress: 0,
            stage: "작업을 준비하는 중...".to_string(),
            message: None,
            download_paused: None,
        };
        publish_snapshot(&self.last_snapshot, &sink, initial_snapshot.clone());

        let ctx = JobContext {
            job_id: job_id.clone(),
            name: name.clone(),
            kind,
            cancel_token: cancel_token.clone(),
            resources: resources.clone(),
            last_snapshot: self.last_snapshot.clone(),
            sink: sink.clone(),
            download_paused,
        };

        let active_job_ref = self.active_job.clone();
        let last_snapshot_ref = self.last_snapshot.clone();

        let job_future = async move {
            let _ai_guard = ai_guard;
            let cleanup_guard = CleanupGuard { resources };

            let outcome = task(ctx).await;

            // 완료/실패/취소 이벤트 발행 전에 프로세스·훅·임시 파일 정리를 먼저 끝낸다.
            drop(cleanup_guard);

            let final_snapshot = match outcome {
                Ok(()) if cancel_token.is_cancelled() => JobSnapshot {
                    job_id: job_id.clone(),
                    name,
                    kind,
                    status: JobStatus::Cancelled,
                    progress: current_progress(&last_snapshot_ref),
                    stage: "작업이 취소되었습니다.".to_string(),
                    message: Some("임시 파일과 하위 프로세스를 정리했습니다.".to_string()),
                    download_paused: None,
                },
                Ok(()) => JobSnapshot {
                    job_id: job_id.clone(),
                    name,
                    kind,
                    status: JobStatus::Completed,
                    progress: 100,
                    stage: "작업이 완료되었습니다.".to_string(),
                    message: None,
                    download_paused: None,
                },
                Err(JobError::Cancelled) => JobSnapshot {
                    job_id: job_id.clone(),
                    name,
                    kind,
                    status: JobStatus::Cancelled,
                    progress: current_progress(&last_snapshot_ref),
                    stage: "작업이 취소되었습니다.".to_string(),
                    message: Some("임시 파일과 하위 프로세스를 정리했습니다.".to_string()),
                    download_paused: None,
                },
                Err(err) => JobSnapshot {
                    job_id: job_id.clone(),
                    name,
                    kind,
                    status: JobStatus::Failed,
                    progress: current_progress(&last_snapshot_ref),
                    stage: "작업이 실패했습니다.".to_string(),
                    message: Some(err.to_string()),
                    download_paused: None,
                },
            };

            {
                let mut active = active_job_ref.lock().expect("active_job poisoned");
                if active.as_ref().map(|a| a.id.as_str()) == Some(job_id.as_str()) {
                    *active = None;
                }
            }

            publish_snapshot(&last_snapshot_ref, &sink, final_snapshot.clone());
            final_snapshot
        };

        let join_handle = match tokio::runtime::Handle::try_current() {
            Ok(handle) => handle.spawn(job_future),
            Err(_) => tauri::async_runtime::handle().inner().spawn(job_future),
        };

        Ok(RunningJobHandle {
            initial_snapshot,
            join_handle,
        })
    }
}

fn current_progress(last_snapshot: &Arc<Mutex<Option<JobSnapshot>>>) -> u8 {
    last_snapshot
        .lock()
        .expect("last_snapshot poisoned")
        .as_ref()
        .map(|s| s.progress)
        .unwrap_or(0)
}

fn publish_snapshot(
    last_snapshot: &Arc<Mutex<Option<JobSnapshot>>>,
    sink: &Arc<dyn JobEventSink>,
    snapshot: JobSnapshot,
) {
    {
        let mut guard = last_snapshot.lock().expect("last_snapshot poisoned");
        *guard = Some(snapshot.clone());
    }
    sink.emit(snapshot);
}

fn remove_path_if_exists(path: &Path) {
    if !path.exists() {
        return;
    }
    if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    } else {
        let _ = fs::remove_file(path);
    }
}

#[cfg(windows)]
pub fn configure_command_for_tree_kill(command: &mut Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(unix)]
pub fn configure_command_for_tree_kill(command: &mut Command) {
    command.process_group(0);
}

#[cfg(not(any(windows, unix)))]
pub fn configure_command_for_tree_kill(_command: &mut Command) {}

#[cfg(windows)]
pub fn terminate_process_tree(pid: u32) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    Ok(())
}

#[cfg(unix)]
pub fn terminate_process_tree(pid: u32) -> io::Result<()> {
    let pgid = format!("-{pid}");
    let _ = std::process::Command::new("kill")
        .args(["-TERM", &pgid])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = std::process::Command::new("kill")
        .args(["-KILL", &pgid])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    Ok(())
}

#[cfg(not(any(windows, unix)))]
pub fn terminate_process_tree(_pid: u32) -> io::Result<()> {
    Ok(())
}

/// 플랫폼별 장시간 대기 하위 프로세스 생성 헬퍼 (단위 테스트용).
#[cfg(test)]
fn build_sleep_subprocess(seconds: u32) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("Start-Sleep -Seconds {seconds}"),
        ]);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("sleep");
        cmd.arg(seconds.to_string());
        cmd
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tempfile::TempDir;
    use tokio::sync::Notify;

    struct VecEventSink {
        events: Mutex<Vec<JobSnapshot>>,
    }

    impl VecEventSink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                events: Mutex::new(Vec::new()),
            })
        }

        fn snapshot_all(&self) -> Vec<JobSnapshot> {
            self.events.lock().expect("events poisoned").clone()
        }
    }

    impl JobEventSink for VecEventSink {
        fn emit(&self, snapshot: JobSnapshot) {
            self.events.lock().expect("events poisoned").push(snapshot);
        }
    }

    #[cfg(windows)]
    fn is_pid_running(pid: u32) -> bool {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match output {
            Ok(out) => String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()),
            Err(_) => false,
        }
    }

    #[cfg(unix)]
    fn is_pid_running(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[tokio::test]
    async fn streams_progress_and_runs_cleanup_hooks_on_completion() {
        let temp = TempDir::new().expect("temp dir");
        let runner = JobRunner::new(temp.path().to_path_buf());
        let sink = VecEventSink::new();
        let hook_ran = Arc::new(AtomicBool::new(false));
        let temp_file_slot: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));

        let hook_flag = hook_ran.clone();
        let file_slot = temp_file_slot.clone();

        let handle = runner
            .start_job("모의 작업", JobKind::General, sink.clone(), move |ctx| {
                Box::pin(async move {
                    let path = ctx.create_temp_file("work.tmp", b"temp-data")?;
                    assert!(path.is_file());
                    *file_slot.lock().expect("slot") = Some(path);

                    ctx.register_cleanup_hook(move || {
                        hook_flag.store(true, Ordering::SeqCst);
                    });

                    ctx.report_progress(50, "중간 처리 중");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    ctx.report_progress(90, "마무리 중");
                    Ok(())
                })
            })
            .expect("start job");

        let final_state = handle.join_handle.await.expect("join");
        assert_eq!(final_state.status, JobStatus::Completed);
        assert_eq!(final_state.progress, 100);
        assert!(hook_ran.load(Ordering::SeqCst));

        let created_file = temp_file_slot
            .lock()
            .expect("slot")
            .clone()
            .expect("temp file recorded");
        assert!(!created_file.exists());

        let events = sink.snapshot_all();
        assert!(events.iter().any(|e| e.progress == 50 && e.stage == "중간 처리 중"));
        assert_eq!(events.last().expect("last").status, JobStatus::Completed);
    }

    #[tokio::test]
    async fn cancel_terminates_subprocess_tree_cleans_temp_files_and_runs_cleanup_hook() {
        let temp = TempDir::new().expect("temp dir");
        let runner = JobRunner::new(temp.path().to_path_buf());
        let sink = VecEventSink::new();
        let hook_ran = Arc::new(AtomicBool::new(false));
        let child_pid_slot: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));
        let temp_file_slot: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
        let started = Arc::new(Notify::new());

        let hook_flag = hook_ran.clone();
        let pid_slot = child_pid_slot.clone();
        let file_slot = temp_file_slot.clone();
        let started_tx = started.clone();

        let handle = runner
            .start_job(
                "하위 프로세스 취소 검증",
                JobKind::AiInference,
                sink.clone(),
                move |ctx| {
                    Box::pin(async move {
                        let temp_file = ctx.create_temp_file("partial.wav", b"audio-bytes")?;
                        *file_slot.lock().expect("file slot") = Some(temp_file);

                        ctx.register_cleanup_hook(move || {
                            hook_flag.store(true, Ordering::SeqCst);
                        });

                        ctx.report_progress(25, "하위 프로세스 실행 중");

                        // 실제 하위 프로세스를 추적 목록에 등록하고 실행한다.
                        let mut cmd = build_sleep_subprocess(30);
                        cmd.stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null());
                        configure_command_for_tree_kill(&mut cmd);

                        let mut child = cmd
                            .spawn()
                            .map_err(|err| JobError::Subprocess(err.to_string()))?;
                        let pid = child.id().expect("child pid");
                        *pid_slot.lock().expect("pid slot") = Some(pid);
                        {
                            let mut tracked = ctx
                                .resources
                                .tracked_pids
                                .lock()
                                .expect("tracked_pids poisoned");
                            tracked.push(pid);
                        }
                        started_tx.notify_one();

                        tokio::select! {
                            _ = ctx.cancel_token().cancelled() => {
                                let _ = terminate_process_tree(pid);
                                let _ = child.kill().await;
                                let _ = child.wait().await;
                                Err(JobError::Cancelled)
                            }
                            status = child.wait() => {
                                status.map_err(|e| JobError::Subprocess(e.to_string()))?;
                                Ok(())
                            }
                        }
                    })
                },
            )
            .expect("start subprocess job");

        started.notified().await;
        let pid = child_pid_slot
            .lock()
            .expect("pid slot")
            .expect("recorded pid");
        assert!(is_pid_running(pid), "하위 프로세스가 실행 중이어야 합니다");

        runner.cancel_active_job().expect("cancel active job");
        let final_state = handle.join_handle.await.expect("join cancelled");

        assert_eq!(final_state.status, JobStatus::Cancelled);
        assert!(hook_ran.load(Ordering::SeqCst));
        assert!(
            !is_pid_running(pid),
            "취소 후 하위 프로세스(PID {pid})가 잔존하면 안 됩니다"
        );

        let created_file = temp_file_slot
            .lock()
            .expect("file slot")
            .clone()
            .expect("temp file recorded");
        assert!(!created_file.exists(), "취소 후 임시 파일이 삭제되어야 합니다");
        assert!(
            !temp.path().join("jobs").join(&final_state.job_id).exists(),
            "작업 전용 임시 디렉터리가 삭제되어야 합니다"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn shutdown_stops_subprocesses_and_deletes_temp_files_even_if_the_job_ignores_cancel() {
        for ignores_cancel in [false, true] {
            let temp = TempDir::new().expect("temp dir");
            let runner = JobRunner::new(temp.path().to_path_buf());
            let (pid_tx, pid_rx) = tokio::sync::oneshot::channel();

            runner
                .start_job(
                    "종료 정리 검증",
                    JobKind::AiInference,
                    Arc::new(NoopEventSink),
                    move |ctx| {
                        Box::pin(async move {
                            ctx.create_temp_file("partial.wav", b"audio-bytes")?;
                            let mut command = build_sleep_subprocess(30);
                            configure_command_for_tree_kill(&mut command);
                            let mut child = command
                                .spawn()
                                .map_err(|err| JobError::Subprocess(err.to_string()))?;
                            let pid = child.id().expect("child pid");
                            ctx.track_pid(pid);
                            let _ = pid_tx.send(pid);
                            tokio::select! {
                                _ = ctx.cancel_token().cancelled(), if !ignores_cancel => {}
                                _ = child.wait() => {}
                            }
                            Ok(())
                        })
                    },
                )
                .expect("start job");
            let pid = pid_rx.await.expect("child started");
            assert!(is_pid_running(pid));

            runner.shutdown();

            // Linux에서는 종료된 프로세스를 tokio가 회수할 때까지 PID가 잠시 남는다.
            let deadline = Instant::now() + Duration::from_secs(5);
            while is_pid_running(pid) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(!is_pid_running(pid), "ignores_cancel={ignores_cancel}");
            let left = fs::read_dir(temp.path().join("jobs")).map_or(0, Iterator::count);
            assert_eq!(left, 0, "ignores_cancel={ignores_cancel}");
        }
    }

    #[tokio::test]
    async fn rejects_concurrent_ai_and_general_jobs_and_serializes_ai_lock() {
        let temp = TempDir::new().expect("temp dir");
        let runner = JobRunner::new(temp.path().to_path_buf());
        let gate = Arc::new(Notify::new());
        let entered = Arc::new(Notify::new());

        let gate_rx = gate.clone();
        let entered_tx = entered.clone();

        let first = runner
            .start_job(
                "첫 번째 AI 작업",
                JobKind::AiInference,
                Arc::new(NoopEventSink),
                move |_ctx| {
                    Box::pin(async move {
                        entered_tx.notify_one();
                        gate_rx.notified().await;
                        Ok(())
                    })
                },
            )
            .expect("start first AI job");

        entered.notified().await;

        // AI 추론 작업이 실행 중일 때 추가 AI 작업은 AiInferenceBusy로 거부된다.
        let second_ai = runner.start_job(
            "두 번째 AI 작업",
            JobKind::AiInference,
            Arc::new(NoopEventSink),
            |_ctx| Box::pin(async { Ok(()) }),
        );
        assert!(matches!(second_ai, Err(JobError::AiInferenceBusy)));

        // 일반 작업도 단일 작업 실행기 규칙에 따라 AlreadyRunning으로 거부된다.
        let second_general = runner.start_job(
            "일반 작업",
            JobKind::General,
            Arc::new(NoopEventSink),
            |_ctx| Box::pin(async { Ok(()) }),
        );
        assert!(matches!(second_general, Err(JobError::AlreadyRunning { .. })));

        gate.notify_one();
        let first_final = first.join_handle.await.expect("join first");
        assert_eq!(first_final.status, JobStatus::Completed);

        // AI 락 직접 직렬화 검증: 두 동시 코루틴이 동시에 임계 구역에 진입하지 않는다.
        let active_in_critical = Arc::new(AtomicUsize::new(0));
        let max_concurrent = Arc::new(AtomicUsize::new(0));

        let mut tasks = Vec::new();
        for _ in 0..2 {
            let r = runner.clone();
            let active = active_in_critical.clone();
            let max_c = max_concurrent.clone();
            tasks.push(tokio::spawn(async move {
                let _guard = r.acquire_ai_lock().await;
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_c.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(30)).await;
                active.fetch_sub(1, Ordering::SeqCst);
            }));
        }

        for t in tasks {
            t.await.expect("serialized task");
        }
        assert_eq!(max_concurrent.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn runs_cleanup_hooks_and_deletes_temp_files_on_failure() {
        let temp = TempDir::new().expect("temp dir");
        let runner = JobRunner::new(temp.path().to_path_buf());
        let hook_ran = Arc::new(AtomicBool::new(false));
        let temp_file_slot: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));

        let hook_flag = hook_ran.clone();
        let file_slot = temp_file_slot.clone();

        let handle = runner
            .start_job("실패 작업", JobKind::General, Arc::new(NoopEventSink), move |ctx| {
                Box::pin(async move {
                    let path = ctx.create_temp_file("broken.tmp", b"bad")?;
                    *file_slot.lock().expect("slot") = Some(path);
                    ctx.register_cleanup_hook(move || {
                        hook_flag.store(true, Ordering::SeqCst);
                    });
                    Err(JobError::Execution("의도된 오류".to_string()))
                })
            })
            .expect("start failing job");

        let final_state = handle.join_handle.await.expect("join failing");
        assert_eq!(final_state.status, JobStatus::Failed);
        assert!(hook_ran.load(Ordering::SeqCst));
        assert!(
            !temp_file_slot
                .lock()
                .expect("slot")
                .as_ref()
                .expect("recorded")
                .exists()
        );
    }

    #[test]
    fn start_job_succeeds_when_called_from_non_tokio_thread() {
        let temp = TempDir::new().expect("temp dir");
        let runner = JobRunner::new(temp.path().to_path_buf());
        let sink = VecEventSink::new();

        let sink_for_thread = sink.clone();
        let handle = std::thread::spawn(move || {
            runner
                .start_job("비동기 외부 스레드 작업", JobKind::General, sink_for_thread, |ctx| {
                    Box::pin(async move {
                        ctx.report_progress(50, "실행 중");
                        Ok(())
                    })
                })
                .expect("start_job must not panic outside a tokio runtime")
        })
        .join()
        .expect("worker thread must not panic");

        let final_state = tauri::async_runtime::block_on(handle.join_handle)
            .expect("join spawned job");
        assert_eq!(final_state.status, JobStatus::Completed);
        assert_eq!(final_state.progress, 100);
        assert!(sink.snapshot_all().iter().any(|s| s.progress == 50));
    }
}
