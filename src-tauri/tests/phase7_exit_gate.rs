use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessesToUpdate, System};
use tempfile::TempDir;
use videotool_lib::config::update_config;
use videotool_lib::db::Database;
use videotool_lib::jobs::{JobError, JobEventSink, JobKind, JobRunner, JobSnapshot, JobStatus};
use videotool_lib::paths::AppPaths;
use videotool_lib::runtime::downloader::sha256_hex;
use videotool_lib::runtime::fallback::{BackendFailureKind, FallbackEvent};
use videotool_lib::runtime::hardware::{
    evaluate_hardware, BackendKind, CpuInfo, DriverCapabilities, GpuAdapterInfo, GpuVendor,
    HardwareProbeData, TargetArch, TargetOs,
};
use videotool_lib::runtime::inventory::{upsert_installed_asset, InstalledAsset};
use videotool_lib::runtime::manifest::{AssetKind, RuntimeComponent, DEFAULT_LLM_MODEL_ID};
use videotool_lib::runtime::RuntimeManager;
use videotool_lib::subtitle::{export_srt_file, import_srt_file, SubtitleSegment};
use videotool_lib::translate::chunker::{verify_translation_alignment, TranslateStyle};
use videotool_lib::translate::{
    run_translate_pipeline, TranslateError, TranslateInputSource, TranslateRunResult,
};

struct NoopSink;
impl JobEventSink for NoopSink {
    fn emit(&self, _snapshot: JobSnapshot) {}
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
const ngl = Number(getArg("-ngl", "0"));
const dir = __dirname;
const configPath = path.join(dir, "mock_config.json");
const cfg = fs.existsSync(configPath) ? JSON.parse(fs.readFileSync(configPath, "utf8")) : {};

if (cfg.pidFile) {
  fs.appendFileSync(cfg.pidFile, `${process.pid}\n`, "utf8");
}

if (cfg.oomOnGpu && ngl > 0) {
  process.stderr.write("ggml_cuda: cudaErrorMemoryAllocation out of memory while loading Qwen3.5-9B\n");
  process.exit(1);
}

if (nCtx !== "8192") {
  process.stderr.write(`unexpected n_ctx: ${nCtx}\n`);
  process.exit(2);
}

const server = http.createServer((req, res) => {
  const auth = req.headers["authorization"] || "";
  if (auth !== `Bearer ${apiKey}`) {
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
    req.on("data", (chunk) => {
      raw += chunk;
    });
    req.on("end", () => {
      const handle = () => {
        const body = JSON.parse(raw);
        if (!body.chat_template_kwargs || body.chat_template_kwargs.enable_thinking !== false) {
          res.writeHead(400, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ error: "enable_thinking must be false" }));
          return;
        }
        if (!body.response_format || body.response_format.type !== "json_schema") {
          res.writeHead(400, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ error: "json_schema response_format required" }));
          return;
        }

        if (cfg.requestLog) {
          fs.appendFileSync(cfg.requestLog, JSON.stringify({ model: getArg("-m"), messages: body.messages }) + "\n", "utf8");
        }

        const userPayload = JSON.parse(body.messages[1].content);
        const items = userPayload.items || [];
        let content;

        if (cfg.faultMode === "split" && items.length === 20) {
          content = "{ malformed json output";
        } else if (cfg.faultMode === "split" && items.length === 10 && items[0].id === 1) {
          // 1개 세그먼트 누락 주입
          const partial = items.slice(0, 9).map((it) => ({
            id: it.id,
            text: `[KO] ${it.text}`,
          }));
          content = JSON.stringify({ translations: partial });
        } else {
          const translations = items.map((it) => ({
            id: it.id,
            text: `[KO] ${it.text}`,
          }));
          content = JSON.stringify({ translations });
        }

        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify({
            choices: [{ message: { role: "assistant", content } }],
          })
        );
      };

      if (cfg.delayMs && cfg.delayMs > 0) {
        if (cfg.inFlightMarker) {
          fs.writeFileSync(cfg.inFlightMarker, String(process.pid), "utf8");
        }
        setTimeout(handle, cfg.delayMs);
      } else {
        handle();
      }
    });
    return;
  }

  res.writeHead(404);
  res.end();
});

