use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use videotool_lib::config::{load_or_init_config, VadConfig, WhisperConfig};
use videotool_lib::db::Database;
use videotool_lib::jobs::{JobError, JobEventSink, JobKind, JobRunner, JobSnapshot, JobStatus};
use videotool_lib::paths::AppPaths;
use videotool_lib::runtime::RuntimeManager;
use videotool_lib::stt::audio::{write_wav_pcm_f32, STT_SAMPLE_RATE};
use videotool_lib::stt::vad::{build_compacted_audio, detect_speech_windows};
use videotool_lib::stt::whisper::{
    build_whisper_args, execute_whisper_cli, format_language_label, parse_whisper_json,
    WhisperExecError,
};
use videotool_lib::stt::{map_transcript_to_subtitles, run_stt_pipeline};
use videotool_lib::subtitle::{export_srt_file, import_srt_file};

struct NoopSink;
impl JobEventSink for NoopSink {
    fn emit(&self, _snapshot: JobSnapshot) {}
}

#[test]
fn exit_gate_config_external_edit_reflected_and_corrupted_recovered() {
    let temp = TempDir::new().expect("temp dir");
    let config_path = temp.path().join("config.toml");

    // 1. 초기 생성 확인
    let initial = load_or_init_config(&config_path).expect("init config");
    assert!(!initial.recovered);
    assert_eq!(initial.config.vad, VadConfig::default());
    assert_eq!(initial.config.whisper, WhisperConfig::default());

    // 2. 외부 텍스트 편집기 수정 시뮬레이션 후 재로드 시 추론 인자에 반영됨을 검증
    fs::write(
        &config_path,
        r#"
schema_version = 1

[general]
default_workspace = "stt"

[vad]
threshold = 0.62
min_speech_ms = 320
min_silence_ms = 650
speech_pad_ms = 180
max_speech_s = 20.0

[whisper]
threads = 4
beam_size = 3
best_of = 2
temperature = 0.15
no_speech_threshold = 0.72
entropy_threshold = 2.65
"#,
    )
    .expect("write externally edited config");

    let edited = load_or_init_config(&config_path).expect("reload edited config");
    assert!(!edited.recovered);
    assert_eq!(edited.config.vad.threshold, 0.62);
    assert_eq!(edited.config.vad.min_speech_ms, 320);
    assert_eq!(edited.config.vad.min_silence_ms, 650);
    assert_eq!(edited.config.vad.speech_pad_ms, 180);
    assert_eq!(edited.config.vad.max_speech_s, 20.0);

    let args = build_whisper_args(
        &PathBuf::from("model.bin"),
        &PathBuf::from("audio.wav"),
        &PathBuf::from("out"),
        &edited.config.whisper,
        false,
    );
    assert!(args.windows(2).any(|w| w == ["-t", "4"]));
    assert!(args.windows(2).any(|w| w == ["-bs", "3"]));
    assert!(args.windows(2).any(|w| w == ["-bo", "2"]));
    assert!(args.windows(2).any(|w| w == ["-tp", "0.15"]));
    assert!(args.windows(2).any(|w| w == ["-nth", "0.72"]));
    assert!(args.windows(2).any(|w| w == ["-et", "2.65"]));

    // 3. 잘못된 형식 입력 시 크래시 없이 백업 생성 후 기본값 자동 복구
    fs::write(&config_path, "invalid = [toml syntax").expect("write broken config");
    let recovered = load_or_init_config(&config_path).expect("recover broken config");
    assert!(recovered.recovered);
    assert!(!recovered.recovery_notes.is_empty());
    assert!(recovered.backup_path.expect("backup created").is_file());
    assert_eq!(recovered.config.vad, VadConfig::default());
    assert_eq!(recovered.config.whisper, WhisperConfig::default());
}

