pub mod chunker;
pub mod server;

use crate::config::{load_or_init_config, TranslateConfig};
use crate::db::Database;
use crate::jobs::JobContext;
use crate::paths::AppPaths;
use crate::runtime::devices::GpuEnv;
use crate::runtime::downloader::ensure_asset_installed;
use crate::runtime::fallback::{
    classify_backend_failure, format_fallback_user_message, BackendFailureKind, FallbackEvent,
};
use crate::runtime::hardware::BackendKind;
use crate::runtime::manifest::{resolve_manifest_source, AssetRef, RuntimeComponent};
use crate::runtime::{RuntimeError, RuntimeManager};
use crate::subtitle::SubtitleSegment;
use chunker::{
    build_system_prompt, build_translation_json_schema, build_user_prompt, find_target_language,
    translate_all_chunks_with_split_retry, ChunkCallError, ChunkTranslationStats, TargetLanguage,
    DEFAULT_CHUNK_SIZE, DEFAULT_CONTEXT_AFTER, DEFAULT_CONTEXT_BEFORE, DEFAULT_TEMPERATURE,
    TARGET_LANGUAGES,
};
use serde::{Deserialize, Serialize};
use server::{LlamaServerGuard, ServerCallError};
use std::ops::Range;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslateInputSource {
    ExternalFile,
    SttSubtitles,
}