server.listen(port, "127.0.0.1");
"#
}

fn install_mock_llama_runtime(
    paths: &AppPaths,
    db: &Database,
    backend: BackendKind,
    mock_cfg: serde_json::Value,
) -> PathBuf {
    let dir = paths.runtimes_dir.join("llama").join(backend.as_str());
    fs::create_dir_all(&dir).expect("create mock llama dir");

    fs::write(dir.join("mock_llama_server.cjs"), mock_llama_server_js()).expect("write js");
    fs::write(
        dir.join("mock_config.json"),
        serde_json::to_string(&mock_cfg).expect("serialize mock cfg"),
    )
    .expect("write mock cfg");

    #[cfg(windows)]
    let entrypoint = {
        let cmd = dir.join("llama-server.cmd");
        fs::write(&cmd, "@echo off\r\nnode \"%~dp0mock_llama_server.cjs\" %*\r\n")
            .expect("write cmd");
        cmd
    };
    #[cfg(not(windows))]
    let entrypoint = {
        use std::os::unix::fs::PermissionsExt;
        let sh = dir.join("llama-server");
        fs::write(
            &sh,
            "#!/bin/sh\nexec node \"$(dirname \"$0\")/mock_llama_server.cjs\" \"$@\"\n",
        )
        .expect("write sh");
        fs::set_permissions(&sh, fs::Permissions::from_mode(0o755)).expect("chmod");
        sh
    };

    upsert_installed_asset(
        db,
        &InstalledAsset {
            asset_id: format!("llama-{}-mock", backend.as_str()),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Llama,
            backend: Some(backend),
            version: "mock".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 128,
            install_dir: dir.to_string_lossy().into_owned(),
            entrypoint_path: Some(entrypoint.to_string_lossy().into_owned()),
            installed_at: String::new(),
        },
    )
    .expect("upsert llama asset");

    entrypoint
}

fn install_mock_llm_model(paths: &AppPaths, db: &Database) -> PathBuf {
    install_mock_llm_model_as(paths, db, DEFAULT_LLM_MODEL_ID)
}

fn install_mock_llm_model_as(paths: &AppPaths, db: &Database, asset_id: &str) -> PathBuf {
    let dir = paths.models_dir.join("llm").join(asset_id);
    fs::create_dir_all(&dir).expect("create model dir");
    let model_path = dir.join("Qwen3.5-9B-Q4_K_M.gguf");
    fs::write(&model_path, b"GGUF-MOCK").expect("write model");

    upsert_installed_asset(
        db,
        &InstalledAsset {
            asset_id: asset_id.to_string(),
            kind: AssetKind::Model,
            component: RuntimeComponent::LlmModel,
            backend: None,
            version: "Qwen3.5-9B-Q4_K_M".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 9,
            install_dir: dir.to_string_lossy().into_owned(),
            entrypoint_path: Some(model_path.to_string_lossy().into_owned()),
            installed_at: String::new(),
        },
    )
    .expect("upsert llm model");

    model_path
}

fn cpu_only_runtime() -> RuntimeManager {
    let hw = evaluate_hardware(HardwareProbeData {
        os: TargetOs::current(),
        arch: TargetArch::current(),
        cpu: CpuInfo {
            brand: "Test CPU".to_string(),
            physical_cores: 4,
            logical_cores: 8,
            simd_features: vec!["AVX2".to_string()],
        },
        total_memory_bytes: 16 * 1024 * 1024 * 1024,
        gpus: Vec::new(),
        drivers: DriverCapabilities {
            cuda_available: false,
            cuda_driver_version: None,
            cuda_compute_capability: None,
            vulkan_available: false,
            rocm_available: false,
        },
    });
    RuntimeManager::with_hardware(hw)
}

