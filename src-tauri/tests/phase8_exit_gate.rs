use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessesToUpdate, System};
use tauri::http::{header, Method, StatusCode};
use tempfile::TempDir;
use videotool_lib::config::ExportConfig;
use videotool_lib::jobs::{JobError, JobEventSink, JobKind, JobRunner, JobSnapshot, JobStatus};
use videotool_lib::media::export::{
    check_stream_compatibility, resolve_export_clips, run_export_with_job, ExportCutClip,
    ExportMode,
};
use videotool_lib::media::protocol::{serve_media_request, MAX_RANGE_CHUNK_BYTES};
use videotool_lib::media::{
    ffprobe, resolve_ffmpeg_tools, FfmpegTools, MediaMetadata, MediaRegistry, PlaybackStrategy,
    ProxyPlan,
};
use videotool_lib::paths::AppPaths;
use videotool_lib::runtime::downloader::sha256_hex;
use videotool_lib::runtime::hardware::{
    evaluate_hardware, BackendKind, CpuInfo, DriverCapabilities, HardwareProbeData, TargetArch,
    TargetOs,
};
use videotool_lib::runtime::inventory::{upsert_installed_asset, InstalledAsset};
use videotool_lib::runtime::manifest::{
    AssetKind, RuntimeComponent, DEFAULT_LLM_MODEL_ID, DEFAULT_SILERO_VAD_MODEL_ID,
    DEFAULT_WHISPER_MODEL_ID,
};
use videotool_lib::runtime::RuntimeManager;
use videotool_lib::stt::audio::{extract_audio_16k_mono_wav, read_wav_pcm_f32, write_wav_pcm_f32, STT_SAMPLE_RATE};
use videotool_lib::stt::vad::{build_compacted_audio, detect_speech_windows};
use videotool_lib::stt::whisper::execute_whisper_cli;
use videotool_lib::stt::{map_transcript_to_subtitles, run_stt_pipeline, SttRunResult};
use videotool_lib::subtitle::{export_srt_file, import_srt_file};
use videotool_lib::translate::chunker::verify_translation_alignment;
use videotool_lib::translate::{
    run_translate_pipeline, TranslateInputSource, TranslateRunResult,
};
use videotool_lib::db::Database;

struct NoopSink;
impl JobEventSink for NoopSink {
    fn emit(&self, _snapshot: JobSnapshot) {}
}

fn find_local_ffmpeg(fallback_dir: &Path) -> Option<FfmpegTools> {
    if let Ok(paths) = AppPaths::resolve_default() {
        if let Ok(tools) = resolve_ffmpeg_tools(&paths.runtimes_dir, None) {
            return Some(tools);
        }
    }
    resolve_ffmpeg_tools(fallback_dir, None).ok()
}

fn find_file_recursive(root: &Path, filename: &str) -> Option<PathBuf> {
    if !root.is_dir() {
        return None;
    }
    for entry in fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name().and_then(|n| n.to_str()) == Some(filename) {
            return Some(path);
        }
        if path.is_dir() {
            if let Some(found) = find_file_recursive(&path, filename) {
                return Some(found);
            }
        }
    }
    None
}

fn sha256_file(path: &Path) -> String {
    sha256_hex(&fs::read(path).expect("read file for sha256"))
}

fn closed_manifest_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    drop(listener);
    format!("http://{addr}/offline-unreachable-manifest.json")
}

fn cpu_only_runtime() -> RuntimeManager {
    let hw = evaluate_hardware(HardwareProbeData {
        os: TargetOs::current(),
        arch: TargetArch::current(),
        cpu: CpuInfo {
            brand: "Phase8 Test CPU".to_string(),
            physical_cores: 4,
            logical_cores: 8,
            simd_features: vec!["AVX2".to_string()],
        },
        total_memory_bytes: 16 * 1024 * 1024 * 1024,
        gpus: Vec::new(),
        drivers: DriverCapabilities::default(),
    });
    RuntimeManager::with_hardware(hw)
}

fn generate_h264_aac_mp4(ffmpeg: &Path, out: &Path, size: &str, fps: u32, dur: u32, freq: u32) {
    let status = Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc2=size={size}:rate={fps}:duration={dur}"),
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency={freq}:sample_rate=48000:duration={dur}"),
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &fps.to_string(),
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-movflags",
            "+faststart",
        ])
        .arg(out)
        .status()
        .expect("generate sample mp4");
    assert!(status.success(), "sample mp4 generation failed");
}

#[cfg(windows)]
fn generate_tts_speech_mp4(ffmpeg: &Path, out_mp4: &Path, text: &str) -> bool {
    let Some(parent) = out_mp4.parent() else {
        return false;
    };
    let speech_wav = parent.join("tts_speech.wav");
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
    let tts_status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps_script])
        .status();
    let Ok(st) = tts_status else {
        return false;
    };
    if !st.success() || !speech_wav.is_file() {
        return false;
    }

    // 앞 2초 무음 + TTS 발화 + 뒤 2초 무음 MP4로 합성하여 VAD 무음 제거 및 타임스탬프 매핑을 함께 검증한다.
    let status = Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=320x180:r=24:d=9",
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

#[cfg(not(windows))]
fn generate_tts_speech_mp4(_ffmpeg: &Path, _out_mp4: &Path, _text: &str) -> bool {
    false
}

fn read_recorded_pids(pid_file: &Path) -> Vec<u32> {
    let Ok(raw) = fs::read_to_string(pid_file) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .collect()
}

