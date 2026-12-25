pub mod audio;
pub mod vad;
pub mod whisper;

use crate::config::load_or_init_config;
use crate::db::Database;
use crate::jobs::{JobContext, JobError};
use crate::media::downloader::{download_and_install_ffmpeg_with_job, FfmpegDownloadSource};
use crate::media::resolve_ffmpeg_tools;
use crate::paths::AppPaths;
use crate::runtime::downloader::ensure_asset_installed;
use crate::runtime::fallback::{
    classify_backend_failure, format_fallback_user_message, BackendFailureKind, FallbackEvent,
};
use crate::runtime::hardware::BackendKind;
use crate::runtime::manifest::{
    resolve_manifest_source, AssetRef, ManifestSource, RuntimeComponent,
    DEFAULT_SILERO_VAD_MODEL_ID,
};
use crate::runtime::{RuntimeError, RuntimeManager};
use crate::subtitle::SubtitleSegment;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SttError {
    #[error("입력 동영상 파일을 찾을 수 없습니다: {0}")]
    MediaFileNotFound(String),
    #[error("동영상 파일에 오디오 스트림이 없어 STT를 실행할 수 없습니다: {0}")]
    NoAudioStream(String),
    #[error("오디오 추출(16kHz WAV) 실패: {0}")]
    AudioExtract(String),
    #[error("Silero VAD 전처리 실패: {0}")]
    Vad(String),
    #[error("Whisper STT 실행 실패: {0}")]
    WhisperExec(String),
    #[error("Whisper 출력 파싱 실패: {0}")]
    WhisperParse(String),
    #[error("필수 런타임 또는 모델 준비 실패: {0}")]
    Runtime(#[from] RuntimeError),
    #[error("파일 입출력 오류 ({path}): {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("STT 작업이 사용자 요청으로 취소되었습니다.")]
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SttRunResult {
    pub media_path: String,
    pub detected_language: String,
    pub detected_language_label: String,
    pub segments: Vec<SubtitleSegment>,
    pub vad_enabled: bool,
    pub speech_windows_count: usize,
    pub speech_duration_ms: u64,
    pub total_audio_ms: u64,
    pub used_backend: BackendKind,
    pub fell_back_to_cpu: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_event: Option<FallbackEvent>,
    pub model_id: String,
    pub config_recovered: bool,
    pub config_recovery_notes: Vec<String>,
}

/// 독립 STT 파이프라인:
/// 1. 내장 `config.toml` 최신 로드(외부 편집 즉시 반영 및 손상 시 기본값 자동 복구)
/// 2. FFmpeg / ONNX Runtime(CPU) / Silero VAD / 선택한 Whisper 모델 / `whisper.cpp` 온디맨드 준비
/// 3. 16kHz mono WAV 오디오 추출
/// 4. Silero VAD(ONNX Runtime CPU) 무음 제거 및 발화 구간 타임스탬프 매핑(VAD를 끄면 전체 음성 사용)
/// 5. `whisper-cli` 실행(언어 자동 인식 또는 수동 지정, GPU 실패 시 CPU 자동 폴백)
/// 6. 원본 타임라인 기준 `SubtitleSegment` 목록 반환
pub async fn run_stt_pipeline<F>(
    paths: &AppPaths,
    db: &Database,
    runtime: &RuntimeManager,
    media_path: &Path,
    manifest_override: Option<&str>,
    ctx: &JobContext,
    mut on_fallback: F,
) -> Result<(SttRunResult, crate::config::ConfigLoadResult), SttError>
where
    F: FnMut(&FallbackEvent) + Send,
{
    ctx.check_cancelled().map_err(|_| SttError::Cancelled)?;

    if !media_path.is_file() {
        return Err(SttError::MediaFileNotFound(
            media_path.to_string_lossy().into_owned(),
        ));
    }

    // 1. 매 실행마다 내장 config.toml을 디스크에서 다시 읽어 외부 편집 변경값을 즉시 반영한다.
    ctx.report_progress(2, "내장 설정 파일(config.toml)을 불러오는 중...");
    let config_load = load_or_init_config(&paths.config_file).map_err(|err| SttError::Io {
        path: paths.config_file.clone(),
        source: std::io::Error::other(err.to_string()),
    })?;
    let app_config = config_load.config.clone();
    runtime.apply_selection(&app_config.runtime);
    let manifest_source = resolve_manifest_source(
        manifest_override,
        app_config.runtime.manifest_url.as_deref(),
    );

    // 2. FFmpeg 준비 (미설치 시 온디맨드 다운로드)
    ctx.report_progress(5, "FFmpeg 실행 도구를 확인하는 중...");
    let ffmpeg_tools = match resolve_ffmpeg_tools(
        &paths.runtimes_dir,
        Some(app_config.media.ffmpeg_dir.as_str()),
    ) {
        Ok(tools) => tools,
        Err(_) => {
            ctx.report_progress(6, "FFmpeg 런타임을 온디맨드 다운로드하는 중...");
            let source = FfmpegDownloadSource::default_for_current_platform()
                .map_err(SttError::AudioExtract)?;
            download_and_install_ffmpeg_with_job(ctx, paths, &source)
                .await
                .map_err(|err| match err {
                    JobError::Cancelled => SttError::Cancelled,
                    other => SttError::AudioExtract(other.to_string()),
                })?
        }
    };

    // 3. ONNX Runtime(CPU) + Silero VAD 모델(VAD를 쓰는 경우) + 선택한 Whisper 모델 온디맨드 준비
    let vad_files = if app_config.vad.enabled {
        ctx.report_progress(10, "ONNX Runtime(CPU) 자산을 확인하는 중...");
        let ort_asset = ensure_asset_installed(
            paths,
            db,
            &manifest_source,
            AssetRef::Runtime(RuntimeComponent::Ort, BackendKind::Cpu),
            ctx,
        )
        .await
        .map_err(map_runtime_err)?;

        ctx.report_progress(16, "Silero VAD ONNX 모델을 확인하는 중...");
        let vad_asset = ensure_asset_installed(
            paths,
            db,
            &manifest_source,
            AssetRef::Model(DEFAULT_SILERO_VAD_MODEL_ID),
            ctx,
        )
        .await
        .map_err(map_runtime_err)?;
        Some((
            resolve_entrypoint_path(&ort_asset.asset)?,
            resolve_entrypoint_path(&vad_asset.asset)?,
        ))
    } else {
        None
    };

    ctx.report_progress(22, "Whisper GGML 모델을 확인하는 중...");
    let whisper_model_asset = ensure_asset_installed(
        paths,
        db,
        &manifest_source,
        AssetRef::Model(&app_config.whisper.model),
        ctx,
    )
    .await
    .map_err(map_runtime_err)?;

    // 4. 활성 백엔드용 whisper.cpp 런타임 준비 (GPU 자산 부재 시 CPU 자동 폴백)
    let mut active_backend = runtime.whisper_backend();
    let mut fallback_event: Option<FallbackEvent> = None;

    ctx.report_progress(
        30,
        format!(
            "whisper.cpp ({}) 런타임을 확인하는 중...",
            active_backend.display_name()
        ),
    );
    let mut whisper_cli_path = if let Some(cli) = runtime.bundled_whisper_cli(active_backend) {
        cli
    } else {
        let whisper_runtime_asset = match ensure_asset_installed(
            paths,
            db,
            &manifest_source,
            AssetRef::Runtime(RuntimeComponent::Whisper, active_backend),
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
                        "매니페스트에 {} 백엔드용 whisper.cpp 패키지가 없어 CPU 백엔드로 전환했습니다.",
                        active_backend.display_name()
                    ),
                };
                runtime.record_fallback(event.clone());
                on_fallback(&event);
                fallback_event = Some(event);
                active_backend = BackendKind::Cpu;

                ctx.report_progress(32, "CPU 백엔드용 whisper.cpp 런타임을 준비하는 중...");
                ensure_asset_installed(
                    paths,
                    db,
                    &manifest_source,
                    AssetRef::Runtime(RuntimeComponent::Whisper, BackendKind::Cpu),
                    ctx,
                )
                .await
                .map_err(map_runtime_err)?
                .asset
            }
            Err(err) => return Err(map_runtime_err(err)),
        };
        resolve_entrypoint_path(&whisper_runtime_asset)?
    };
    let whisper_model_path = resolve_entrypoint_path(&whisper_model_asset.asset)?;

    // 5. FFmpeg 16kHz mono PCM WAV 추출 (임시 작업 디렉터리)
    ctx.report_progress(38, "동영상에서 16kHz 모노 오디오를 추출하는 중...");
    let raw_wav_path = ctx.temp_dir().join("stt_input_16k.wav");
    ctx.register_temp_path(raw_wav_path.clone());
    audio::extract_audio_16k_mono_wav(ctx, &ffmpeg_tools.ffmpeg, media_path, &raw_wav_path).await?;

    // 6. Silero VAD(ONNX Runtime CPU) 전처리
    ctx.report_progress(45, "음성 구간을 준비하는 중...");
    let vad_config = app_config.vad.clone();
    let cancel_for_vad = ctx.cancel_token().clone();
    let ctx_for_vad = ctx.clone();
    let raw_wav_for_vad = raw_wav_path.clone();
    let compacted_wav_path = ctx.temp_dir().join("stt_vad_compacted.wav");
    ctx.register_temp_path(compacted_wav_path.clone());
    let compacted_wav_for_vad = compacted_wav_path.clone();

    let (speech_windows_count, total_audio_ms, time_map) =
        tokio::task::spawn_blocking(move || -> Result<(usize, u64, vad::CompactedTimeMap), SttError> {
            let samples = audio::read_wav_pcm_f32(&raw_wav_for_vad)?;
            let total_ms = ((samples.len() as u64) * 1000) / u64::from(audio::STT_SAMPLE_RATE);
            let windows = match &vad_files {
                Some((ort_dylib_path, vad_model_path)) => {
                    let probs = vad::score_frames_with_silero_vad(
                        ort_dylib_path,
                        vad_model_path,
                        &samples,
                        &cancel_for_vad,
                        |done, total| {
                            let pct = 45 + ((done.saturating_mul(10)) / total.max(1)).min(10) as u8;
                            ctx_for_vad
                                .report_progress(pct, "Silero VAD로 발화 구간을 분석하는 중...");
                        },
                    )?;
                    vad::detect_speech_windows(&probs, total_ms, &vad_config)
                }
                None if total_ms > 0 => vec![vad::SpeechWindow {
                    start_ms: 0,
                    end_ms: total_ms,
                }],
                None => Vec::new(),
            };
            if windows.is_empty() {
                return Ok((0, total_ms, vad::CompactedTimeMap::default()));
            }

            let (compacted_samples, map) = vad::build_compacted_audio(&samples, &windows);
            audio::write_wav_pcm_f32(&compacted_wav_for_vad, &compacted_samples, audio::STT_SAMPLE_RATE)?;
            Ok((windows.len(), total_ms, map))
        })
        .await
        .map_err(|err| SttError::Vad(format!("VAD 작업 스레드 오류: {err}")))??;

    // 발화 구간이 전혀 없으면 환각 문장 없이 빈 자막으로 정상 종료한다.
    if speech_windows_count == 0 {
        ctx.report_progress(100, "발화 구간이 감지되지 않아 STT를 완료했습니다.");
        let result = SttRunResult {
            media_path: media_path.to_string_lossy().into_owned(),
            detected_language: "unknown".to_string(),
            detected_language_label: whisper::format_language_label("unknown"),
            segments: Vec::new(),
            vad_enabled: app_config.vad.enabled,
            speech_windows_count: 0,
            speech_duration_ms: 0,
            total_audio_ms,
            used_backend: active_backend,
            fell_back_to_cpu: fallback_event.is_some(),
            fallback_event,
            model_id: whisper_model_asset.asset.asset_id,
            config_recovered: config_load.recovered,
            config_recovery_notes: config_load.recovery_notes.clone(),
        };
        return Ok((result, config_load));
    }

    // 7. whisper.cpp 사이드카 실행 (언어 자동 인식 + GPU 실패 시 CPU 자동 폴백)
    ctx.report_progress(
        56,
        format!(
            "Whisper ({}) 음성 인식을 시작합니다...",
            active_backend.display_name()
        ),
    );
    let output_prefix = ctx.temp_dir().join("whisper_output");
    ctx.register_temp_path(PathBuf::from(format!(
        "{}.json",
        output_prefix.to_string_lossy()
    )));

    let transcript = match whisper::execute_whisper_cli(
        ctx,
        &whisper_cli_path,
        &whisper_model_path,
        &compacted_wav_path,
        &output_prefix,
        &app_config.whisper,
        !active_backend.is_gpu(),
        runtime.gpu_env(active_backend),
        56,
        96,
    )
    .await
    {
        Ok(tr) => tr,
        Err(whisper::WhisperExecError::Cancelled) => return Err(SttError::Cancelled),
        Err(whisper::WhisperExecError::ProcessFailed { exit_code, stderr })
            if active_backend.is_gpu() =>
        {
            let failure_kind = classify_backend_failure(exit_code, &stderr);
            let event = FallbackEvent {
                from_backend: active_backend,
                to_backend: BackendKind::Cpu,
                failure_kind,
                user_message: format_fallback_user_message(active_backend, failure_kind),
                technical_detail: if stderr.is_empty() {
                    format!("whisper-cli 종료 코드: {exit_code:?}")
                } else {
                    stderr
                },
            };
            runtime.record_fallback(event.clone());
            on_fallback(&event);
            fallback_event = Some(event);
            active_backend = BackendKind::Cpu;

            ctx.report_progress(60, "GPU 실행 실패로 CPU 백엔드에서 Whisper를 재실행합니다...");
            if let Ok(cpu_outcome) = ensure_asset_installed(
                paths,
                db,
                &manifest_source,
                AssetRef::Runtime(RuntimeComponent::Whisper, BackendKind::Cpu),
                ctx,
            )
            .await
            {
                if let Ok(cpu_cli) = resolve_entrypoint_path(&cpu_outcome.asset) {
                    whisper_cli_path = cpu_cli;
                }
            }

            let cpu_prefix = ctx.temp_dir().join("whisper_output_cpu");
            ctx.register_temp_path(PathBuf::from(format!(
                "{}.json",
                cpu_prefix.to_string_lossy()
            )));
            whisper::execute_whisper_cli(
                ctx,
                &whisper_cli_path,
                &whisper_model_path,
                &compacted_wav_path,
                &cpu_prefix,
                &app_config.whisper,
                true,
                None,
                62,
                96,
            )
            .await
            .map_err(|err| match err {
                whisper::WhisperExecError::Cancelled => SttError::Cancelled,
                whisper::WhisperExecError::ProcessFailed { exit_code, stderr } => {
                    SttError::WhisperExec(if stderr.is_empty() {
                        format!("CPU 폴백 실행 실패 (종료 코드: {exit_code:?})")
                    } else {
                        format!("CPU 폴백 실행 실패: {stderr}")
                    })
                }
                whisper::WhisperExecError::OutputRead(msg) => SttError::WhisperParse(msg),
            })?
        }
        Err(whisper::WhisperExecError::ProcessFailed { exit_code, stderr }) => {
            return Err(SttError::WhisperExec(if stderr.is_empty() {
                format!("whisper-cli 종료 코드: {exit_code:?}")
            } else {
                stderr
            }));
        }
        Err(whisper::WhisperExecError::OutputRead(msg)) => {
            return Err(SttError::WhisperParse(msg));
        }
    };

    // 8. 압축 VAD 오디오 타임스탬프를 원본 영상 타임스탬프로 역매핑해 자막 세그먼트 생성
    ctx.report_progress(98, "자막 세그먼트 타임코드를 매핑하는 중...");
    let segments = map_transcript_to_subtitles(&transcript, &time_map);
    let speech_duration_ms = time_map.total_speech_ms();
    let detected_language_label = whisper::format_language_label(&transcript.detected_language);

    ctx.report_progress(100, "STT 자막 생성이 완료되었습니다.");
    let result = SttRunResult {
        media_path: media_path.to_string_lossy().into_owned(),
        detected_language: transcript.detected_language,
        detected_language_label,
        segments,
        vad_enabled: app_config.vad.enabled,
        speech_windows_count,
        speech_duration_ms,
        total_audio_ms,
        used_backend: active_backend,
        fell_back_to_cpu: fallback_event.is_some(),
        fallback_event,
        model_id: whisper_model_asset.asset.asset_id,
        config_recovered: config_load.recovered,
        config_recovery_notes: config_load.recovery_notes.clone(),
    };

    Ok((result, config_load))
}