#[test]
fn exit_gate_vad_silence_filtering_and_srt_export_roundtrip() {
    let temp = TempDir::new().expect("temp dir");

    // 0~3.2s 무음, 3.2~6.4s 발화, 6.4~9.6s 무음
    let mut probs = vec![0.01f32; 300];
    for p in &mut probs[100..200] {
        *p = 0.91;
    }
    let total_ms = 9_600u64;
    let vad_cfg = VadConfig {
        speech_pad_ms: 100,
        ..VadConfig::default()
    };

    let windows = detect_speech_windows(&probs, total_ms, &vad_cfg);
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].start_ms, 3_100);
    assert_eq!(windows[0].end_ms, 6_500);

    let full_samples = vec![0.05f32; (STT_SAMPLE_RATE as usize) * 10];
    let (compacted, time_map) = build_compacted_audio(&full_samples, &windows);
    assert!(compacted.len() < full_samples.len());

    let raw_json = r#"{
        "result": { "language": "ko" },
        "transcription": [
            { "offsets": { "from": 100, "to": 2900 }, "text": "무음 구간 제거 후 인식된 한국어 문장" }
        ]
    }"#;
    let transcript = parse_whisper_json(raw_json).expect("parse transcript");
    assert_eq!(transcript.detected_language, "ko");
    assert_eq!(format_language_label("ko"), "한국어 (ko)");

    let subtitles = map_transcript_to_subtitles(&transcript, &time_map);
    assert_eq!(subtitles.len(), 1);
    assert_eq!(subtitles[0].start_ms, 3_200);
    assert_eq!(subtitles[0].end_ms, 6_000);

    // PRESET-02 (SRT, UTF-8 without BOM) 내보내기 및 재불러오기 무손실 확인
    let srt_path = temp.path().join("stt_result.srt");
    let exported = export_srt_file(&srt_path, &subtitles).expect("export srt");
    assert_eq!(exported.encoding, "utf-8");
    assert_eq!(exported.segment_count, 1);

    let raw_bytes = fs::read(&srt_path).expect("read exported srt");
    assert!(!raw_bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "UTF-8 BOM 없어야 함");

    let reimported = import_srt_file(&srt_path).expect("reimport srt");
    assert_eq!(reimported.segments.len(), 1);
    assert_eq!(reimported.segments[0].start_ms, 3_200);
    assert_eq!(reimported.segments[0].end_ms, 6_000);
    assert_eq!(
        reimported.segments[0].text,
        "무음 구간 제거 후 인식된 한국어 문장"
    );
}

#[tokio::test]
async fn exit_gate_cancel_stt_terminates_whisper_process_and_cleans_temp_wav() {
    let temp = TempDir::new().expect("temp dir");
    let runner = JobRunner::new(temp.path().to_path_buf());
    let temp_wav_slot: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let wav_slot_clone = temp_wav_slot.clone();

    // 장시간 대기하는 모의 whisper-cli 스크립트를 생성해 취소 시 프로세스 트리 종료 및 임시 WAV 정리 검증
    #[cfg(windows)]
    let fake_whisper = {
        let script = temp.path().join("fake-whisper-cli.cmd");
        fs::write(&script, "@echo off\r\nping -n 30 127.0.0.1 > nul\r\n").expect("write cmd");
        script
    };
    #[cfg(not(windows))]
    let fake_whisper = {
        use std::os::unix::fs::PermissionsExt;
        let script = temp.path().join("fake-whisper-cli.sh");
        fs::write(&script, "#!/bin/sh\nsleep 30\n").expect("write sh");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        script
    };

    let fake_model = temp.path().join("fake-model.bin");
    fs::write(&fake_model, b"model").expect("write fake model");

    let handle = runner
        .start_job("STT 취소 테스트", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let wav_path = ctx.temp_dir().join("stt_input_16k.wav");
                write_wav_pcm_f32(&wav_path, &[0.0f32; 1600], STT_SAMPLE_RATE)
                    .map_err(|e| JobError::Execution(e.to_string()))?;
                ctx.register_temp_path(wav_path.clone());
                *wav_slot_clone.lock().expect("slot") = Some(wav_path.clone());

                let out_prefix = ctx.temp_dir().join("out");
                match execute_whisper_cli(
                    &ctx,
                    &fake_whisper,
                    &fake_model,
                    &wav_path,
                    &out_prefix,
                    &WhisperConfig::default(),
                    true,
                    None,
                    50,
                    95,
                )
                .await
                {
                    Err(WhisperExecError::Cancelled) => Err(JobError::Cancelled),
                    Ok(_) => Ok(()),
                    Err(other) => Err(JobError::Execution(format!("{other:?}"))),
                }
            })
        })
        .expect("start stt cancel job");

    tokio::time::sleep(Duration::from_millis(250)).await;
    runner.cancel_active_job().expect("cancel stt job");

    let final_snapshot = handle.join_handle.await.expect("join cancelled stt");
    assert_eq!(final_snapshot.status, JobStatus::Cancelled);

    let created_wav = temp_wav_slot
        .lock()
        .expect("slot")
        .clone()
        .expect("temp wav created");
    assert!(
        !created_wav.exists(),
        "STT 취소 후 임시 WAV 파일이 즉시 삭제되어야 합니다"
    );
    assert!(
        !temp.path().join("jobs").join(&final_snapshot.job_id).exists(),
        "STT 작업 임시 디렉터리가 완전히 정리되어야 합니다"
    );
}