fn assert_pids_exited(pids: &[u32], label: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let mut sys = System::new();
        let targets: Vec<Pid> = pids.iter().map(|&p| Pid::from_u32(p)).collect();
        sys.refresh_processes(ProcessesToUpdate::Some(&targets), true);
        let still_alive: Vec<u32> = pids
            .iter()
            .copied()
            .filter(|&p| sys.process(Pid::from_u32(p)).is_some())
            .collect();
        if still_alive.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{label} 프로세스가 종료되지 않고 잔존해 있습니다: {still_alive:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn assert_jobs_cache_empty(cache_dir: &Path) {
    let jobs_dir = cache_dir.join("jobs");
    if !jobs_dir.exists() {
        return;
    }
    let remaining: Vec<String> = fs::read_dir(&jobs_dir)
        .expect("read cache/jobs")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        remaining.is_empty(),
        "작업 완료 후 임시 캐시 디렉터리에 잔존 항목이 있습니다: {remaining:?}"
    );
}

fn mock_whisper_cli_js() -> &'static str {
    r#"
const fs = require("fs");
const path = require("path");

const args = process.argv.slice(2);
function getArg(flag, fallback = "") {
  const idx = args.indexOf(flag);
  return idx >= 0 && idx + 1 < args.length ? args[idx + 1] : fallback;
}

const cfgPath = path.join(__dirname, "mock_whisper_config.json");
const cfg = fs.existsSync(cfgPath) ? JSON.parse(fs.readFileSync(cfgPath, "utf8")) : {};
if (cfg.pidFile) {
  fs.appendFileSync(cfg.pidFile, `${process.pid}\n`, "utf8");
}

if (cfg.expectThreads && getArg("-t") !== String(cfg.expectThreads)) {
  process.stderr.write(`unexpected threads: ${getArg("-t")}\n`);
  process.exit(11);
}
if (cfg.expectBeamSize && getArg("-bs") !== String(cfg.expectBeamSize)) {
  process.stderr.write(`unexpected beam_size: ${getArg("-bs")}\n`);
  process.exit(12);
}

const outPrefix = getArg("-of");
if (!outPrefix) {
  process.stderr.write("missing -of\n");
  process.exit(13);
}

process.stderr.write("whisper_print_progress_callback: progress = 50%\n");
const json = {
  result: { language: "en" },
  transcription: [
    { offsets: { from: 0, to: 1400 }, text: "Hello everyone, welcome to videotool." },
    { offsets: { from: 1500, to: 2900 }, text: "This runs completely offline." }
  ]
};
fs.writeFileSync(`${outPrefix}.json`, JSON.stringify(json), "utf8");
process.stderr.write("whisper_print_progress_callback: progress = 100%\n");
"#
}

fn mock_llama_server_js() -> &'static str {
    r#"
const http = require("http");
const fs = require("fs");
const path = require("path");

const args = process.argv.slice(2);
function getArg(flag, fallback = "") {
  const idx = args.indexOf(flag);
  return idx >= 0 && idx + 1 < args.length ? args[idx + 1] : fallback;
}

const port = Number(getArg("--port", "0"));
const apiKey = getArg("--api-key", "");
const nCtx = getArg("-c", "");
const cfgPath = path.join(__dirname, "mock_llama_config.json");
const cfg = fs.existsSync(cfgPath) ? JSON.parse(fs.readFileSync(cfgPath, "utf8")) : {};

if (cfg.pidFile) {
  fs.appendFileSync(cfg.pidFile, `${process.pid}\n`, "utf8");
}
if (nCtx !== "8192") {
  process.stderr.write(`unexpected n_ctx: ${nCtx}\n`);
  process.exit(2);
}

const server = http.createServer((req, res) => {
  if ((req.headers["authorization"] || "") !== `Bearer ${apiKey}`) {
    res.writeHead(401, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ error: "unauthorized" }));
    return;
  }
  if (req.method === "GET" && req.url === "/health") {
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ status: "ok" }));
    return;
  }
  if (req.method === "POST" && req.url === "/v1/chat/completions") {
    let raw = "";
    req.on("data", (chunk) => { raw += chunk; });
    req.on("end", () => {
      const body = JSON.parse(raw);
      const userPayload = JSON.parse(body.messages[1].content);
      const translations = (userPayload.items || []).map((it) => ({
        id: it.id,
        text: `[한국어] ${it.text}`,
      }));
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({
        choices: [{ message: { role: "assistant", content: JSON.stringify({ translations }) } }],
      }));
    });
    return;
  }
  res.writeHead(404);
  res.end();
});

server.listen(port, "127.0.0.1");
"#
}

fn install_mock_whisper(paths: &AppPaths, db: &Database, pid_file: &Path) {
    let dir = paths.runtimes_dir.join("whisper").join("cpu");
    fs::create_dir_all(&dir).expect("create mock whisper dir");
    fs::write(dir.join("mock_whisper_cli.cjs"), mock_whisper_cli_js()).expect("write whisper js");
    fs::write(
        dir.join("mock_whisper_config.json"),
        serde_json::to_string(&serde_json::json!({
            "pidFile": pid_file.to_string_lossy(),
            "expectThreads": 3,
            "expectBeamSize": 4
        }))
        .expect("json"),
    )
    .expect("write whisper cfg");

    #[cfg(windows)]
    let entry = {
        let cmd = dir.join("whisper-cli.cmd");
        fs::write(&cmd, "@echo off\r\nnode \"%~dp0mock_whisper_cli.cjs\" %*\r\n").expect("cmd");
        cmd
    };
    #[cfg(not(windows))]
    let entry = {
        use std::os::unix::fs::PermissionsExt;
        let sh = dir.join("whisper-cli");
        fs::write(
            &sh,
            "#!/bin/sh\nexec node \"$(dirname \"$0\")/mock_whisper_cli.cjs\" \"$@\"\n",
        )
        .expect("sh");
        fs::set_permissions(&sh, fs::Permissions::from_mode(0o755)).expect("chmod");
        sh
    };

    upsert_installed_asset(
        db,
        &InstalledAsset {
            asset_id: "whisper-cpu-mock".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Whisper,
            backend: Some(BackendKind::Cpu),
            version: "mock".to_string(),
            sha256: "1".repeat(64),
            size_bytes: 128,
            install_dir: dir.to_string_lossy().into_owned(),
            entrypoint_path: Some(entry.to_string_lossy().into_owned()),
            installed_at: String::new(),
        },
    )
    .expect("upsert whisper runtime");

    let model_dir = paths.models_dir.join("whisper").join(DEFAULT_WHISPER_MODEL_ID);
    fs::create_dir_all(&model_dir).expect("model dir");
    let model_path = model_dir.join("ggml-large-v3-turbo-q8_0.bin");
    fs::write(&model_path, b"GGML-MOCK").expect("write model");
    upsert_installed_asset(
        db,
        &InstalledAsset {
            asset_id: DEFAULT_WHISPER_MODEL_ID.to_string(),
            kind: AssetKind::Model,
            component: RuntimeComponent::WhisperModel,
            backend: None,
            version: "large-v3-turbo-q8_0".to_string(),
            sha256: "2".repeat(64),
            size_bytes: 9,
            install_dir: model_dir.to_string_lossy().into_owned(),
            entrypoint_path: Some(model_path.to_string_lossy().into_owned()),
            installed_at: String::new(),
        },
    )
    .expect("upsert whisper model");
}

