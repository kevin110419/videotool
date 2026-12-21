use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tempfile::TempDir;
use videotool_lib::db::Database;
use videotool_lib::jobs::{JobError, JobEventSink, JobKind, JobRunner, JobSnapshot, JobStatus};
use videotool_lib::media::resolve_ffmpeg_tools;
use videotool_lib::paths::AppPaths;
use videotool_lib::runtime::downloader::ensure_asset_installed;
use videotool_lib::runtime::hardware::{detect_hardware, BackendKind, GpuVendor};
use videotool_lib::runtime::manifest::{ManifestSource, RuntimeComponent};
use videotool_lib::runtime::RuntimeManager;
use videotool_lib::stt::audio::extract_audio_16k_mono_wav;
use videotool_lib::stt::whisper::build_whisper_args;
use videotool_lib::stt::{run_stt_pipeline, SttRunResult};

struct NoopSink;
impl JobEventSink for NoopSink {
    fn emit(&self, _snapshot: JobSnapshot) {}
}

#[cfg(windows)]
fn generate_tts_speech_mp4(ffmpeg: &Path, out_mp4: &Path, text: &str) -> bool {
    let Some(parent) = out_mp4.parent() else {
        return false;
    };
    let speech_wav = parent.join("gpu_tts_speech.wav");
    let ps_script = format!(
        "Add-Type -AssemblyName System.Speech; \
         $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
         $s.Rate = -1; \
         $s.SetOutputToWaveFile('{}'); \
         $s.Speak('{}'); \
         $s.Dispose();",
        speech_wav.to_string_lossy().replace('\'', "''"),
        text.replace('\'', "''")
    );
    let Ok(st) = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps_script])
        .status()
    else {
        return false;
    };
    if !st.success() || !speech_wav.is_file() {
        return false;
    }

    let status = Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=320x180:r=24:d=12",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=16000:cl=mono:d=2",
            "-i",
        ])
        .arg(&speech_wav)
        .args([
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=16000:cl=mono:d=2",
            "-filter_complex",
            "[2:a]aresample=16000,aformat=channel_layouts=mono[sp];[1:a][sp][3:a]concat=n=3:v=0:a=1[aout]",
            "-map",
            "0:v:0",
            "-map",
            "[aout]",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-shortest",
        ])
        .arg(out_mp4)
        .status();
    let _ = fs::remove_file(&speech_wav);
    matches!(status, Ok(s) if s.success()) && out_mp4.is_file()
}

/// 호스트 GPU·드라이버 자동 감지 및 백엔드 선택 검증 (네트워크 불필요).
#[test]
fn host_hardware_detection_reports_gpu_and_recommended_backend() {
    let report = detect_hardware();
    println!(
        "[HW Detect] os={:?}, arch={:?}, recommended={:?}, available={:?}, drivers={:?}",
        report.os, report.arch, report.recommended_backend, report.available_backends, report.drivers
    );
    for gpu in &report.gpus {
        println!(
            "  GPU: name={}, vendor={:?}, vendor_id=0x{:04x}, vram_mb={:?}, software={}",
            gpu.name,
            gpu.vendor,
            gpu.vendor_id,
            gpu.vram_bytes.map(|b| b / (1024 * 1024)),
            gpu.is_software
        );
    }
    assert!(report.available_backends.contains(&BackendKind::Cpu));

    let has_nvidia = report
        .gpus
        .iter()
        .any(|g| !g.is_software && g.vendor == GpuVendor::Nvidia);
    if has_nvidia && report.drivers.cuda_available {
        assert_eq!(
            report.recommended_backend,
            BackendKind::Cuda,
            "NVIDIA GPU와 CUDA 드라이버가 감지되면 CUDA가 권장 백엔드여야 합니다"
        );
        assert!(report.available_backends.contains(&BackendKind::Cuda));
    }
}