/// 실제 Silero VAD(ONNX Runtime CPU) + whisper.cpp + 다국어(한국어/영어) 샘플 영상 E2E 검증.
/// 환경 변수 `VIDEOTOOL_E2E_STT_MEDIA_KO` 및 `VIDEOTOOL_E2E_STT_MEDIA_EN`가 주어지면 실행한다.
#[tokio::test]
#[ignore]
async fn real_e2e_silero_vad_and_whisper_multilingual_auto_detect() {
    let paths = AppPaths::resolve_default().expect("resolve app paths");
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runtime = Arc::new(RuntimeManager::initialize());
    let runner = JobRunner::new(paths.cache_dir.clone());

    for (env_var, expected_lang) in [
        ("VIDEOTOOL_E2E_STT_MEDIA_KO", "ko"),
        ("VIDEOTOOL_E2E_STT_MEDIA_EN", "en"),
    ] {
        let Ok(media_raw) = std::env::var(env_var) else {
            panic!("Set {env_var} to a real sample video path before running this E2E test");
        };
        let media_path = PathBuf::from(&media_raw);
        let paths_c = paths.clone();
        let db_c = db.clone();
        let runtime_c = runtime.clone();
        let result_slot: Arc<Mutex<Option<videotool_lib::stt::SttRunResult>>> =
            Arc::new(Mutex::new(None));
        let slot_c = result_slot.clone();

        let job = runner
            .start_job(
                format!("Real E2E STT ({expected_lang})"),
                JobKind::AiInference,
                Arc::new(NoopSink),
                move |ctx| {
                    Box::pin(async move {
                        let (res, _) = run_stt_pipeline(
                            &paths_c,
                            &db_c,
                            &runtime_c,
                            &media_path,
                            None,
                            &ctx,
                            |_| {},
                        )
                        .await
                        .map_err(|e| JobError::Execution(e.to_string()))?;
                        *slot_c.lock().expect("slot") = Some(res);
                        Ok(())
                    })
                },
            )
            .expect("start real stt job");

        let snap = job.join_handle.await.expect("join");
        assert_eq!(snap.status, JobStatus::Completed, "STT job failed: {snap:?}");

        let res = result_slot.lock().expect("slot").clone().expect("stt result");
        println!(
            "[{expected_lang}] detected={} ({}), backend={:?}, fallback={}, vad_windows={}, speech={}ms/{}ms, segments={:?}",
            res.detected_language,
            res.detected_language_label,
            res.used_backend,
            res.fell_back_to_cpu,
            res.speech_windows_count,
            res.speech_duration_ms,
            res.total_audio_ms,
            res.segments
        );
        assert_eq!(res.detected_language, expected_lang);
        assert!(!res.segments.is_empty());
        assert!(res.speech_duration_ms < res.total_audio_ms);
        // 앞 3초 무음 구간에는 환각 자막이 생성되지 않고 발화 시작(약 2.5초 이후)부터 자막이 시작되어야 한다.
        assert!(
            res.segments[0].start_ms >= 2_400,
            "앞 3초 무음 구간 환각 억제 실패: {:?}",
            res.segments[0]
        );
    }
}