fn install_mock_llama(paths: &AppPaths, db: &Database, pid_file: &Path) {
    let dir = paths.runtimes_dir.join("llama").join("cpu");
    fs::create_dir_all(&dir).expect("create mock llama dir");
    fs::write(dir.join("mock_llama_server.cjs"), mock_llama_server_js()).expect("write llama js");
    fs::write(
        dir.join("mock_llama_config.json"),
        serde_json::to_string(&serde_json::json!({
            "pidFile": pid_file.to_string_lossy()
        }))
        .expect("json"),
    )
    .expect("write llama cfg");

    #[cfg(windows)]
    let entry = {
        let cmd = dir.join("llama-server.cmd");
        fs::write(&cmd, "@echo off\r\nnode \"%~dp0mock_llama_server.cjs\" %*\r\n").expect("cmd");
        cmd
    };
    #[cfg(not(windows))]
    let entry = {
        use std::os::unix::fs::PermissionsExt;
        let sh = dir.join("llama-server");
        fs::write(
            &sh,
            "#!/bin/sh\nexec node \"$(dirname \"$0\")/mock_llama_server.cjs\" \"$@\"\n",
        )
        .expect("sh");
        fs::set_permissions(&sh, fs::Permissions::from_mode(0o755)).expect("chmod");
        sh
    };

    upsert_installed_asset(
        db,
        &InstalledAsset {
            asset_id: "llama-cpu-mock".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Llama,
            backend: Some(BackendKind::Cpu),
            version: "mock".to_string(),
            sha256: "3".repeat(64),
            size_bytes: 128,
            install_dir: dir.to_string_lossy().into_owned(),
            entrypoint_path: Some(entry.to_string_lossy().into_owned()),
            installed_at: String::new(),
        },
    )
    .expect("upsert llama runtime");

    let model_dir = paths.models_dir.join("llm").join(DEFAULT_LLM_MODEL_ID);
    fs::create_dir_all(&model_dir).expect("llm dir");
    let model_path = model_dir.join("Qwen3.5-9B-Q4_K_M.gguf");
    fs::write(&model_path, b"GGUF-MOCK").expect("write llm model");
    upsert_installed_asset(
        db,
        &InstalledAsset {
            asset_id: DEFAULT_LLM_MODEL_ID.to_string(),
            kind: AssetKind::Model,
            component: RuntimeComponent::LlmModel,
            backend: None,
            version: "Qwen3.5-9B-Q4_K_M".to_string(),
            sha256: "4".repeat(64),
            size_bytes: 9,
            install_dir: model_dir.to_string_lossy().into_owned(),
            entrypoint_path: Some(model_path.to_string_lossy().into_owned()),
            installed_at: String::new(),
        },
    )
    .expect("upsert llm model");
}

fn register_host_ort_and_silero_vad(db: &Database) -> Option<(PathBuf, PathBuf)> {
    let host_paths = AppPaths::resolve_default().ok()?;
    #[cfg(windows)]
    let ort_name = "onnxruntime.dll";
    #[cfg(not(windows))]
    let ort_name = "libonnxruntime.so";

    let ort_lib = find_file_recursive(&host_paths.runtimes_dir.join("ort"), ort_name)?;
    let vad_model = find_file_recursive(&host_paths.models_dir.join("vision"), "silero_vad.onnx")?;

    upsert_installed_asset(
        db,
        &InstalledAsset {
            asset_id: "ort-cpu-host".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Ort,
            backend: Some(BackendKind::Cpu),
            version: "host".to_string(),
            sha256: "5".repeat(64),
            size_bytes: fs::metadata(&ort_lib).ok()?.len(),
            install_dir: ort_lib.parent()?.to_string_lossy().into_owned(),
            entrypoint_path: Some(ort_lib.to_string_lossy().into_owned()),
            installed_at: String::new(),
        },
    )
    .ok()?;

    upsert_installed_asset(
        db,
        &InstalledAsset {
            asset_id: DEFAULT_SILERO_VAD_MODEL_ID.to_string(),
            kind: AssetKind::Model,
            component: RuntimeComponent::VisionModel,
            backend: None,
            version: "host".to_string(),
            sha256: "6".repeat(64),
            size_bytes: fs::metadata(&vad_model).ok()?.len(),
            install_dir: vad_model.parent()?.to_string_lossy().into_owned(),
            entrypoint_path: Some(vad_model.to_string_lossy().into_owned()),
            installed_at: String::new(),
        },
    )
    .ok()?;

    Some((ort_lib, vad_model))
}