#[derive(Debug, Error)]
pub enum TranslateError {
    #[error("번역할 자막 세그먼트가 없습니다.")]
    EmptySubtitles,
    #[error("로컬 LLM 서버 실행 또는 통신 실패: {0}")]
    ServerExec(String),
    #[error("자막 번역 정합성 검증 실패: {0}")]
    Validation(String),
    #[error("필수 런타임 또는 LLM 모델 준비 실패: {0}")]
    Runtime(#[from] RuntimeError),
    #[error("파일 입출력 오류 ({path}): {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("자막 번역 작업이 사용자 요청으로 취소되었습니다.")]
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateRunResult {
    pub source: TranslateInputSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    pub target_language: String,
    pub target_language_label: String,
    pub segments: Vec<SubtitleSegment>,
    pub original_count: usize,
    pub chunk_count: usize,
    pub split_retry_count: usize,
    pub used_backend: BackendKind,
    pub fell_back_to_cpu: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_event: Option<FallbackEvent>,
    pub model_id: String,
}

/// 독립 로컬 LLM 자막 번역 파이프라인:
/// 1. 온디맨드 자산 준비 (`config.toml` `[translate]`의 모델 + 활성 백엔드 `llama.cpp` `llama-server`)
/// 2. `127.0.0.1` 동적 포트 + 일회성 세션 토큰으로 `llama-server` 기동
/// 3. `PRESET-06` Sliding Window 청킹 + JSON Schema 제약 디코딩 + 실패 청크 이분 분할 재시도
/// 4. GPU 초기화 실패·VRAM OOM·크래시 감지 시 `llama-server` 종료 후 CPU 백엔드(`-ngl 0`) 자동 폴백
/// 5. 번역 완료·실패·취소 즉시 `llama-server` 종료(VRAM 완전 회수) 및 세그먼트 ID·타임코드 100% 정합성 검증
///
/// `target_range`를 지정하면 그 범위만 번역하고, 나머지 자막은 문맥으로만 사용한다.
pub async fn run_translate_pipeline<F>(
    paths: &AppPaths,
    db: &Database,
    runtime: &RuntimeManager,
    input_segments: Vec<SubtitleSegment>,
    target_range: Option<Range<usize>>,
    source: TranslateInputSource,
    source_path: Option<String>,
    manifest_override: Option<&str>,
    ctx: &JobContext,
    mut on_fallback: F,
) -> Result<TranslateRunResult, TranslateError>
where
    F: FnMut(&FallbackEvent) + Send,
{
    ctx.check_cancelled().map_err(|_| TranslateError::Cancelled)?;
    let target = target_range.unwrap_or(0..input_segments.len());
    if target.is_empty() || target.end > input_segments.len() {
        return Err(TranslateError::EmptySubtitles);
    }

    // 1. 내장 config.toml 로드 (manifest_url 오버라이드 반영)
    ctx.report_progress(2, "내장 설정을 확인하는 중...");
    let config_load =
        load_or_init_config(&paths.config_file).map_err(|err| TranslateError::Io {
            path: paths.config_file.clone(),
            source: std::io::Error::other(err.to_string()),
        })?;
    runtime.apply_selection(&config_load.config.runtime);
    let manifest_source = resolve_manifest_source(
        manifest_override,
        config_load.config.runtime.manifest_url.as_deref(),
    );

    // 2. 선택한 로컬 LLM GGUF 모델 온디맨드 준비
    let options = config_load.config.translate;
    let language = find_target_language(&options.target_language).unwrap_or(TARGET_LANGUAGES[0]);
    ctx.report_progress(8, format!("번역 모델({})을 확인하는 중...", options.model));
    let model_outcome = ensure_asset_installed(
        paths,
        db,
        &manifest_source,
        AssetRef::Model(&options.model),
        ctx,
    )
    .await
    .map_err(map_runtime_err)?;

    // 3. 활성 백엔드용 llama.cpp 런타임 준비 (GPU 자산 부재 시 CPU 자동 폴백)
    let mut active_backend = runtime.active_backend();
    let mut fallback_event: Option<FallbackEvent> = None;

    ctx.report_progress(
        18,
        format!(
            "llama.cpp ({}) 런타임을 확인하는 중...",
            active_backend.display_name()
        ),
    );
    let llama_runtime_asset = match ensure_asset_installed(
        paths,
        db,
        &manifest_source,
        AssetRef::Runtime(RuntimeComponent::Llama, active_backend),
        ctx,
    )
    .await
    {
        Ok(outcome) => outcome.asset,
        Err(RuntimeError::AssetNotFound { .. }) if active_backend.is_gpu() => {
            let event = FallbackEvent {
                from_backend: active_backend,
                to_backend: BackendKind::Cpu,
                failure_kind: BackendFailureKind::RuntimeMissing,
                user_message: format_fallback_user_message(
                    active_backend,
                    BackendFailureKind::RuntimeMissing,
                ),
                technical_detail: format!(
                    "매니페스트에 {} 백엔드용 llama.cpp 패키지가 없어 CPU 백엔드로 전환했습니다.",
                    active_backend.display_name()
                ),
            };
            runtime.record_fallback(event.clone());
            on_fallback(&event);
            fallback_event = Some(event);
            active_backend = BackendKind::Cpu;

            ctx.report_progress(20, "CPU 백엔드용 llama.cpp 런타임을 준비하는 중...");
            ensure_asset_installed(
                paths,
                db,
                &manifest_source,
                AssetRef::Runtime(RuntimeComponent::Llama, BackendKind::Cpu),
                ctx,
            )
            .await
            .map_err(map_runtime_err)?
            .asset
        }
        Err(err) => return Err(map_runtime_err(err)),
    };

    let model_path = resolve_entrypoint_path(&model_outcome.asset)?;
    let mut llama_server_path = resolve_entrypoint_path(&llama_runtime_asset)?;

    // 4. llama-server 기동 및 청킹 번역 실행 (GPU 실패·OOM 시 CPU 자동 폴백)
    ctx.report_progress(
        25,
        format!(
            "로컬 LLM 서버({})를 기동하고 모델을 적재하는 중...",
            active_backend.display_name()
        ),
    );

    let attempt = execute_translation_on_server(
        ctx,
        &llama_server_path,
        &model_path,
        &input_segments,
        target.clone(),
        &options,
        language,
        !active_backend.is_gpu(),
        runtime.gpu_env(active_backend),
        28,
        96,
    )
    .await;

    let (translated_segments, stats) = match attempt {
        Ok(ok) => ok,
        Err(ChunkCallError::Cancelled) => return Err(TranslateError::Cancelled),
        Err(ChunkCallError::Validation(msg)) => return Err(TranslateError::Validation(msg)),
        Err(ChunkCallError::BackendFailure { exit_code, stderr }) if active_backend.is_gpu() => {
            let failure_kind = classify_backend_failure(exit_code, &stderr);
            let event = FallbackEvent {
                from_backend: active_backend,
                to_backend: BackendKind::Cpu,
                failure_kind,
                user_message: format_fallback_user_message(active_backend, failure_kind),
                technical_detail: if stderr.is_empty() {
                    format!("llama-server 종료 코드: {exit_code:?}")
                } else {
                    stderr
                },
            };
            runtime.record_fallback(event.clone());
            on_fallback(&event);
            fallback_event = Some(event);
            active_backend = BackendKind::Cpu;

            ctx.report_progress(
                28,
                "GPU 실행 실패로 CPU 백엔드에서 로컬 LLM 번역을 재시도합니다...",
            );
            if let Ok(cpu_outcome) = ensure_asset_installed(
                paths,
                db,
                &manifest_source,
                AssetRef::Runtime(RuntimeComponent::Llama, BackendKind::Cpu),
                ctx,
            )
            .await
            {
                if let Ok(cpu_bin) = resolve_entrypoint_path(&cpu_outcome.asset) {
                    llama_server_path = cpu_bin;
                }
            }

            execute_translation_on_server(
                ctx,
                &llama_server_path,
                &model_path,
                &input_segments,
                target.clone(),
                &options,
                language,
                true,
                None,
                32,
                96,
            )
            .await
            .map_err(|err| match err {
                ChunkCallError::Cancelled => TranslateError::Cancelled,
                ChunkCallError::Validation(msg) => TranslateError::Validation(msg),
                ChunkCallError::BackendFailure { exit_code, stderr } => {
                    TranslateError::ServerExec(if stderr.is_empty() {
                        format!("CPU 폴백 번역 실패 (종료 코드: {exit_code:?})")
                    } else {
                        format!("CPU 폴백 번역 실패: {stderr}")
                    })
                }
            })?
        }
        Err(ChunkCallError::BackendFailure { exit_code, stderr }) => {
            return Err(TranslateError::ServerExec(if stderr.is_empty() {
                format!("llama-server 실행 실패 (종료 코드: {exit_code:?})")
            } else {
                stderr
            }));
        }
    };

    ctx.report_progress(100, "자막 번역이 완료되었으며 LLM 서버를 종료했습니다.");
    Ok(TranslateRunResult {
        source,
        source_path,
        target_language: language.code.to_string(),
        target_language_label: language.label.to_string(),
        original_count: target.len(),
        segments: translated_segments,
        chunk_count: stats.initial_chunk_count,
        split_retry_count: stats.split_retry_count,
        used_backend: active_backend,
        fell_back_to_cpu: fallback_event.is_some(),
        fallback_event,
        model_id: model_outcome.asset.asset_id,
    })
}

/// 지정된 `llama-server` 바이너리와 모델 파일로 서버를 기동해 전체 세그먼트를 번역하고,
/// 종료·오류·취소 시 반드시 서버 프로세스를 종료해 VRAM을 회수한다.
pub async fn execute_translation_on_server(
    ctx: &JobContext,
    llama_server_path: &Path,
    model_path: &Path,
    input_segments: &[SubtitleSegment],
    target: Range<usize>,
    options: &TranslateConfig,
    language: TargetLanguage,
    force_cpu: bool,
    gpu_env: Option<GpuEnv>,
    progress_start: u8,
    progress_end: u8,
) -> Result<(Vec<SubtitleSegment>, ChunkTranslationStats), ChunkCallError> {
    let server = LlamaServerGuard::start(ctx, llama_server_path, model_path, force_cpu, gpu_env)
        .await
        .map_err(map_server_err)?;

    let server_cell = tokio::sync::Mutex::new(server);
    let system_prompt = build_system_prompt(language.prompt_name, options.style, options.max_line_chars);
    let span = u16::from(progress_end.saturating_sub(progress_start));

    ctx.report_progress(
        progress_start,
        format!(
            "로컬 LLM 자막 번역을 시작합니다 (총 {}개 세그먼트)...",
            target.len()
        ),
    );

    let outcome = translate_all_chunks_with_split_retry(
        input_segments,
        target,
        DEFAULT_CHUNK_SIZE,
        DEFAULT_CONTEXT_BEFORE,
        DEFAULT_CONTEXT_AFTER,
        |chunk| {
            let sys = system_prompt.clone();
            let user = build_user_prompt(&chunk, language.prompt_name);
            let schema = build_translation_json_schema(chunk.items.len());
            let server_ref = &server_cell;
            async move {
                let mut guard = server_ref.lock().await;
                guard
                    .chat_completion(&sys, &user, schema, DEFAULT_TEMPERATURE)
                    .await
                    .map_err(map_server_err)
            }
        },
        |done, total| {
            let pct = progress_start
                .saturating_add(((done * usize::from(span)) / total.max(1)) as u8)
                .min(progress_end);
            ctx.report_progress(
                pct,
                format!("로컬 LLM 자막 번역 중... ({done}/{total} 세그먼트)"),
            );
        },
    )
    .await;

    // 성공·실패·취소와 무관하게 llama-server를 명시적으로 즉시 종료해 VRAM을 완전 회수한다.
    server_cell.into_inner().shutdown().await;

    outcome
}

fn resolve_entrypoint_path(
    asset: &crate::runtime::inventory::InstalledAsset,
) -> Result<PathBuf, TranslateError> {
    if let Some(entry) = asset.entrypoint_path.as_deref() {
        let path = PathBuf::from(entry);
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(TranslateError::Runtime(RuntimeError::Archive(format!(
        "설치된 자산 '{}'의 진입 파일을 찾을 수 없습니다.",
        asset.asset_id
    ))))
}

fn map_runtime_err(err: RuntimeError) -> TranslateError {
    match err {
        RuntimeError::Cancelled => TranslateError::Cancelled,
        other => TranslateError::Runtime(other),
    }
}

fn map_server_err(err: ServerCallError) -> ChunkCallError {
    match err {
        ServerCallError::Cancelled => ChunkCallError::Cancelled,
        ServerCallError::BackendFailure { exit_code, stderr } => {
            ChunkCallError::BackendFailure { exit_code, stderr }
        }
        ServerCallError::InvalidResponse(msg) => ChunkCallError::Validation(msg),
    }
}