fn cuda_gpu_runtime() -> RuntimeManager {
    let hw = evaluate_hardware(HardwareProbeData {
        os: TargetOs::current(),
        arch: TargetArch::current(),
        cpu: CpuInfo {
            brand: "Test CPU".to_string(),
            physical_cores: 8,
            logical_cores: 16,
            simd_features: vec!["AVX2".to_string()],
        },
        total_memory_bytes: 32 * 1024 * 1024 * 1024,
        gpus: vec![GpuAdapterInfo {
            name: "NVIDIA RTX 4060".to_string(),
            vendor: GpuVendor::Nvidia,
            vendor_id: 0x10DE,
            vram_bytes: Some(8 * 1024 * 1024 * 1024),
            is_software: false,
        }],
        drivers: DriverCapabilities {
            cuda_available: true,
            cuda_driver_version: Some(13_050),
            cuda_compute_capability: Some(89),
            vulkan_available: true,
            rocm_available: false,
        },
    });
    RuntimeManager::with_hardware(hw)
}

fn read_recorded_pids(pid_file: &Path) -> Vec<u32> {
    let Ok(raw) = fs::read_to_string(pid_file) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .collect()
}

fn assert_pids_exited(pids: &[u32]) {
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
            "llama-server 프로세스가 종료되지 않고 잔존해 있습니다: {still_alive:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[tokio::test]
async fn exit_gate_external_srt_and_stt_subtitles_translate_with_alignment_and_server_shutdown() {
    let temp = TempDir::new().expect("temp dir");
    let paths = AppPaths::from_root(temp.path().join("videotool"));
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runtime = Arc::new(cpu_only_runtime());
    let runner = JobRunner::new(paths.cache_dir.clone());

    let pid_file = temp.path().join("llama_pids.txt");
    install_mock_llm_model(&paths, &db);
    install_mock_llama_runtime(
        &paths,
        &db,
        BackendKind::Cpu,
        serde_json::json!({ "pidFile": pid_file.to_string_lossy() }),
    );

    // 1. 경로 A: 외부 SRT 파일 단독 입력 (원본 읽기 전용 보존 + 번역 + SRT 내보내기)
    let input_srt_path = temp.path().join("external_input.srt");
    let input_srt_body = "\
1\n00:00:01,000 --> 00:00:03,500\nHello everyone, welcome back.\n\n\
2\n00:00:04,000 --> 00:00:06,250\nToday we test local translation.\n\n\
3\n00:00:07,100 --> 00:00:09,800\nTimestamps must remain identical.\n";
    fs::write(&input_srt_path, input_srt_body).expect("write input srt");
    let original_sha = sha256_hex(&fs::read(&input_srt_path).expect("read original srt"));

    let imported = import_srt_file(&input_srt_path).expect("import external srt");
    let orig_segments = imported.segments.clone();

    let res_slot: Arc<Mutex<Option<TranslateRunResult>>> = Arc::new(Mutex::new(None));
    let paths_c = paths.clone();
    let db_c = db.clone();
    let rt_c = runtime.clone();
    let slot_c = res_slot.clone();
    let segs_c = orig_segments.clone();
    let src_path_c = imported.source_path.clone();

    let job_ext = runner
        .start_job("외부 SRT 번역", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let res = run_translate_pipeline(
                    &paths_c,
                    &db_c,
                    &rt_c,
                    segs_c,
                    None,
                    TranslateInputSource::ExternalFile,
                    src_path_c,
                    None,
                    &ctx,
                    |_| {},
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start external translate job");

    let snap_ext = job_ext.join_handle.await.expect("join ext");
    assert_eq!(snap_ext.status, JobStatus::Completed, "{snap_ext:?}");

    let ext_res = res_slot.lock().expect("slot").clone().expect("ext result");
    assert_eq!(ext_res.source, TranslateInputSource::ExternalFile);
    assert_eq!(ext_res.target_language, "ko");
    assert_eq!(ext_res.model_id, DEFAULT_LLM_MODEL_ID);
    verify_translation_alignment(&orig_segments, &ext_res.segments).expect("100% alignment");
    assert_eq!(ext_res.segments[0].text, "[KO] Hello everyone, welcome back.");

    // 원본 외부 SRT 파일은 비파괴(읽기 전용) 유지
    let after_sha = sha256_hex(&fs::read(&input_srt_path).expect("re-read original srt"));
    assert_eq!(original_sha, after_sha);

    // SRT(UTF-8, BOM 없음) 내보내기 및 재불러오기 무손실 검증
    let out_srt = temp.path().join("external_input_ko.srt");
    let exported = export_srt_file(&out_srt, &ext_res.segments, false).expect("export translated srt");
    assert_eq!(exported.encoding, "utf-8");
    assert!(!fs::read(&out_srt).expect("read out").starts_with(&[0xEF, 0xBB, 0xBF]));
    let reimported = import_srt_file(&out_srt).expect("reimport out");
    assert_eq!(reimported.segments.len(), 3);
    assert_eq!(reimported.segments[2].start_ms, 7_100);
    assert_eq!(reimported.segments[2].end_ms, 9_800);

    // 완료 직후 llama-server 프로세스 완전 종료 확인
    let pids_after_ext = read_recorded_pids(&pid_file);
    assert!(!pids_after_ext.is_empty(), "mock llama-server가 실행되어야 함");
    assert_pids_exited(&pids_after_ext);

    // 2. 경로 B: STT 생성 자막 입력 번역
    let stt_segments = vec![
        SubtitleSegment {
            id: "stt-1".to_string(),
            start_ms: 500,
            end_ms: 2_200,
            text: "First spoken sentence.".to_string(),
        },
        SubtitleSegment {
            id: "stt-2".to_string(),
            start_ms: 2_800,
            end_ms: 4_900,
            text: "Second spoken sentence.".to_string(),
        },
    ];

    let stt_slot: Arc<Mutex<Option<TranslateRunResult>>> = Arc::new(Mutex::new(None));
    let paths_c2 = paths.clone();
    let db_c2 = db.clone();
    let rt_c2 = runtime.clone();
    let stt_slot_c = stt_slot.clone();
    let stt_segs_c = stt_segments.clone();

    let job_stt = runner
        .start_job("STT 자막 번역", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let res = run_translate_pipeline(
                    &paths_c2,
                    &db_c2,
                    &rt_c2,
                    stt_segs_c,
                    None,
                    TranslateInputSource::SttSubtitles,
                    Some("C:\\videos\\sample.mp4".to_string()),
                    None,
                    &ctx,
                    |_| {},
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *stt_slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start stt translate job");

    let snap_stt = job_stt.join_handle.await.expect("join stt");
    assert_eq!(snap_stt.status, JobStatus::Completed, "{snap_stt:?}");

    let stt_res = stt_slot.lock().expect("slot").clone().expect("stt result");
    assert_eq!(stt_res.source, TranslateInputSource::SttSubtitles);
    verify_translation_alignment(&stt_segments, &stt_res.segments).expect("100% alignment");
    assert_eq!(stt_res.segments[0].text, "[KO] First spoken sentence.");
    assert_eq!(stt_res.segments[1].text, "[KO] Second spoken sentence.");

    let all_pids = read_recorded_pids(&pid_file);
    assert!(all_pids.len() >= 2);
    assert_pids_exited(&all_pids);
}

#[tokio::test]
async fn exit_gate_split_retry_recovers_malformed_and_missing_segment_responses() {
    let temp = TempDir::new().expect("temp dir");
    let paths = AppPaths::from_root(temp.path().join("videotool"));
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runtime = Arc::new(cpu_only_runtime());
    let runner = JobRunner::new(paths.cache_dir.clone());

    let pid_file = temp.path().join("split_pids.txt");
    install_mock_llm_model(&paths, &db);
    install_mock_llama_runtime(
        &paths,
        &db,
        BackendKind::Cpu,
        serde_json::json!({
            "pidFile": pid_file.to_string_lossy(),
            "faultMode": "split"
        }),
    );

    // 25개 세그먼트 -> 초기 청크 [1..=20] (JSON 파싱 오류 주입 -> 분할 [1..=10] 누락 오류 주입 -> [1..=5],[6..=10] 복구) + [21..=25] 정상
    let originals: Vec<SubtitleSegment> = (0..25)
        .map(|i| SubtitleSegment {
            id: format!("seg-{}", i + 1),
            start_ms: (i as u64) * 1_500,
            end_ms: (i as u64) * 1_500 + 1_200,
            text: format!("Line number {}", i + 1),
        })
        .collect();

    let res_slot: Arc<Mutex<Option<TranslateRunResult>>> = Arc::new(Mutex::new(None));
    let paths_c = paths.clone();
    let db_c = db.clone();
    let rt_c = runtime.clone();
    let slot_c = res_slot.clone();
    let orig_c = originals.clone();

    let job = runner
        .start_job("분할 재시도 복구 테스트", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let res = run_translate_pipeline(
                    &paths_c,
                    &db_c,
                    &rt_c,
                    orig_c,
                    None,
                    TranslateInputSource::ExternalFile,
                    None,
                    None,
                    &ctx,
                    |_| {},
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start split retry job");

    let snap = job.join_handle.await.expect("join");
    assert_eq!(snap.status, JobStatus::Completed, "{snap:?}");

    let res = res_slot.lock().expect("slot").clone().expect("result");
    assert_eq!(res.chunk_count, 2);
    assert_eq!(res.split_retry_count, 2);
    verify_translation_alignment(&originals, &res.segments).expect("100% alignment");
    for (i, seg) in res.segments.iter().enumerate() {
        assert_eq!(seg.text, format!("[KO] Line number {}", i + 1));
    }

    assert_pids_exited(&read_recorded_pids(&pid_file));
}

#[tokio::test]
async fn exit_gate_cancel_terminates_llama_server_process_immediately() {
    let temp = TempDir::new().expect("temp dir");
    let paths = AppPaths::from_root(temp.path().join("videotool"));
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runtime = Arc::new(cpu_only_runtime());
    let runner = JobRunner::new(paths.cache_dir.clone());

    let pid_file = temp.path().join("cancel_pids.txt");
    let in_flight_marker = temp.path().join("in_flight.txt");
    install_mock_llm_model(&paths, &db);
    install_mock_llama_runtime(
        &paths,
        &db,
        BackendKind::Cpu,
        serde_json::json!({
            "pidFile": pid_file.to_string_lossy(),
            "delayMs": 30000,
            "inFlightMarker": in_flight_marker.to_string_lossy()
        }),
    );

    let segments = vec![SubtitleSegment {
        id: "seg-1".to_string(),
        start_ms: 0,
        end_ms: 2_000,
        text: "Long running translation request".to_string(),
    }];

    let paths_c = paths.clone();
    let db_c = db.clone();
    let rt_c = runtime.clone();
    let job = runner
        .start_job("번역 취소 테스트", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                match run_translate_pipeline(
                    &paths_c,
                    &db_c,
                    &rt_c,
                    segments,
                    None,
                    TranslateInputSource::ExternalFile,
                    None,
                    None,
                    &ctx,
                    |_| {},
                )
                .await
                {
                    Err(TranslateError::Cancelled) => Err(JobError::Cancelled),
                    Ok(_) => Ok(()),
                    Err(other) => Err(JobError::Execution(other.to_string())),
                }
            })
        })
        .expect("start cancel job");

    // llama-server가 실제 번역 요청을 수신한 시점까지 대기 후 중도 취소한다.
    let wait_deadline = Instant::now() + Duration::from_secs(10);
    while !in_flight_marker.is_file() {
        assert!(
            Instant::now() < wait_deadline,
            "mock llama-server가 요청을 수신하지 못했습니다"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    runner.cancel_active_job().expect("cancel active translate job");
    let snap = job.join_handle.await.expect("join cancelled");
    assert_eq!(snap.status, JobStatus::Cancelled);

    let pids = read_recorded_pids(&pid_file);
    assert!(!pids.is_empty());
    assert_pids_exited(&pids);
}

#[tokio::test]
async fn exit_gate_gpu_oom_automatically_falls_back_to_cpu_backend() {
    let temp = TempDir::new().expect("temp dir");
    let paths = AppPaths::from_root(temp.path().join("videotool"));
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runtime = Arc::new(cuda_gpu_runtime());
    assert_eq!(runtime.active_backend(), BackendKind::Cuda);
    let runner = JobRunner::new(paths.cache_dir.clone());

    let pid_file = temp.path().join("oom_pids.txt");
    install_mock_llm_model(&paths, &db);
    install_mock_llama_runtime(
        &paths,
        &db,
        BackendKind::Cuda,
        serde_json::json!({
            "pidFile": pid_file.to_string_lossy(),
            "oomOnGpu": true
        }),
    );
    install_mock_llama_runtime(
        &paths,
        &db,
        BackendKind::Cpu,
        serde_json::json!({
            "pidFile": pid_file.to_string_lossy(),
            "oomOnGpu": false
        }),
    );

    let segments = vec![
        SubtitleSegment {
            id: "seg-1".to_string(),
            start_ms: 1_000,
            end_ms: 3_000,
            text: "GPU OOM fallback check".to_string(),
        },
        SubtitleSegment {
            id: "seg-2".to_string(),
            start_ms: 3_500,
            end_ms: 5_500,
            text: "CPU backend recovers translation".to_string(),
        },
    ];

    let res_slot: Arc<Mutex<Option<TranslateRunResult>>> = Arc::new(Mutex::new(None));
    let fallback_events: Arc<Mutex<Vec<FallbackEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let paths_c = paths.clone();
    let db_c = db.clone();
    let rt_c = runtime.clone();
    let slot_c = res_slot.clone();
    let fb_c = fallback_events.clone();
    let segs_c = segments.clone();

    let job = runner
        .start_job("GPU OOM CPU 폴백 테스트", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let res = run_translate_pipeline(
                    &paths_c,
                    &db_c,
                    &rt_c,
                    segs_c,
                    None,
                    TranslateInputSource::ExternalFile,
                    None,
                    None,
                    &ctx,
                    |event| {
                        fb_c.lock().expect("fb lock").push(event.clone());
                    },
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start fallback job");

    let snap = job.join_handle.await.expect("join fallback");
    assert_eq!(snap.status, JobStatus::Completed, "{snap:?}");

    let res = res_slot.lock().expect("slot").clone().expect("fallback result");
    assert_eq!(res.used_backend, BackendKind::Cpu);
    assert!(res.fell_back_to_cpu);
    let event = res.fallback_event.expect("fallback event");
    assert_eq!(event.from_backend, BackendKind::Cuda);
    assert_eq!(event.to_backend, BackendKind::Cpu);
    assert_eq!(event.failure_kind, BackendFailureKind::VramOom);
    assert_eq!(fallback_events.lock().expect("fb").len(), 1);
    assert_eq!(runtime.active_backend(), BackendKind::Cpu);

    verify_translation_alignment(&segments, &res.segments).expect("100% alignment");
    assert_eq!(res.segments[0].text, "[KO] GPU OOM fallback check");
    assert_pids_exited(&read_recorded_pids(&pid_file));
}

/// 실제 llama.cpp (`llama-server`) + `Qwen3.5-9B-Q4_K_M.gguf` 온디맨드 다운로드 및 번역 E2E 검증.
/// 대용량(약 5.7GB+) 모델 다운로드가 필요하므로 기본 테스트에서는 제외하며, 필요 시 `--ignored`로 실행한다.
#[tokio::test]
#[ignore]
async fn real_e2e_llama_server_qwen35_subtitle_translation() {
    let paths = AppPaths::resolve_default().expect("resolve app paths");
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runtime = Arc::new(RuntimeManager::initialize());
    let runner = JobRunner::new(paths.cache_dir.clone());

    let segments = vec![
        SubtitleSegment {
            id: "e2e-1".to_string(),
            start_ms: 1_000,
            end_ms: 3_500,
            text: "Hello everyone, welcome to today's broadcast.".to_string(),
        },
        SubtitleSegment {
            id: "e2e-2".to_string(),
            start_ms: 4_000,
            end_ms: 6_800,
            text: "This subtitle is translated locally without internet access.".to_string(),
        },
    ];

    let result_slot: Arc<Mutex<Option<TranslateRunResult>>> = Arc::new(Mutex::new(None));
    let paths_c = paths.clone();
    let db_c = db.clone();
    let rt_c = runtime.clone();
    let slot_c = result_slot.clone();
    let segs_c = segments.clone();

    let job = runner
        .start_job("Real E2E LLM 번역", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let res = run_translate_pipeline(
                    &paths_c,
                    &db_c,
                    &rt_c,
                    segs_c,
                    None,
                    TranslateInputSource::ExternalFile,
                    None,
                    None,
                    &ctx,
                    |_| {},
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *slot_c.lock().expect("slot") = Some(res);
                Ok(())
            })
        })
        .expect("start real translate job");

    let snap = job.join_handle.await.expect("join");
    assert_eq!(snap.status, JobStatus::Completed, "{snap:?}");
    let res = result_slot.lock().expect("slot").clone().expect("result");
    verify_translation_alignment(&segments, &res.segments).expect("100% alignment");
    println!(
        "[real E2E] backend={:?}, fallback={}, retries={}, segments={:?}",
        res.used_backend, res.fell_back_to_cpu, res.split_retry_count, res.segments
    );
}

/// Phase 11: 선택한 모델·대상 언어·스타일·글자 수·범위가 실제 추론 요청에 반영된다.
#[tokio::test]
async fn phase11_selected_options_and_range_reach_the_inference_request() {
    let temp = TempDir::new().expect("temp dir");
    let paths = AppPaths::from_root(temp.path().join("videotool"));
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runtime = Arc::new(cpu_only_runtime());
    let runner = JobRunner::new(paths.cache_dir.clone());

    let request_log = temp.path().join("requests.jsonl");
    install_mock_llm_model(&paths, &db);
    let selected_model = install_mock_llm_model_as(&paths, &db, "llm-qwen3.5-4b-q4_k_m");
    install_mock_llama_runtime(
        &paths,
        &db,
        BackendKind::Cpu,
        serde_json::json!({ "requestLog": request_log.to_string_lossy() }),
    );
    update_config(&paths.config_file, |config| {
        config.translate.model = "llm-qwen3.5-4b-q4_k_m".to_string();
        config.translate.target_language = "ja".to_string();
        config.translate.style = TranslateStyle::Formal;
        config.translate.max_line_chars = 13;
    })
    .expect("save options");

    let segments: Vec<SubtitleSegment> = (1..=6)
        .map(|i| SubtitleSegment {
            id: format!("s{i}"),
            start_ms: i * 1_000,
            end_ms: i * 1_000 + 900,
            text: format!("Line {i}"),
        })
        .collect();

    let slot: Arc<Mutex<Option<TranslateRunResult>>> = Arc::new(Mutex::new(None));
    let (paths_c, db_c, slot_c, segments_c) =
        (paths.clone(), db.clone(), slot.clone(), segments.clone());
    let snapshot = runner
        .start_job("범위 재번역", JobKind::AiInference, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let result = run_translate_pipeline(
                    &paths_c,
                    &db_c,
                    &runtime,
                    segments_c,
                    Some(2..4),
                    TranslateInputSource::SttSubtitles,
                    None,
                    None,
                    &ctx,
                    |_| {},
                )
                .await
                .map_err(|err| JobError::Execution(err.to_string()))?;
                *slot_c.lock().expect("slot") = Some(result);
                Ok(())
            })
        })
        .expect("start job")
        .join_handle
        .await
        .expect("join");
    assert_eq!(snapshot.status, JobStatus::Completed, "{snapshot:?}");

    let result = slot.lock().expect("slot").clone().expect("result");
    assert_eq!(result.model_id, "llm-qwen3.5-4b-q4_k_m");
    assert_eq!(result.target_language, "ja");
    assert_eq!(result.original_count, 2);
    verify_translation_alignment(&segments[2..4], &result.segments).expect("range only");

    let raw = fs::read_to_string(&request_log).expect("request log");
    let requests: Vec<serde_json::Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).expect("request json"))
        .collect();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], selected_model.to_string_lossy().as_ref());
    let system = requests[0]["messages"][0]["content"].as_str().expect("system");
    assert!(system.contains("into natural Japanese suitable"));
    assert!(system.contains("within about 13 characters"));
    assert!(system.ends_with(
        "Style: formal and polite. Use complete sentences and a consistent formal register. Avoid slang."
    ));
    let user: serde_json::Value =
        serde_json::from_str(requests[0]["messages"][1]["content"].as_str().expect("user"))
            .expect("user json");
    assert_eq!(user["target_language"], "Japanese");
    assert_eq!(user["items"].as_array().expect("items").len(), 2);
    assert_eq!(user["items"][0]["text"], "Line 3");
    assert_eq!(user["context_before"][0]["text"], "Line 1");
    assert_eq!(user["context_after"][1]["text"], "Line 6");
}