/// Phase 8 E2E — 워크플로우 1 (동영상 편집):
/// 불러오기 → 메타데이터·키프레임 분석 → Range 스트리밍 → 수동 컷/분할/재배열 → 무손실 병합·개별 출력 + 이종 코덱 정밀 재인코딩 → 원본 비파괴 및 캐시 정리
#[tokio::test]
async fn e2e_workflow1_video_edit_cut_merge_export_and_source_integrity() {
    let temp = TempDir::new().expect("temp dir");
    let Some(tools) = find_local_ffmpeg(temp.path()) else {
        return;
    };

    let clip_a = temp.path().join("scene_a.mp4");
    let clip_b = temp.path().join("scene_b.mp4");
    let clip_c = temp.path().join("scene_incompatible.mkv");

    generate_h264_aac_mp4(&tools.ffmpeg, &clip_a, "640x360", 30, 4, 440);
    generate_h264_aac_mp4(&tools.ffmpeg, &clip_b, "640x360", 30, 4, 660);

    let mkv_status = Command::new(&tools.ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=24:duration=2",
            "-c:v",
            "mpeg4",
            "-q:v",
            "5",
        ])
        .arg(&clip_c)
        .status()
        .expect("generate incompatible mkv");
    assert!(mkv_status.success());

    let sha_a_before = sha256_file(&clip_a);
    let sha_b_before = sha256_file(&clip_b);
    let sha_c_before = sha256_file(&clip_c);

    let registry = MediaRegistry::new();
    let probe_a = ffprobe::probe_media_file(&tools.ffprobe, &clip_a)
        .await
        .expect("probe a");
    let probe_b = ffprobe::probe_media_file(&tools.ffprobe, &clip_b)
        .await
        .expect("probe b");
    let probe_c = ffprobe::probe_media_file(&tools.ffprobe, &clip_c)
        .await
        .expect("probe c");
    let keyframes_a = ffprobe::probe_keyframes(&tools.ffprobe, &clip_a)
        .await
        .expect("keyframes a");
    assert!(keyframes_a.len() >= 4);

    let reg_a = registry.register_or_update(clip_a.clone(), probe_a.modified_epoch_ms, probe_a.metadata);
    let reg_b = registry.register_or_update(clip_b.clone(), probe_b.modified_epoch_ms, probe_b.metadata);
    let reg_c = registry.register_or_update(clip_c.clone(), probe_c.modified_epoch_ms, probe_c.metadata);

    // 스트리밍 Range 요청 확인
    let range_res = serve_media_request(
        &registry,
        &Method::GET,
        &format!("/{}", reg_a.stream_key),
        Some("bytes=0-8191"),
    );
    assert_eq!(range_res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(range_res.body().len(), 8192);

    // 수동 컷/분할/순서 재배열 (B 후반부 → A 분할 전반부)
    let reordered_cuts = vec![
        ExportCutClip {
            media_id: reg_b.id.clone(),
            start_sec: 1.0,
            end_sec: 3.0,
        },
        ExportCutClip {
            media_id: reg_a.id.clone(),
            start_sec: 0.0,
            end_sec: 2.0,
        },
    ];
    let resolved_compat = resolve_export_clips(&registry, &tools.ffmpeg, &reordered_cuts)
        .await
        .expect("resolve compat");
    assert!(check_stream_compatibility(&resolved_compat, ExportMode::Merge).compatible);

    let cache_dir = temp.path().join("cache");
    let export_dir = temp.path().join("exports");
    let runner = JobRunner::new(cache_dir.clone());

    // 1) 무손실 병합 내보내기
    let merge_slot = Arc::new(Mutex::new(None));
    let merge_slot_c = merge_slot.clone();
    let ffmpeg_c = tools.ffmpeg.clone();
    let resolved_c = resolved_compat.clone();
    let export_dir_c = export_dir.clone();
    let job_merge = runner
        .start_job("Phase8 무손실 병합", JobKind::General, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let res = run_export_with_job(
                    &ctx,
                    &ffmpeg_c,
                    &resolved_c,
                    ExportMode::Merge,
                    &export_dir_c,
                    false,
                    &ExportConfig::default(),
                )
                .await?;
                *merge_slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start lossless merge");
    let snap = job_merge.join_handle.await.expect("join merge");
    assert_eq!(snap.status, JobStatus::Completed, "{snap:?}");
    let merged = merge_slot.lock().expect("slot").clone().expect("merged");
    assert!(!merged.used_reencode);
    assert!(merged.output_paths[0].ends_with("scene_b_merged.mp4"));
    let probed_merged = ffprobe::probe_media_file(&tools.ffprobe, Path::new(&merged.output_paths[0]))
        .await
        .expect("probe merged");
    assert!(probed_merged.metadata.duration_sec >= 3.5);
    assert_jobs_cache_empty(&cache_dir);

    // 2) 이종 포맷 병합 호환성 불일치 감지 및 PRESET-01 정밀 재인코딩
    let mixed_resolved = resolve_export_clips(
        &registry,
        &tools.ffmpeg,
        &[
            ExportCutClip {
                media_id: reg_a.id,
                start_sec: 0.0,
                end_sec: 2.0,
            },
            ExportCutClip {
                media_id: reg_c.id,
                start_sec: 0.0,
                end_sec: 2.0,
            },
        ],
    )
    .await
    .expect("resolve mixed");
    assert!(!check_stream_compatibility(&mixed_resolved, ExportMode::Merge).compatible);

    let reencode_slot = Arc::new(Mutex::new(None));
    let reencode_slot_c = reencode_slot.clone();
    let ffmpeg_c2 = tools.ffmpeg.clone();
    let export_dir_c2 = export_dir.clone();
    let job_reencode = runner
        .start_job("Phase8 정밀 재인코딩", JobKind::General, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let res = run_export_with_job(
                    &ctx,
                    &ffmpeg_c2,
                    &mixed_resolved,
                    ExportMode::Merge,
                    &export_dir_c2,
                    true,
                    &ExportConfig::default(),
                )
                .await?;
                *reencode_slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start reencode merge");
    let snap2 = job_reencode.join_handle.await.expect("join reencode");
    assert_eq!(snap2.status, JobStatus::Completed, "{snap2:?}");
    let reencoded = reencode_slot.lock().expect("slot").clone().expect("reencoded");
    assert!(reencoded.used_reencode);
    assert!(reencoded.output_paths[0].ends_with("scene_a_merged.mkv"));
    let probed_mkv = ffprobe::probe_media_file(&tools.ffprobe, Path::new(&reencoded.output_paths[0]))
        .await
        .expect("probe mkv");
    assert_eq!(probed_mkv.metadata.video_codec, "h264");
    assert_eq!(probed_mkv.metadata.audio_streams[0].codec, "opus");

    // 원본 비파괴 및 임시 캐시 정리 확인
    assert_eq!(sha256_file(&clip_a), sha_a_before);
    assert_eq!(sha256_file(&clip_b), sha_b_before);
    assert_eq!(sha256_file(&clip_c), sha_c_before);
    assert_jobs_cache_empty(&cache_dir);
}

/// Phase 8 E2E — 워크플로우 2 (STT) → 워크플로우 3 (로컬 LLM 번역) 연속 오프라인 실행 및 누수 0 검증:
/// 닫힌 매니페스트 URL로 완전 오프라인 상태를 강제하고, STT(실제 FFmpeg + 실제 ORT/Silero VAD + PID 추적 whisper)
/// 완료 직후 동일 실행기에서 번역(STT 산출물 + 외부 SRT 단독 입력)을 연속 실행해 프로세스·임시 파일 누수 0을 검증한다.
#[tokio::test]
async fn e2e_offline_consecutive_stt_then_translate_workflows_with_zero_leaks() {
    let temp = TempDir::new().expect("temp dir");
    let Some(ffmpeg_tools) = find_local_ffmpeg(temp.path()) else {
        return;
    };

    let paths = AppPaths::from_root(temp.path().join("videotool"));
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let host_vad_available = register_host_ort_and_silero_vad(&db).is_some();

    let speech_mp4 = temp.path().join("offline_speech.mp4");
    let used_tts_speech = host_vad_available
        && generate_tts_speech_mp4(
            &ffmpeg_tools.ffmpeg,
            &speech_mp4,
            "Hello everyone, welcome to videotool offline verification.",
        );
    if !used_tts_speech {
        // 호스트에 TTS/실제 ONNX 모델이 없는 Linux 모의 환경에서는 FFmpeg 합성 영상으로 모의 STT 파이프라인을 검증한다.
        generate_h264_aac_mp4(&ffmpeg_tools.ffmpeg, &speech_mp4, "320x180", 24, 6, 440);
    }
    let speech_sha_before = sha256_file(&speech_mp4);

    // 접속 불가 닫힌 포트를 매니페스트 URL로 고정하여 네트워크 요청 시 즉시 실패하도록 완전 오프라인을 강제한다.
    let unreachable_manifest = closed_manifest_url();
    let ffmpeg_dir = ffmpeg_tools
        .ffmpeg
        .parent()
        .expect("ffmpeg parent")
        .to_string_lossy()
        .replace('\\', "\\\\");
    fs::write(
        &paths.config_file,
        format!(
            r#"
schema_version = 1

[general]
default_workspace = "stt"

[media]
ffmpeg_dir = "{ffmpeg_dir}"

[runtime]
manifest_url = "{unreachable_manifest}"

[vad]
threshold = 0.5
min_speech_ms = 250
min_silence_ms = 500
speech_pad_ms = 200
max_speech_s = 30.0

[whisper]
threads = 3
beam_size = 4
best_of = 5
temperature = 0.0
no_speech_threshold = 0.6
entropy_threshold = 2.4
"#
        ),
    )
    .expect("write offline config");

    let whisper_pids_file = temp.path().join("whisper_pids.txt");
    let llama_pids_file = temp.path().join("llama_pids.txt");
    install_mock_whisper(&paths, &db, &whisper_pids_file);
    install_mock_llama(&paths, &db, &llama_pids_file);

    let runtime = Arc::new(cpu_only_runtime());
    let runner = JobRunner::new(paths.cache_dir.clone());

    // 1) 독립 워크플로우 2: 완전 오프라인 STT 실행 → 편집 → SRT 내보내기
    let stt_slot: Arc<Mutex<Option<SttRunResult>>> = Arc::new(Mutex::new(None));
    let paths_c = paths.clone();
    let db_c = db.clone();
    let rt_c = runtime.clone();
    let media_c = speech_mp4.clone();
    let manifest_c = unreachable_manifest.clone();
    let stt_slot_c = stt_slot.clone();
    let ffmpeg_for_mock = ffmpeg_tools.ffmpeg.clone();

    let stt_job = runner
        .start_job("Phase8 오프라인 STT", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                if used_tts_speech {
                    let (res, _) = run_stt_pipeline(
                        &paths_c,
                        &db_c,
                        &rt_c,
                        &media_c,
                        Some(&manifest_c),
                        &ctx,
                        |_| {},
                    )
                    .await
                    .map_err(|e| JobError::Execution(e.to_string()))?;
                    *stt_slot_c.lock().expect("slot") = Some(res);
                    Ok(())
                } else {
                    // 모의 모델 환경(Linux 등): 실제 FFmpeg 16kHz WAV 추출 + 모의 VAD 확률 + 실제 config 반영 + 모의 whisper-cli 실행
                    let loaded_cfg = videotool_lib::config::load_or_init_config(&paths_c.config_file)
                        .map_err(|e| JobError::Execution(e.to_string()))?;
                    let raw_wav = ctx.temp_dir().join("stt_input_16k.wav");
                    ctx.register_temp_path(raw_wav.clone());
                    extract_audio_16k_mono_wav(&ctx, &ffmpeg_for_mock, &media_c, &raw_wav)
                        .await
                        .map_err(|e| JobError::Execution(e.to_string()))?;

                    let samples = read_wav_pcm_f32(&raw_wav)
                        .map_err(|e| JobError::Execution(e.to_string()))?;
                    let total_ms = ((samples.len() as u64) * 1000) / u64::from(STT_SAMPLE_RATE);
                    let frame_count = (samples.len() / 512).max(1);
                    let mut probs = vec![0.02f32; frame_count];
                    let start_f = (frame_count / 3).min(frame_count);
                    let end_f = ((frame_count * 5) / 6).min(frame_count);
                    for p in &mut probs[start_f..end_f] {
                        *p = 0.92;
                    }
                    let windows = detect_speech_windows(&probs, total_ms, &loaded_cfg.config.vad);
                    let (compacted, time_map) = build_compacted_audio(&samples, &windows);
                    let compacted_wav = ctx.temp_dir().join("stt_vad_compacted.wav");
                    ctx.register_temp_path(compacted_wav.clone());
                    write_wav_pcm_f32(&compacted_wav, &compacted, STT_SAMPLE_RATE)
                        .map_err(|e| JobError::Execution(e.to_string()))?;

                    #[cfg(windows)]
                    let whisper_bin = paths_c.runtimes_dir.join("whisper").join("cpu").join("whisper-cli.cmd");
                    #[cfg(not(windows))]
                    let whisper_bin = paths_c.runtimes_dir.join("whisper").join("cpu").join("whisper-cli");
                    let model_path = paths_c
                        .models_dir
                        .join("whisper")
                        .join(DEFAULT_WHISPER_MODEL_ID)
                        .join("ggml-large-v3-turbo-q8_0.bin");
                    let out_prefix = ctx.temp_dir().join("whisper_output");
                    let transcript = execute_whisper_cli(
                        &ctx,
                        &whisper_bin,
                        &model_path,
                        &compacted_wav,
                        &out_prefix,
                        &loaded_cfg.config.whisper,
                        true,
                        None,
                        50,
                        95,
                    )
                    .await
                    .map_err(|e| JobError::Execution(format!("{e:?}")))?;
                    let segments = map_transcript_to_subtitles(&transcript, &time_map);
                    *stt_slot_c.lock().expect("slot") = Some(SttRunResult {
                        media_path: media_c.to_string_lossy().into_owned(),
                        detected_language: transcript.detected_language.clone(),
                        detected_language_label: "영어 (en)".to_string(),
                        segments,
                        vad_enabled: true,
                        speech_windows_count: windows.len(),
                        speech_duration_ms: time_map.total_speech_ms(),
                        total_audio_ms: total_ms,
                        used_backend: BackendKind::Cpu,
                        fell_back_to_cpu: false,
                        fallback_event: None,
                        model_id: DEFAULT_WHISPER_MODEL_ID.to_string(),
                        config_recovered: loaded_cfg.recovered,
                        config_recovery_notes: loaded_cfg.recovery_notes,
                    });
                    Ok(())
                }
            })
        })
        .expect("start offline stt");

    let stt_snap = stt_job.join_handle.await.expect("join stt");
    assert_eq!(stt_snap.status, JobStatus::Completed, "{stt_snap:?}");

    let stt_res = stt_slot.lock().expect("slot").clone().expect("stt result");
    assert_eq!(stt_res.detected_language, "en");
    assert_eq!(stt_res.segments.len(), 2);
    assert!(stt_res.speech_windows_count >= 1);
    assert!(stt_res.speech_duration_ms < stt_res.total_audio_ms);

    // STT 완료 직후: 사이드카 프로세스 0개 잔존 및 임시 WAV/JSON 캐시 완전 정리 확인
    let whisper_pids = read_recorded_pids(&whisper_pids_file);
    assert!(!whisper_pids.is_empty());
    assert_pids_exited(&whisper_pids, "whisper-cli");
    assert_jobs_cache_empty(&paths.cache_dir);

    // STT 자막 편집 + PRESET-02 SRT 내보내기 무손실 확인
    let mut edited_stt = stt_res.segments.clone();
    edited_stt[0].text = "Hello everyone, welcome to videotool v0.8.".to_string();
    let stt_srt_path = temp.path().join("stt_edited.srt");
    export_srt_file(&stt_srt_path, &edited_stt, false).expect("export stt srt");
    assert!(!fs::read(&stt_srt_path).expect("read").starts_with(&[0xEF, 0xBB, 0xBF]));
    let reimported_stt = import_srt_file(&stt_srt_path).expect("reimport");
    assert_eq!(reimported_stt.segments.len(), edited_stt.len());
    for (got, expected) in reimported_stt.segments.iter().zip(edited_stt.iter()) {
        assert_eq!(got.start_ms, expected.start_ms);
        assert_eq!(got.end_ms, expected.end_ms);
        assert_eq!(got.text, expected.text);
    }

    // 2) 연속 AI 작업 — STT 산출물을 즉시 로컬 LLM 번역으로 전달 (완전 오프라인)
    let tr_stt_slot: Arc<Mutex<Option<TranslateRunResult>>> = Arc::new(Mutex::new(None));
    let paths_c2 = paths.clone();
    let db_c2 = db.clone();
    let rt_c2 = runtime.clone();
    let manifest_c2 = unreachable_manifest.clone();
    let tr_slot_c = tr_stt_slot.clone();
    let segs_for_tr = edited_stt.clone();

    let tr_job = runner
        .start_job("Phase8 연속 번역", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let res = run_translate_pipeline(
                    &paths_c2,
                    &db_c2,
                    &rt_c2,
                    segs_for_tr,
                    None,
                    TranslateInputSource::SttSubtitles,
                    Some(speech_mp4.to_string_lossy().into_owned()),
                    Some(&manifest_c2),
                    &ctx,
                    |_| {},
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *tr_slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start consecutive translate");

    let tr_snap = tr_job.join_handle.await.expect("join tr");
    assert_eq!(tr_snap.status, JobStatus::Completed, "{tr_snap:?}");
    let tr_res = tr_stt_slot.lock().expect("slot").clone().expect("tr result");
    verify_translation_alignment(&edited_stt, &tr_res.segments).expect("100% alignment");
    assert_eq!(
        tr_res.segments[0].text,
        "[한국어] Hello everyone, welcome to videotool v0.8."
    );

    // 3) 독립 워크플로우 3 — 외부 SRT 단독 입력 오프라인 번역 → 편집 → 내보내기
    let ext_srt_path = temp.path().join("standalone_external.srt");
    fs::write(
        &ext_srt_path,
        "1\n00:00:00,500 --> 00:00:02,000\nStandalone external subtitle.\n\n2\n00:00:02,500 --> 00:00:05,000\nSecond independent line.\n",
    )
    .expect("write external srt");
    let ext_sha_before = sha256_file(&ext_srt_path);
    let ext_imported = import_srt_file(&ext_srt_path).expect("import external srt");

    let tr_ext_slot: Arc<Mutex<Option<TranslateRunResult>>> = Arc::new(Mutex::new(None));
    let paths_c3 = paths.clone();
    let db_c3 = db.clone();
    let rt_c3 = runtime.clone();
    let manifest_c3 = unreachable_manifest.clone();
    let ext_slot_c = tr_ext_slot.clone();
    let ext_segs = ext_imported.segments.clone();
    let ext_src = ext_imported.source_path.clone();

    let ext_job = runner
        .start_job("Phase8 외부 SRT 번역", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let res = run_translate_pipeline(
                    &paths_c3,
                    &db_c3,
                    &rt_c3,
                    ext_segs,
                    None,
                    TranslateInputSource::ExternalFile,
                    ext_src,
                    Some(&manifest_c3),
                    &ctx,
                    |_| {},
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *ext_slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start external translate");

    let ext_snap = ext_job.join_handle.await.expect("join ext");
    assert_eq!(ext_snap.status, JobStatus::Completed, "{ext_snap:?}");
    let ext_res = tr_ext_slot.lock().expect("slot").clone().expect("ext result");
    verify_translation_alignment(&ext_imported.segments, &ext_res.segments).expect("ext alignment");

    let translated_out = temp.path().join("standalone_external_ko.srt");
    export_srt_file(&translated_out, &ext_res.segments, false).expect("export translated");
    assert_eq!(
        import_srt_file(&translated_out).expect("reimport translated").segments,
        ext_res.segments
    );

    // 연속 AI 작업 완료 후 사이드카 PID 0개, 임시 캐시 0개, 원본 파일 비파괴 최종 검증
    let llama_pids = read_recorded_pids(&llama_pids_file);
    assert!(llama_pids.len() >= 2);
    assert_pids_exited(&llama_pids, "llama-server");
    assert_jobs_cache_empty(&paths.cache_dir);
    assert_eq!(sha256_file(&temp.path().join("offline_speech.mp4")), speech_sha_before);
    assert_eq!(sha256_file(&ext_srt_path), ext_sha_before);
}

/// Phase 8 비기능 검증 — 10 GiB 대용량 영상 Range 스크러빙 응답성, 64-bit 오프셋 정확도 및 4 MiB 메모리 상한 검증.
#[tokio::test]
async fn e2e_large_10gb_file_range_scrubbing_bounded_memory_and_responsive() {
    let temp = TempDir::new().expect("temp dir");
    let huge_path = temp.path().join("recording_10gb.mp4");
    const TEN_GIB: u64 = 10 * 1024 * 1024 * 1024;

    // 10 GiB 희소(sparse) 파일을 생성하여 실제 디스크 낭비 없이 64-bit 파일 오프셋(4 GiB 초과) Range 탐색을 검증한다.
    {
        let file = File::create(&huge_path).expect("create sparse file");
        drop(file);
    }
    #[cfg(windows)]
    {
        let status = Command::new("fsutil")
            .args(["sparse", "setflag"])
            .arg(&huge_path)
            .status()
            .expect("fsutil sparse setflag");
        assert!(status.success(), "NTFS sparse flag 설정 실패");
    }

    let markers: &[(u64, &[u8])] = &[
        (0, b"HEAD-0GB-SIGNATURE!!"),
        (2 * 1024 * 1024 * 1024, b"MARK-2GB-OFFSET-CHK!"),
        (4_831_838_208, b"OVER-4GB-64BIT-SEEK!"), // 4.5 GiB (> u32::MAX)
        (8 * 1024 * 1024 * 1024, b"MARK-8GB-OFFSET-CHK!"),
        (TEN_GIB - 4096, b"TAIL-10GB-BOUNDARY!!"),
    ];
    {
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&huge_path)
            .expect("open sparse for write");
        f.set_len(TEN_GIB).expect("set 10 GiB logical size");
        for &(offset, sig) in markers {
            f.seek(SeekFrom::Start(offset)).expect("seek marker");
            f.write_all(sig).expect("write marker");
        }
        f.flush().expect("flush sparse");
    }

    let meta_before = fs::metadata(&huge_path).expect("meta before");
    assert_eq!(meta_before.len(), TEN_GIB);

    let registry = MediaRegistry::new();
    let reg = registry.register_or_update(
        huge_path.clone(),
        0,
        MediaMetadata {
            id: String::new(),
            path: huge_path.to_string_lossy().into_owned(),
            file_name: "recording_10gb.mp4".to_string(),
            file_size_bytes: TEN_GIB,
            duration_sec: 14_400.0, // 4시간 녹화본
            width: 1920,
            height: 1080,
            fps: 60.0,
            fps_rational: "60/1".to_string(),
            video_codec: "h264".to_string(),
            pixel_format: Some("yuv420p".to_string()),
            container_format: "mov,mp4,m4a,3gp,3g2,mj2".to_string(),
            bitrate_bps: Some(6_000_000),
            has_audio: true,
            audio_streams: Vec::new(),
            keyframe_timestamps_sec: Vec::new(),
            keyframes_loaded: false,
            playback_strategy: PlaybackStrategy::Direct,
            proxy_plan: ProxyPlan::None,
            playback_notice: None,
            stream_key: String::new(),
        },
    );

    // Tauri 프로토콜 핸들러와 동일하게 spawn_blocking으로 20회 무작위 스크러빙을 수행하며
    // 메인 비동기 런타임 하트비트 틱이 차단되지 않음을 동시에 확인한다.
    let heartbeat_ticks = Arc::new(AtomicUsize::new(0));
    let ticks_c = heartbeat_ticks.clone();
    let heartbeat = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(5));
        for _ in 0..20 {
            interval.tick().await;
            ticks_c.fetch_add(1, Ordering::SeqCst);
        }
    });

    let start = Instant::now();
    for round in 0..4u64 {
        for &(offset, expected_sig) in markers {
            let reg_c = registry.clone();
            let uri_path = format!("/{}", reg.stream_key);
            let range_hdr = format!("bytes={offset}-");
            let response = tokio::task::spawn_blocking(move || {
                serve_media_request(&reg_c, &Method::GET, &uri_path, Some(&range_hdr))
            })
            .await
            .expect("join range serve");

            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
            assert!(
                (response.body().len() as u64) <= MAX_RANGE_CHUNK_BYTES,
                "응답 청크가 4 MiB 상한을 초과했습니다: round={round}, len={}",
                response.body().len()
            );
            assert!(
                response.body().starts_with(expected_sig),
                "64-bit 오프셋({offset}) 시그니처 불일치"
            );
            let content_range = response
                .headers()
                .get(header::CONTENT_RANGE)
                .expect("Content-Range")
                .to_str()
                .expect("str");
            assert!(content_range.ends_with(&format!("/{TEN_GIB}")));
        }
    }
    let elapsed = start.elapsed();
    heartbeat.await.expect("heartbeat task");

    assert!(
        elapsed.as_secs_f64() < 3.0,
        "10 GiB 파일 20회 스크러빙이 지연되었습니다: {elapsed:?}"
    );
    assert!(heartbeat_ticks.load(Ordering::SeqCst) >= 1);
    assert_eq!(fs::metadata(&huge_path).expect("meta after").len(), TEN_GIB);
}