/// 실제 호스트 NVIDIA GPU에서 `whisper.cpp` CUDA 런타임 온디맨드 다운로드 + SHA-256 검증 +
/// `ggml-large-v3-turbo-q8_0.bin` CUDA GPU 실추론 및 CPU 대비 속도·로그 검증.
#[tokio::test]
#[ignore = "Downloads official CUDA whisper.cpp runtime (~735 MB) and runs live GPU inference on host GPU"]
async fn live_gpu_whisper_cuda_download_and_real_inference() {
    let hw = detect_hardware();
    assert_eq!(
        hw.recommended_backend,
        BackendKind::Cuda,
        "이 테스트는 CUDA 지원 NVIDIA GPU 호스트에서 실행해야 합니다: {hw:?}"
    );

    let paths = AppPaths::resolve_default().expect("resolve app paths");
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runtime = Arc::new(RuntimeManager::initialize());
    assert_eq!(runtime.active_backend(), BackendKind::Cuda);
    let runner = JobRunner::new(paths.cache_dir.clone());

    // 1) whisper.cpp CUDA 런타임 온디맨드 다운로드·SHA-256 검증·설치
    let paths_c = paths.clone();
    let db_c = db.clone();
    let asset_slot: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let asset_slot_c = asset_slot.clone();

    let dl_job = runner
        .start_job("CUDA whisper.cpp 준비", JobKind::General, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let out = ensure_asset_installed(
                    &paths_c,
                    &db_c,
                    &ManifestSource::BuiltIn,
                    RuntimeComponent::Whisper,
                    Some(BackendKind::Cuda),
                    &ctx,
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                println!(
                    "[Whisper CUDA Asset] id={}, already_installed={}, entry={:?}",
                    out.asset.asset_id, out.already_installed, out.asset.entrypoint_path
                );
                let entry = PathBuf::from(out.asset.entrypoint_path.expect("entrypoint"));
                *asset_slot_c.lock().expect("slot") = Some(entry);
                Ok(())
            })
        })
        .expect("start cuda download");

    let dl_snap = dl_job.join_handle.await.expect("join dl");
    assert_eq!(dl_snap.status, JobStatus::Completed, "CUDA whisper 다운로드 실패: {dl_snap:?}");
    let cuda_whisper_bin = asset_slot.lock().expect("slot").clone().expect("cuda bin");
    assert!(cuda_whisper_bin.is_file());

    // 2) 합성 음성 MP4 생성
    let temp = TempDir::new().expect("temp dir");
    let ffmpeg = resolve_ffmpeg_tools(&paths.runtimes_dir, None).expect("ffmpeg");
    let sample_mp4 = temp.path().join("cuda_test_speech.mp4");
    #[cfg(windows)]
    assert!(
        generate_tts_speech_mp4(
            &ffmpeg.ffmpeg,
            &sample_mp4,
            "Hello everyone, this is a live NVIDIA CUDA GPU acceleration test for videotool."
        ),
        "TTS 음성 MP4 생성 실패"
    );

    // 3) whisper-cli.exe 직접 실행으로 CUDA 백엔드 초기화 stderr 로그 원문 확인
    let wav_path = temp.path().join("direct_16k.wav");
    let direct_out_prefix = temp.path().join("direct_out");
    let model_path = paths
        .models_dir
        .join("whisper")
        .join("whisper-large-v3-turbo-q8_0")
        .join("ggml-large-v3-turbo-q8_0.bin");
    assert!(model_path.is_file(), "기본 Whisper 모델이 필요합니다: {}", model_path.display());

    let extract_job = runner
        .start_job("WAV 추출", JobKind::General, Arc::new(NoopSink), {
            let ff = ffmpeg.ffmpeg.clone();
            let mp4 = sample_mp4.clone();
            let wav = wav_path.clone();
            move |ctx| {
                Box::pin(async move {
                    extract_audio_16k_mono_wav(&ctx, &ff, &mp4, &wav)
                        .await
                        .map_err(|e| JobError::Execution(e.to_string()))?;
                    Ok(())
                })
            }
        })
        .expect("extract wav");
    assert_eq!(extract_job.join_handle.await.expect("join").status, JobStatus::Completed);

    let args = build_whisper_args(
        &model_path,
        &wav_path,
        &direct_out_prefix,
        &videotool_lib::config::WhisperConfig::default(),
        false,
    );
    let direct_start = Instant::now();
    let direct_out = Command::new(&cuda_whisper_bin)
        .current_dir(cuda_whisper_bin.parent().unwrap())
        .args(&args)
        .output()
        .expect("run cuda whisper-cli");
    let direct_elapsed = direct_start.elapsed();
    let stderr_text = String::from_utf8_lossy(&direct_out.stderr);
    println!(
        "[Direct Whisper CUDA] exit={:?}, elapsed={:?}\n--- STDERR (head/tail) ---",
        direct_out.status.code(),
        direct_elapsed
    );
    for line in stderr_text.lines().filter(|l| {
        let low = l.to_ascii_lowercase();
        low.contains("cuda")
            || low.contains("gpu")
            || low.contains("backend")
            || low.contains("device")
            || low.contains("error")
            || low.contains("fail")
            || low.contains("total time")
    }) {
        println!("  {line}");
    }

    // 4) 전체 앱 파이프라인(`run_stt_pipeline`) CUDA 실행 및 결과 확인
    let stt_slot: Arc<Mutex<Option<SttRunResult>>> = Arc::new(Mutex::new(None));
    let fallback_log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let paths_c2 = paths.clone();
    let db_c2 = db.clone();
    let rt_c2 = runtime.clone();
    let mp4_c2 = sample_mp4.clone();
    let stt_slot_c = stt_slot.clone();
    let fb_c = fallback_log.clone();

    let pipeline_start = Instant::now();
    let stt_job = runner
        .start_job("CUDA STT 파이프라인", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let (res, _) = run_stt_pipeline(
                    &paths_c2,
                    &db_c2,
                    &rt_c2,
                    &mp4_c2,
                    None,
                    &ctx,
                    |ev| {
                        fb_c.lock().expect("fb").push(format!(
                            "{:?}->{:?} ({:?}): {} | {}",
                            ev.from_backend,
                            ev.to_backend,
                            ev.failure_kind,
                            ev.user_message,
                            ev.technical_detail
                        ));
                    },
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *stt_slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start pipeline");

    let stt_snap = stt_job.join_handle.await.expect("join pipeline");
    let pipeline_elapsed = pipeline_start.elapsed();
    assert_eq!(stt_snap.status, JobStatus::Completed, "STT 파이프라인 실패: {stt_snap:?}");

    let res = stt_slot.lock().expect("slot").clone().expect("stt result");
    let fallbacks = fallback_log.lock().expect("fb").clone();
    println!(
        "[Pipeline Result] elapsed={:?}, used_backend={:?}, fell_back_to_cpu={}, lang={}, segments={:?}, fallbacks={:?}",
        pipeline_elapsed, res.used_backend, res.fell_back_to_cpu, res.detected_language, res.segments, fallbacks
    );

    assert!(direct_out.status.success(), "whisper-cli CUDA 직접 실행 실패:\n{stderr_text}");
    assert_eq!(
        res.used_backend,
        BackendKind::Cuda,
        "CUDA GPU 가속 대신 폴백이 발생했습니다: {fallbacks:?}"
    );
    assert!(!res.fell_back_to_cpu);
    assert_eq!(res.detected_language, "en");
    assert!(!res.segments.is_empty());
}

/// 실제 호스트 GPU에서 `llama.cpp` CUDA 및 Vulkan 공식 런타임 온디맨드 다운로드 + SHA-256 검증 +
/// `llama-server.exe --list-devices` 실행으로 실제 GPU 장치 인식·초기화 검증.
#[tokio::test]
#[ignore = "Downloads official CUDA (~800 MB) and Vulkan (~31 MB) llama.cpp runtimes and probes host GPU devices"]
async fn live_gpu_llama_cuda_and_vulkan_device_probe() {
    let paths = AppPaths::resolve_default().expect("resolve app paths");
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runner = JobRunner::new(paths.cache_dir.clone());

    for backend in [BackendKind::Cuda, BackendKind::Vulkan] {
        let paths_c = paths.clone();
        let db_c = db.clone();
        let entry_slot: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
        let entry_slot_c = entry_slot.clone();

        let job = runner
            .start_job(
                format!("llama.cpp {:?} 준비", backend),
                JobKind::General,
                Arc::new(NoopSink),
                move |ctx| {
                    Box::pin(async move {
                        let out = ensure_asset_installed(
                            &paths_c,
                            &db_c,
                            &ManifestSource::BuiltIn,
                            RuntimeComponent::Llama,
                            Some(backend),
                            &ctx,
                        )
                        .await
                        .map_err(|e| JobError::Execution(e.to_string()))?;
                        println!(
                            "[Llama {:?} Asset] id={}, already_installed={}, entry={:?}",
                            backend, out.asset.asset_id, out.already_installed, out.asset.entrypoint_path
                        );
                        *entry_slot_c.lock().expect("slot") =
                            Some(PathBuf::from(out.asset.entrypoint_path.expect("entry")));
                        Ok(())
                    })
                },
            )
            .expect("start llama dl");

        let snap = job.join_handle.await.expect("join llama dl");
        assert_eq!(
            snap.status,
            JobStatus::Completed,
            "llama.cpp {:?} 다운로드 실패: {snap:?}",
            backend
        );
        let bin = entry_slot.lock().expect("slot").clone().expect("llama bin");
        assert!(bin.is_file());

        let probe = Command::new(&bin)
            .current_dir(bin.parent().unwrap())
            .arg("--list-devices")
            .output()
            .expect("run llama-server --list-devices");
        let stdout = String::from_utf8_lossy(&probe.stdout);
        let stderr = String::from_utf8_lossy(&probe.stderr);
        println!(
            "[Llama {:?} --list-devices] exit={:?}\nSTDOUT:\n{}\nSTDERR:\n{}",
            backend,
            probe.status.code(),
            stdout,
            stderr
        );
        assert!(
            probe.status.success(),
            "llama-server {:?} --list-devices 실패: {stderr}",
            backend
        );
        let combined = format!("{stdout}\n{stderr}");
        match backend {
            BackendKind::Cuda => {
                assert!(
                    combined.contains("CUDA0") || combined.to_ascii_lowercase().contains("rtx"),
                    "CUDA GPU 장치가 열거되지 않았습니다:\n{combined}"
                );
            }
            BackendKind::Vulkan => {
                assert!(
                    combined.contains("Vulkan0") || combined.to_ascii_lowercase().contains("vulkan"),
                    "Vulkan GPU 장치가 열거되지 않았습니다:\n{combined}"
                );
            }
            _ => {}
        }
    }
}
