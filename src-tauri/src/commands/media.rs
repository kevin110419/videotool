use crate::commands::jobs::{map_job_error, TauriJobEventSink};
use crate::commands::IpcResponse;
use crate::jobs::{JobError, JobEventSink, JobKind, JobSnapshot};
use crate::media::{
    downloader, export, ffprobe, proxy, resolve_ffmpeg_tools, strip::TimelineStrip, FfmpegTools, MediaError,
    MediaMetadata, PlaybackStrategy, ProxyPlan,
};
use crate::paths::canonical_local_path;
use crate::AppState;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, State};

pub const MEDIA_UPDATED_EVENT: &str = "media://updated";
pub const FFMPEG_READY_EVENT: &str = "media://ffmpeg-ready";
pub const EXPORT_COMPLETED_EVENT: &str = "media://export-completed";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FfmpegStatus {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ffmpeg_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ffprobe_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnsureFfmpegResult {
    pub already_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<JobSnapshot>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaLoadFailure {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadMediaResult {
    pub loaded: Vec<MediaMetadata>,
    pub failures: Vec<MediaLoadFailure>,
}

fn map_media_error<T: Serialize>(err: MediaError) -> IpcResponse<T> {
    let code = match &err {
        MediaError::FfmpegNotFound => "FFMPEG_NOT_FOUND",
        MediaError::FileNotFound(_) => "MEDIA_FILE_NOT_FOUND",
        MediaError::Io { .. } => "MEDIA_IO_FAILED",
        MediaError::FfprobeExec(_) => "FFPROBE_EXEC_FAILED",
        MediaError::FfprobeParse(_) => "FFPROBE_PARSE_FAILED",
        MediaError::NoVideoStream(_) => "MEDIA_NO_VIDEO_STREAM",
        MediaError::MediaNotFound(_) => "MEDIA_NOT_FOUND",
        MediaError::InvalidExportInput(_) => "EXPORT_INVALID_INPUT",
    };
    IpcResponse::err(code, err.to_string(), None)
}

fn resolve_tools_from_state(state: &AppState) -> Result<FfmpegTools, MediaError> {
    let configured_dir = {
        let cfg = state.config.lock().expect("config mutex poisoned");
        let dir = cfg.config.media.ffmpeg_dir.clone();
        if dir.is_empty() {
            None
        } else {
            Some(dir)
        }
    };
    resolve_ffmpeg_tools(&state.paths.runtimes_dir, configured_dir.as_deref())
}

#[tauri::command]
pub fn check_ffmpeg_status(state: State<'_, AppState>) -> IpcResponse<FfmpegStatus> {
    match resolve_tools_from_state(&state) {
        Ok(tools) => IpcResponse::ok(FfmpegStatus {
            available: true,
            ffmpeg_path: Some(tools.ffmpeg.to_string_lossy().into_owned()),
            ffprobe_path: Some(tools.ffprobe.to_string_lossy().into_owned()),
        }),
        Err(_) => IpcResponse::ok(FfmpegStatus {
            available: false,
            ffmpeg_path: None,
            ffprobe_path: None,
        }),
    }
}

#[tauri::command]
pub async fn ensure_ffmpeg_runtime(
    state: State<'_, AppState>,
    app: AppHandle,
    on_event: Channel<JobSnapshot>,
) -> Result<IpcResponse<EnsureFfmpegResult>, ()> {
    if resolve_tools_from_state(&state).is_ok() {
        return Ok(IpcResponse::ok(EnsureFfmpegResult {
            already_available: true,
            job: None,
        }));
    }

    let source = match downloader::FfmpegDownloadSource::default_for_current_platform() {
        Ok(src) => src,
        Err(msg) => return Ok(IpcResponse::err("FFMPEG_PLATFORM_UNSUPPORTED", msg, None)),
    };

    let sink: Arc<dyn JobEventSink> = Arc::new(TauriJobEventSink {
        app: app.clone(),
        channel: on_event,
    });
    let paths = state.paths.clone();

    let result = state.job_runner.start_job(
        "FFmpeg / FFprobe 온디맨드 다운로드",
        JobKind::General,
        sink,
        move |ctx| {
            Box::pin(async move {
                let installed =
                    downloader::download_and_install_ffmpeg_with_job(&ctx, &paths, &source).await?;
                let _ = app.emit(
                    FFMPEG_READY_EVENT,
                    FfmpegStatus {
                        available: true,
                        ffmpeg_path: Some(installed.ffmpeg.to_string_lossy().into_owned()),
                        ffprobe_path: Some(installed.ffprobe.to_string_lossy().into_owned()),
                    },
                );
                Ok(())
            })
        },
    );

    Ok(match result {
        Ok(handle) => IpcResponse::ok(EnsureFfmpegResult {
            already_available: false,
            job: Some(handle.initial_snapshot),
        }),
        Err(err) => map_job_error(err),
    })
}

#[tauri::command]
pub async fn load_media_files(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<IpcResponse<LoadMediaResult>, ()> {
    let tools = match resolve_tools_from_state(&state) {
        Ok(tools) => tools,
        Err(err) => return Ok(map_media_error(err)),
    };

    let mut loaded = Vec::new();
    let mut failures = Vec::new();

    for raw_path in paths {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            continue;
        }
        let canonical_path = canonical_local_path(Path::new(trimmed));

        match ffprobe::probe_media_file(&tools.ffprobe, &canonical_path).await {
            Ok(probed) => {
                let mut registered = state.media_registry.register_or_update(
                    canonical_path.clone(),
                    probed.modified_epoch_ms,
                    probed.metadata,
                );

                // 이미 캐시된 프록시가 디스크에 존재하면 즉시 연결하여 재변환을 건너뛴다.
                if registered.playback_strategy == PlaybackStrategy::NeedsProxy
                    && registered.proxy_plan != ProxyPlan::None
                {
                    let cached_path = proxy::compute_proxy_cache_path(
                        &state.paths.cache_dir,
                        &canonical_path,
                        registered.file_size_bytes,
                        probed.modified_epoch_ms,
                        registered.proxy_plan,
                    );
                    if cached_path
                        .metadata()
                        .map(|m| m.is_file() && m.len() > 0)
                        .unwrap_or(false)
                    {
                        let notice = proxy_ready_notice(registered.proxy_plan, true);
                        if let Some(updated) = state.media_registry.set_proxy(
                            &registered.id,
                            cached_path,
                            registered.proxy_plan,
                            notice,
                        ) {
                            registered = updated;
                        }
                    }
                }

                loaded.push(registered);
            }
            Err(err) => {
                failures.push(MediaLoadFailure {
                    path: trimmed.to_string(),
                    message: err.to_string(),
                });
            }
        }
    }

    Ok(IpcResponse::ok(LoadMediaResult { loaded, failures }))
}

#[tauri::command]
pub fn list_media_items(state: State<'_, AppState>) -> IpcResponse<Vec<MediaMetadata>> {
    IpcResponse::ok(state.media_registry.list())
}

#[tauri::command]
pub fn remove_media_item(state: State<'_, AppState>, media_id: String) -> IpcResponse<bool> {
    IpcResponse::ok(state.media_registry.remove(&media_id))
}

#[tauri::command]
pub async fn probe_media_keyframes(
    state: State<'_, AppState>,
    media_id: String,
) -> Result<IpcResponse<MediaMetadata>, ()> {
    Ok(match load_keyframes(&state, &media_id).await {
        Ok(metadata) => IpcResponse::ok(metadata),
        Err(err) => map_media_error(err),
    })
}

/// 키프레임을 아직 분석하지 않은 미디어만 분석해 메타데이터를 반환한다.
async fn load_keyframes(state: &AppState, media_id: &str) -> Result<MediaMetadata, MediaError> {
    let not_found = || MediaError::MediaNotFound(media_id.to_string());
    let entry = state.media_registry.get(media_id).ok_or_else(not_found)?;
    if entry.metadata.keyframes_loaded {
        return Ok(entry.metadata);
    }

    let tools = resolve_tools_from_state(state)?;
    let keyframes = ffprobe::probe_keyframes(&tools.ffprobe, &entry.source_path).await?;
    state
        .media_registry
        .set_keyframes(media_id, keyframes)
        .ok_or_else(not_found)
}

/// 타임라인에 표시할 썸네일과 파형을 반환한다. 다른 영상을 요청하면 이전 영상의 생성은 취소된다.
#[tauri::command]
pub async fn load_timeline_strip(
    state: State<'_, AppState>,
    media_id: String,
) -> Result<IpcResponse<TimelineStrip>, ()> {
    let Some(entry) = state.media_registry.get(&media_id) else {
        return Ok(map_media_error(MediaError::MediaNotFound(media_id)));
    };
    let tools = match resolve_tools_from_state(&state) {
        Ok(tools) => tools,
        Err(err) => return Ok(map_media_error(err)),
    };

    let loaded = state
        .strips
        .load(&tools.ffmpeg, &state.paths.cache_dir, &entry)
        .await;
    Ok(match loaded {
        Ok((thumbnails_path, strip)) => {
            state.media_registry.set_thumbnails(&media_id, thumbnails_path);
            IpcResponse::ok(strip)
        }
        Err(JobError::Cancelled) => IpcResponse::err("STRIP_CANCELLED", "취소되었습니다.", None),
        Err(err) => IpcResponse::err("STRIP_FAILED", err.to_string(), None),
    })
}

#[tauri::command]
pub async fn prepare_media_proxy(
    state: State<'_, AppState>,
    app: AppHandle,
    on_event: Channel<JobSnapshot>,
    media_id: String,
    force_transcode: Option<bool>,
) -> Result<IpcResponse<JobSnapshot>, ()> {
    let Some(entry) = state.media_registry.get(&media_id) else {
        return Ok(map_media_error(MediaError::MediaNotFound(media_id)));
    };

    let tools = match resolve_tools_from_state(&state) {
        Ok(tools) => tools,
        Err(err) => return Ok(map_media_error(err)),
    };

    let plan = proxy::select_fallback_proxy_plan(&entry.metadata, force_transcode.unwrap_or(false));
    let final_path = proxy::compute_proxy_cache_path(
        &state.paths.cache_dir,
        &entry.source_path,
        entry.metadata.file_size_bytes,
        entry.modified_epoch_ms,
        plan,
    );

    let sink: Arc<dyn JobEventSink> = Arc::new(TauriJobEventSink {
        app: app.clone(),
        channel: on_event,
    });

    let registry = state.media_registry.clone();
    let job_name = format!("미리보기 인코딩 준비 ({})", entry.metadata.file_name);
    let source_path = entry.source_path;
    let duration_sec = entry.metadata.duration_sec;

    let result = state
        .job_runner
        .start_job(job_name, JobKind::General, sink, move |ctx| {
            Box::pin(async move {
                let proxy_path = proxy::generate_proxy_with_job(
                    &ctx,
                    &tools.ffmpeg,
                    &source_path,
                    &final_path,
                    duration_sec,
                    plan,
                )
                .await?;

                let notice = proxy_ready_notice(plan, false);
                if let Some(updated) = registry.set_proxy(&media_id, proxy_path, plan, notice) {
                    let _ = app.emit(MEDIA_UPDATED_EVENT, updated);
                }

                Ok(())
            })
        });

    Ok(match result {
        Ok(handle) => IpcResponse::ok(handle.initial_snapshot),
        Err(err) => map_job_error(err),
    })
}

#[tauri::command]
pub async fn check_export_compatibility(
    state: State<'_, AppState>,
    clips: Vec<export::ExportCutClip>,
    mode: export::ExportMode,
) -> Result<IpcResponse<export::CompatibilityReport>, ()> {
    let tools = match resolve_tools_from_state(&state) {
        Ok(tools) => tools,
        Err(err) => return Ok(map_media_error(err)),
    };

    let mut resolved =
        match export::resolve_export_clips(&state.media_registry, &tools.ffmpeg, &clips).await {
            Ok(resolved) => resolved,
            Err(err) => return Ok(map_media_error(err)),
        };
    for clip in &mut resolved {
        if clip.copy_range.is_none() {
            // 키프레임을 읽지 못해도 정밀 재인코딩으로는 저장할 수 있으므로 오류로 처리하지 않는다.
            if let Ok(metadata) = load_keyframes(&state, &clip.metadata.id).await {
                clip.metadata = metadata;
            }
        }
    }
    Ok(IpcResponse::ok(export::check_stream_compatibility(&resolved, mode)))
}

#[tauri::command]
pub async fn start_export_job(
    state: State<'_, AppState>,
    app: AppHandle,
    on_event: Channel<JobSnapshot>,
    request: export::ExportRequest,
) -> Result<IpcResponse<JobSnapshot>, ()> {
    let output_dir_trimmed = request.output_dir.trim();
    if output_dir_trimmed.is_empty() {
        return Ok(map_media_error(MediaError::InvalidExportInput(
            "저장 폴더를 선택해 주세요.".to_string(),
        )));
    }

    let tools = match resolve_tools_from_state(&state) {
        Ok(tools) => tools,
        Err(err) => return Ok(map_media_error(err)),
    };

    let resolved = match export::resolve_export_clips(
        &state.media_registry,
        &tools.ffmpeg,
        &request.clips,
    )
    .await
    {
        Ok(resolved) => resolved,
        Err(err) => return Ok(map_media_error(err)),
    };

    let compat = export::check_stream_compatibility(&resolved, request.mode);
    let options = {
        let cfg = state.config.lock().expect("config mutex poisoned");
        cfg.config.export.clone()
    };
    let use_reencode = options.mode == export::EncodingMode::ReencodeMkv || !compat.compatible;
    if use_reencode && !request.allow_reencode {
        return Ok(IpcResponse::err(
            "EXPORT_INCOMPATIBLE_STREAMS",
            compat.summary,
            None,
        ));
    }

    let sink: Arc<dyn JobEventSink> = Arc::new(TauriJobEventSink {
        app: app.clone(),
        channel: on_event,
    });
    let output_dir = PathBuf::from(output_dir_trimmed);
    let mode = request.mode;
    let job_name = match (mode, use_reencode) {
        (export::ExportMode::Merge, false) => "무손실 영상 병합 저장",
        (export::ExportMode::Merge, true) => "정밀 재인코딩 영상 병합 저장 (MKV)",
        (export::ExportMode::IndividualCuts, _) => "개별 컷 일괄 저장",
    };

    let result = state
        .job_runner
        .start_job(job_name, JobKind::General, sink, move |ctx| {
            Box::pin(async move {
                let completed = export::run_export_with_job(
                    &ctx,
                    &tools.ffmpeg,
                    &resolved,
                    mode,
                    &output_dir,
                    use_reencode,
                    &options,
                )
                .await?;
                let _ = app.emit(EXPORT_COMPLETED_EVENT, completed);
                Ok(())
            })
        });

    Ok(match result {
        Ok(handle) => IpcResponse::ok(handle.initial_snapshot),
        Err(err) => map_job_error(err),
    })
}

fn proxy_ready_notice(plan: ProxyPlan, from_cache: bool) -> String {
    let mode = match plan {
        ProxyPlan::RemuxOnly => "MP4 리먹싱",
        ProxyPlan::RemuxAudioAac => "비디오 복사 + AAC 오디오 인코딩",
        ProxyPlan::TranscodeH264 | ProxyPlan::None => "H.264/AAC 인코딩",
    };
    if from_cache {
        format!("{mode}(캐시 재사용)으로 재생 중입니다. 원본 파일은 변경되지 않았습니다.")
    } else {
        format!("{mode}으로 재생 중입니다. 원본 파일은 변경되지 않았습니다.")
    }
}