/// Phase 8 실자산 오프라인 검증:
/// 호스트에 이미 설치된 실제 FFmpeg + ONNX Runtime(CPU) + Silero VAD + whisper.cpp(CPU) + large-v3-turbo-q8_0로
/// 완전 오프라인 상태에서 합성 음성 MP4를 실제 STT 처리하고 감지 언어·무음 환각 억제·임시 파일 정리를 검증한다.
#[tokio::test]
async fn e2e_real_installed_silero_vad_and_whisper_offline_smoke() {
    let temp = TempDir::new().expect("temp dir");
    let Some(ffmpeg_tools) = find_local_ffmpeg(temp.path()) else {
        return;
    };
    let Ok(host_paths) = AppPaths::resolve_default() else {
        return;
    };
    #[cfg(windows)]
    let whisper_bin_name = "whisper-cli.exe";
    #[cfg(not(windows))]
    let whisper_bin_name = "whisper-cli";

    let Some(real_whisper_bin) =
        find_file_recursive(&host_paths.runtimes_dir.join("whisper").join("cpu"), whisper_bin_name)
    else {
        return;
    };
    let Some(real_whisper_model) = find_file_recursive(
        &host_paths.models_dir.join("whisper"),
        "ggml-large-v3-turbo-q8_0.bin",
    ) else {
        return;
    };

    let paths = AppPaths::from_root(temp.path().join("videotool_real_stt"));
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let Some(_) = register_host_ort_and_silero_vad(&db) else {
        return;
    };

    upsert_installed_asset(
        &db,
        &InstalledAsset {
            asset_id: "whisper-cpu-host".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Whisper,
            backend: Some(BackendKind::Cpu),
            version: "host".to_string(),
            sha256: "7".repeat(64),
            size_bytes: fs::metadata(&real_whisper_bin).expect("meta").len(),
            install_dir: real_whisper_bin.parent().unwrap().to_string_lossy().into_owned(),
            entrypoint_path: Some(real_whisper_bin.to_string_lossy().into_owned()),
            installed_at: String::new(),
        },
    )
    .expect("upsert real whisper bin");

    upsert_installed_asset(
        &db,
        &InstalledAsset {
            asset_id: DEFAULT_WHISPER_MODEL_ID.to_string(),
            kind: AssetKind::Model,
            component: RuntimeComponent::WhisperModel,
            backend: None,
            version: "large-v3-turbo-q8_0".to_string(),
            sha256: "8".repeat(64),
            size_bytes: fs::metadata(&real_whisper_model).expect("meta").len(),
            install_dir: real_whisper_model.parent().unwrap().to_string_lossy().into_owned(),
            entrypoint_path: Some(real_whisper_model.to_string_lossy().into_owned()),
            installed_at: String::new(),
        },
    )
    .expect("upsert real whisper model");

    let speech_mp4 = temp.path().join("real_whisper_sample.mp4");
    if !generate_tts_speech_mp4(
        &ffmpeg_tools.ffmpeg,
        &speech_mp4,
        "Hello everyone, welcome to the video editor offline test.",
    ) {
        return;
    }

    let unreachable_manifest = closed_manifest_url();
    let ffmpeg_dir = ffmpeg_tools
        .ffmpeg
        .parent()
        .unwrap()
        .to_string_lossy()
        .replace('\\', "\\\\");
    fs::write(
        &paths.config_file,
        format!(
            "[media]\nffmpeg_dir = \"{ffmpeg_dir}\"\n[runtime]\nmanifest_url = \"{unreachable_manifest}\"\n"
        ),
    )
    .expect("write config");

    let runtime = Arc::new(cpu_only_runtime());
    let runner = JobRunner::new(paths.cache_dir.clone());
    let result_slot: Arc<Mutex<Option<SttRunResult>>> = Arc::new(Mutex::new(None));
    let paths_c = paths.clone();
    let db_c = db.clone();
    let rt_c = runtime.clone();
    let media_c = speech_mp4.clone();
    let manifest_c = unreachable_manifest.clone();
    let slot_c = result_slot.clone();

    let job = runner
        .start_job("Phase8 실자산 오프라인 STT", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let (res, _) = run_stt_pipeline(
                    &paths_c,
                    &db_c,
                    &rt_c,
                    &media_c,
                    Some(&manifest_c),
                    &ctx,
                    |_| {},
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start real stt");

    let snap = job.join_handle.await.expect("join real stt");
    assert_eq!(snap.status, JobStatus::Completed, "{snap:?}");

    let res = result_slot.lock().expect("slot").clone().expect("real stt result");
    assert_eq!(res.detected_language, "en");
    assert!(!res.segments.is_empty(), "실제 Whisper 자막 세그먼트가 생성되어야 합니다");
    assert!(
        res.segments[0].start_ms >= 1_500,
        "앞 2초 무음 구간 환각 억제 실패: {:?}",
        res.segments[0]
    );
    assert_jobs_cache_empty(&paths.cache_dir);
    println!(
        "Phase 8 real offline STT verified: lang={}, windows={}, speech={}ms/{}ms, seg0={:?}",
        res.detected_language,
        res.speech_windows_count,
        res.speech_duration_ms,
        res.total_audio_ms,
        res.segments[0]
    );
}

/// Phase 8 패키징 검증:
/// `tauri.conf.json`에 버전이 중복 기재되지 않았고 번들 설정에 대용량 GPU 런타임·AI 모델이 미포함됨을 검증하고,
/// 릴리즈 설치 패키지가 생성된 경우 용량 상한(50 MiB 미만)을 검증한다.
#[test]
fn e2e_release_bundle_config_and_artifacts_exclude_heavy_runtimes() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let conf_path = manifest_dir.join("tauri.conf.json");
    let raw = fs::read_to_string(&conf_path).expect("read tauri.conf.json");
    let conf: serde_json::Value = serde_json::from_str(&raw).expect("parse tauri.conf.json");

    assert!(conf.get("version").is_none(), "버전은 Cargo.toml에서만 관리합니다");
    assert_eq!(conf["bundle"]["active"].as_bool(), Some(true));

    // resources / externalBin에 대용량 런타임·모델이 번들링되지 않아야 한다.
    let bundle_json = serde_json::to_string(&conf["bundle"]).expect("serialize bundle");
    let lower = bundle_json.to_lowercase();
    for forbidden in [
        "ffmpeg",
        "ffprobe",
        "whisper",
        "llama",
        "onnxruntime",
        ".gguf",
        ".onnx",
        "ggml-",
    ] {
        assert!(
            !lower.contains(forbidden),
            "초기 설치 패키지 설정에 온디맨드 대상 자산({forbidden})이 포함되면 안 됩니다"
        );
    }

    // 릴리즈 번들 산출물이 존재하면 대용량 런타임/모델 미포함 용량 상한을 검증한다.
    // Windows(NSIS)와 Linux(.deb)는 50 MiB 미만, Linux AppImage(GTK/시스템 라이브러리 일부 포함 가능)는 150 MiB 미만.
    let bundle_dir = manifest_dir.join("target").join("release").join("bundle");
    for (sub, max_bytes) in [
        ("nsis", 50 * 1024 * 1024u64),
        ("deb", 50 * 1024 * 1024u64),
        ("appimage", 150 * 1024 * 1024u64),
    ] {
        let dir = bundle_dir.join(sub);
        if !dir.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&dir).expect("read bundle dir").flatten() {
            let path = entry.path();
            if path.is_file() {
                let mut f = File::open(&path).expect("open installer");
                let mut head = [0u8; 4];
                let _ = f.read(&mut head);
                let size = fs::metadata(&path).expect("installer meta").len();
                assert!(size > 0, "설치 패키지 파일이 비어 있습니다: {}", path.display());
                assert!(
                    size < max_bytes,
                    "설치 패키지 용량이 경량 기준({max_bytes} bytes)을 초과했습니다 ({size} bytes): {}",
                    path.display()
                );
            }
        }
    }
}