/// Whisper 출력 세그먼트의 타임스탬프를 VAD 역매핑 테이블을 통해 원본 미디어 타임코드로 변환한다.
pub fn map_transcript_to_subtitles(
    transcript: &whisper::WhisperTranscript,
    time_map: &vad::CompactedTimeMap,
) -> Vec<SubtitleSegment> {
    transcript
        .segments
        .iter()
        .enumerate()
        .map(|(idx, seg)| {
            let (start_ms, end_ms) = time_map.map_range(seg.start_ms, seg.end_ms);
            SubtitleSegment {
                id: format!("stt-{}", idx + 1),
                start_ms,
                end_ms,
                text: seg.text.clone(),
            }
        })
        .collect()
}

fn resolve_entrypoint_path(
    asset: &crate::runtime::inventory::InstalledAsset,
) -> Result<PathBuf, SttError> {
    if let Some(entry) = asset.entrypoint_path.as_deref() {
        let path = PathBuf::from(entry);
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(SttError::Runtime(RuntimeError::Archive(format!(
        "설치된 자산 '{}'의 진입 파일을 찾을 수 없습니다.",
        asset.asset_id
    ))))
}

fn map_runtime_err(err: RuntimeError) -> SttError {
    match err {
        RuntimeError::Cancelled => SttError::Cancelled,
        other => SttError::Runtime(other),
    }
}

/// 매니페스트 소스 해석 헬퍼 (외부 테스트/진단용)
pub fn resolve_stt_manifest_source(
    explicit_override: Option<&str>,
    config_manifest_url: Option<&str>,
) -> ManifestSource {
    resolve_manifest_source(explicit_override, config_manifest_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stt::vad::{CompactedSpan, CompactedTimeMap};
    use crate::stt::whisper::{WhisperRawSegment, WhisperTranscript};

    #[test]
    fn maps_whisper_transcript_into_subtitle_segments_with_original_timestamps() {
        let map = CompactedTimeMap {
            spans: vec![
                CompactedSpan {
                    compacted_start_ms: 0,
                    compacted_end_ms: 2_000,
                    original_start_ms: 5_000,
                    original_end_ms: 7_000,
                },
                CompactedSpan {
                    compacted_start_ms: 2_320,
                    compacted_end_ms: 4_320,
                    original_start_ms: 15_000,
                    original_end_ms: 17_000,
                },
            ],
        };
        let transcript = WhisperTranscript {
            detected_language: "ko".to_string(),
            segments: vec![
                WhisperRawSegment {
                    start_ms: 100,
                    end_ms: 1_800,
                    text: "첫 번째 문장".to_string(),
                },
                WhisperRawSegment {
                    start_ms: 2_420,
                    end_ms: 4_120,
                    text: "두 번째 문장".to_string(),
                },
            ],
        };

        let subtitles = map_transcript_to_subtitles(&transcript, &map);
        assert_eq!(subtitles.len(), 2);
        assert_eq!(subtitles[0].id, "stt-1");
        assert_eq!(subtitles[0].start_ms, 5_100);
        assert_eq!(subtitles[0].end_ms, 6_800);
        assert_eq!(subtitles[0].text, "첫 번째 문장");

        assert_eq!(subtitles[1].id, "stt-2");
        assert_eq!(subtitles[1].start_ms, 15_100);
        assert_eq!(subtitles[1].end_ms, 16_800);
        assert_eq!(subtitles[1].text, "두 번째 문장");
    }
}
