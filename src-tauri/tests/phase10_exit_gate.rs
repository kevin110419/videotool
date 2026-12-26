//! Phase 10 완료 조건: 자산 ID 기준 선택, 설정 반영, 이어받기, 자산 삭제, 이전 버전 자산 호환

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use videotool_lib::config::{load_or_init_config, update_config};
use videotool_lib::db::Database;
use videotool_lib::jobs::{
    JobContext, JobError, JobKind, JobRunner, JobSnapshot, JobStatus, NoopEventSink,
};
use videotool_lib::media::resolve_ffmpeg_tools;
use videotool_lib::paths::AppPaths;
use videotool_lib::runtime::assets::{
    asset_overview, delete_asset, delete_partial_downloads, FFMPEG_ASSET_ID,
};
use videotool_lib::runtime::downloader::{ensure_asset_installed, install_asset, sha256_hex};
use videotool_lib::runtime::hardware::{
    evaluate_hardware, BackendKind, CpuInfo, DriverCapabilities, HardwareProbeData, HardwareReport,
    TargetArch, TargetOs,
};
use videotool_lib::runtime::inventory::{
    get_installed_asset, list_installed_assets, upsert_installed_asset, InstalledAsset,
};
use videotool_lib::runtime::manifest::{
    default_catalog, ArchiveFormat, AssetRef, ManifestAsset, ManifestCatalog, ManifestSource,
    RuntimeComponent, DEFAULT_LLM_MODEL_ID, DEFAULT_SILERO_VAD_MODEL_ID, DEFAULT_WHISPER_MODEL_ID,
    MANIFEST_SCHEMA_VERSION,
};
use videotool_lib::runtime::{RuntimeError, RuntimeManager};
use videotool_lib::stt::run_stt_pipeline;

struct Fixture {
    _temp: TempDir,
    paths: AppPaths,
    db: Database,
    runner: JobRunner,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().expect("temp dir");
        let paths = AppPaths::from_root(temp.path().join("videotool"));
        paths.ensure_dirs().expect("ensure dirs");
        Self {
            db: Database::initialize(&paths.db_file).expect("init db"),
            runner: JobRunner::new(paths.cache_dir.clone()),
            paths,
            _temp: temp,
        }
    }

    fn start<F, Fut>(&self, task: F) -> tokio::task::JoinHandle<JobSnapshot>
    where
        F: FnOnce(JobContext, AppPaths, Database) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), RuntimeError>> + Send + 'static,
    {
        let (paths, db) = (self.paths.clone(), self.db.clone());
        self.runner
            .start_job(
                "테스트",
                JobKind::General,
                Arc::new(NoopEventSink),
                move |ctx| {
                    Box::pin(async move {
                        task(ctx, paths, db).await.map_err(|err| match err {
                            RuntimeError::Cancelled => JobError::Cancelled,
                            other => JobError::Execution(other.to_string()),
                        })
                    })
                },
            )
            .expect("start job")
            .join_handle
    }

    fn install(
        &self,
        source: &ManifestSource,
        id: &'static str,
    ) -> tokio::task::JoinHandle<JobSnapshot> {
        let source = source.clone();
        self.start(move |ctx, paths, db| async move {
            install_asset(&paths, &db, &source, id, &ctx)
                .await
                .map(|_| ())
        })
    }

    /// 파일이 설치된 상태를 만든다.
    fn register(
        &self,
        id: &str,
        component: RuntimeComponent,
        backend: Option<BackendKind>,
        sha256: &str,
    ) -> PathBuf {
        let root = if component.is_backend_specific() {
            &self.paths.runtimes_dir
        } else {
            &self.paths.models_dir
        };
        let dir = root.join(component.as_str()).join(id);
        fs::create_dir_all(&dir).expect("install dir");
        let entry = dir.join("entry.bin");
        fs::write(&entry, id).expect("entry");
        upsert_installed_asset(
            &self.db,
            &InstalledAsset {
                asset_id: id.to_string(),
                kind: component.kind(),
                component,
                backend,
                version: "old".to_string(),
                sha256: sha256.to_string(),
                size_bytes: id.len() as u64,
                install_dir: dir.to_string_lossy().into_owned(),
                entrypoint_path: Some(entry.to_string_lossy().into_owned()),
                installed_at: String::new(),
            },
        )
        .expect("register asset");
        entry
    }

    fn partial_bytes(&self) -> u64 {
        // Windows의 폴더 목록은 쓰는 중인 파일의 크기를 늦게 갱신하므로 파일마다 다시 조회한다.
        fs::read_dir(&self.paths.downloads_dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|e| fs::metadata(e.path()).ok())
                    .map(|m| m.len())
                    .sum()
            })
            .unwrap_or(0)
    }

    async fn wait_until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..500 {
            if done(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("시간 초과: {what}");
    }
}

fn unreachable_manifest() -> ManifestSource {
    ManifestSource::Url("http://127.0.0.1:9/manifest.json".to_string())
}

fn windows_hardware(available: Vec<BackendKind>) -> HardwareReport {
    let mut report = evaluate_hardware(HardwareProbeData {
        os: TargetOs::Windows,
        arch: TargetArch::X86_64,
        cpu: CpuInfo {
            brand: "Test CPU".to_string(),
            physical_cores: 4,
            logical_cores: 8,
            simd_features: Vec::new(),
        },
        total_memory_bytes: 16 * 1024 * 1024 * 1024,
        gpus: Vec::new(),
        drivers: DriverCapabilities::default(),
    });
    report.available_backends = available;
    report
}

/// 요청마다 `max_bytes`만 보내고 연결을 끊는 서버. 받은 Range 시작 위치를 기록한다.
struct RangeServer {
    url: String,
    max_bytes: Arc<Mutex<usize>>,
    /// 1KB마다 쉬는 시간(ms)
    delay_ms: Arc<Mutex<u64>>,
    requests: Arc<Mutex<Vec<Option<usize>>>>,
}

async fn spawn_range_server(body: Vec<u8>, supports_range: bool) -> RangeServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let server = RangeServer {
        url: format!("http://{}/model.bin", listener.local_addr().expect("addr")),
        max_bytes: Arc::new(Mutex::new(usize::MAX)),
        delay_ms: Arc::new(Mutex::new(0)),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let (max_bytes, delay_ms, requests) = (
        server.max_bytes.clone(),
        server.delay_ms.clone(),
        server.requests.clone(),
    );
    let body = Arc::new(body);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let body = body.clone();
            let (max_bytes, delay_ms, requests) =
                (max_bytes.clone(), delay_ms.clone(), requests.clone());
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase();
                let range = request.lines().find_map(|line| {
                    line.strip_prefix("range: bytes=")?
                        .trim_end_matches('-')
                        .parse::<usize>()
                        .ok()
                });
                requests.lock().expect("requests").push(range);
                let start = range.filter(|_| supports_range).unwrap_or(0);
                let status = if start > 0 {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len() - start
                );
                let _ = socket.write_all(header.as_bytes()).await;
                let limit = *max_bytes.lock().expect("max bytes");
                for chunk in body[start..].chunks(1024).take(limit.div_ceil(1024)) {
                    if socket.write_all(chunk).await.is_err() {
                        return;
                    }
                    let delay = *delay_ms.lock().expect("delay");
                    if delay > 0 {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                    }
                }
                let _ = socket.shutdown().await;
            });
        }
    });
    server
}

fn model_asset(id: &str, component: RuntimeComponent, url: &str, body: &[u8]) -> ManifestAsset {
    ManifestAsset {
        id: id.to_string(),
        kind: component.kind(),
        component,
        version: "1.0".to_string(),
        os: None,
        arch: None,
        backend: None,
        url: url.to_string(),
        sha256: sha256_hex(body),
        size_bytes: body.len() as u64,
        archive_format: ArchiveFormat::Raw,
        recommended_vram_mb: None,
        entrypoint: Some("model.bin".to_string()),
        companion_archives: Vec::new(),
    }
}

fn write_manifest(fixture: &Fixture, assets: Vec<ManifestAsset>) -> ManifestSource {
    let path = fixture.paths.root.join("manifest.json");
    let catalog = ManifestCatalog {
        schema_version: MANIFEST_SCHEMA_VERSION,
        catalog_version: "test".to_string(),
        min_app_version: None,
        assets,
    };
    fs::write(&path, serde_json::to_vec(&catalog).expect("json")).expect("write manifest");
    ManifestSource::LocalFile(path)
}

fn sample_body() -> Vec<u8> {
    (0..256 * 1024u32).map(|i| (i % 251) as u8).collect()
}

#[tokio::test]
async fn interrupted_downloads_resume_where_they_stopped() {
    let fixture = Fixture::new();
    let body = sample_body();
    let server = spawn_range_server(body.clone(), true).await;
    let source = write_manifest(
        &fixture,
        vec![model_asset(
            "model",
            RuntimeComponent::WhisperModel,
            &server.url,
            &body,
        )],
    );

    // 네트워크가 끊김
    *server.max_bytes.lock().expect("max") = 40 * 1024;
    let dropped = fixture.install(&source, "model").await.expect("join");
    assert_eq!(dropped.status, JobStatus::Failed);
    assert_eq!(fixture.partial_bytes(), 40 * 1024);

    // 사용자가 취소함
    *server.max_bytes.lock().expect("max") = usize::MAX;
    *server.delay_ms.lock().expect("delay") = 5;
    let job = fixture.install(&source, "model");
    fixture
        .wait_until("이어받기 시작", |f| f.partial_bytes() > 60 * 1024)
        .await;
    fixture.runner.cancel_active_job().expect("cancel");
    assert_eq!(job.await.expect("join").status, JobStatus::Cancelled);
    let after_cancel = fixture.partial_bytes();
    assert!(after_cancel > 60 * 1024 && after_cancel < body.len() as u64);

    // 앱을 다시 실행함: 새 작업 관리자와 캐시 정리 이후에도 받던 파일이 남아 있음
    let cache_lock = fixture.paths.lock_and_clear_cache();
    drop(cache_lock);
    let fixture = Fixture {
        runner: JobRunner::new(fixture.paths.cache_dir.clone()),
        ..fixture
    };

    // 일시정지하면 작업은 유지한 채 전송만 멈추고, 재개하면 이어받음
    let job = fixture.install(&source, "model");
    fixture
        .wait_until("다시 받기 시작", |f| {
            f.partial_bytes() > after_cancel + 20 * 1024
        })
        .await;
    fixture.runner.set_download_paused(true).expect("pause");
    fixture
        .wait_until("일시정지", |f| {
            f.runner
                .current_snapshot()
                .is_some_and(|s| s.download_paused == Some(true) && s.stage.contains("일시정지됨"))
        })
        .await;
    let paused_bytes = fixture.partial_bytes();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(fixture.partial_bytes(), paused_bytes);
    assert!(!job.is_finished());

    *server.delay_ms.lock().expect("delay") = 0;
    fixture.runner.set_download_paused(false).expect("resume");
    let finished = job.await.expect("join");
    assert_eq!(finished.status, JobStatus::Completed, "{finished:?}");
    assert_eq!(finished.download_paused, None);
    assert!(matches!(
        fixture.runner.set_download_paused(true),
        Err(JobError::NoActiveJob)
    ));

    let requests = server.requests.lock().expect("requests").clone();
    assert_eq!(
        requests,
        vec![
            None,
            Some(40 * 1024),
            Some(after_cancel as usize),
            Some(paused_bytes as usize)
        ]
    );
    let installed = get_installed_asset(&fixture.db, "model")
        .expect("db")
        .expect("installed");
    let entry = installed.entrypoint_path.expect("entry");
    assert_eq!(
        sha256_hex(&fs::read(entry).expect("read")),
        sha256_hex(&body)
    );
    assert_eq!(fixture.partial_bytes(), 0);
}

#[tokio::test]
async fn servers_without_range_support_and_corrupted_partial_files_are_handled() {
    let fixture = Fixture::new();
    let body = sample_body();
    let server = spawn_range_server(body.clone(), false).await;
    let source = write_manifest(
        &fixture,
        vec![model_asset(
            "model",
            RuntimeComponent::WhisperModel,
            &server.url,
            &body,
        )],
    );
    let part = fixture
        .paths
        .downloads_dir
        .join(format!("{}.part", sha256_hex(&body)));

    // 이어받기를 지원하지 않으면 처음부터 다시 받는다.
    fs::write(&part, &body[..1000]).expect("partial");
    let restarted = fixture.install(&source, "model").await.expect("join");
    assert_eq!(restarted.status, JobStatus::Completed, "{restarted:?}");

    // 크기는 같지만 내용이 다른 파일은 폐기하고, 다음 실행에서 정상적으로 받는다.
    fs::write(&part, vec![0u8; body.len()]).expect("corrupted");
    let corrupted = fixture.install(&source, "model").await.expect("join");
    assert_eq!(corrupted.status, JobStatus::Failed);
    assert!(!part.exists());
    let retried = fixture.install(&source, "model").await.expect("join");
    assert_eq!(retried.status, JobStatus::Completed, "{retried:?}");
}

#[tokio::test]
async fn deleting_an_asset_removes_files_and_record_but_never_during_a_job() {
    let fixture = Fixture::new();
    let entry = fixture.register(
        "whisper-a",
        RuntimeComponent::WhisperModel,
        None,
        &"1".repeat(64),
    );
    let kept = fixture.register(
        "whisper-b",
        RuntimeComponent::WhisperModel,
        None,
        &"2".repeat(64),
    );

    // 삭제도 작업으로 실행하므로, 다른 작업이 실행 중이면 시작되지 않는다.
    let (finish, wait) = tokio::sync::oneshot::channel::<()>();
    let running = fixture.start(move |_, _, _| async move {
        let _ = wait.await;
        Ok(())
    });
    assert!(matches!(
        fixture
            .runner
            .start_job("삭제", JobKind::General, Arc::new(NoopEventSink), |_| {
                Box::pin(async { Ok(()) })
            }),
        Err(JobError::AlreadyRunning { .. })
    ));
    finish.send(()).expect("finish");
    running.await.expect("join");
    assert!(entry.exists());

    delete_asset(&fixture.paths, &fixture.db, "whisper-a").expect("delete");
    assert!(!entry.parent().expect("dir").exists());
    assert!(kept.exists());
    let remaining = list_installed_assets(&fixture.db).expect("list");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].asset_id, "whisper-b");

    // 삭제 과정에서 만든 임시 폴더가 남지 않는다.
    let model_dirs = fs::read_dir(kept.parent().and_then(Path::parent).expect("models"));
    assert_eq!(model_dirs.expect("read dir").count(), 1);

    // 인벤토리의 경로가 앱 폴더 밖이면 지우지 않는다.
    let outside = TempDir::new().expect("outside");
    fs::write(outside.path().join("user.mp4"), b"user").expect("user file");
    let mut asset = remaining[0].clone();
    asset.asset_id = "outside".to_string();
    asset.install_dir = outside.path().to_string_lossy().into_owned();
    upsert_installed_asset(&fixture.db, &asset).expect("upsert");
    assert!(delete_asset(&fixture.paths, &fixture.db, "outside").is_err());
    assert!(outside.path().join("user.mp4").exists());

    fs::write(fixture.paths.downloads_dir.join("x.part"), b"partial").expect("partial");
    delete_partial_downloads(&fixture.paths).expect("delete partial");
    assert_eq!(fixture.partial_bytes(), 0);
}

/// VAD를 실행한 뒤에는 앱이 ONNX Runtime DLL을 계속 사용한다.
#[cfg(windows)]
#[tokio::test]
async fn assets_whose_dll_is_in_use_can_be_updated_and_deleted_without_leftovers() {
    let fixture = Fixture::new();
    let body = sample_body();
    let server = spawn_range_server(body.clone(), true).await;
    let source = write_manifest(
        &fixture,
        vec![model_asset(
            "model-a",
            RuntimeComponent::WhisperModel,
            &server.url,
            &body,
        )],
    );
    let jobs_dir = fixture.paths.cache_dir.join("jobs");
    let count = |dir: &Path| fs::read_dir(dir).expect("read dir").count();

    let snapshot = fixture.install(&source, "model-a").await.expect("join");
    assert_eq!(snapshot.status, JobStatus::Completed, "{snapshot:?}");
    let installed = get_installed_asset(&fixture.db, "model-a")
        .expect("db")
        .expect("installed");
    let dir = PathBuf::from(&installed.install_dir);
    let parent = dir.parent().expect("parent").to_path_buf();

    // Windows는 경로가 같은 DLL을 다시 읽지 않으므로 이름을 다르게 한다.
    let load_dll = |name: &str| {
        let dll = dir.join(name);
        let bundled = "resources/whisper-vulkan-windows-x64/vcomp140.dll";
        fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join(bundled), &dll).expect("copy dll");
        unsafe { libloading::Library::new(&dll) }.expect("load dll")
    };

    let before_update = load_dll("before-update.dll");
    let snapshot = fixture.install(&source, "model-a").await.expect("join");
    assert_eq!(snapshot.status, JobStatus::Completed, "{snapshot:?}");
    assert_eq!(count(&parent), 1);

    let before_delete = load_dll("before-delete.dll");
    delete_asset(&fixture.paths, &fixture.db, "model-a").expect("delete");
    assert!(get_installed_asset(&fixture.db, "model-a")
        .expect("db")
        .is_none());
    assert_eq!(count(&parent), 0);
    assert_eq!(count(&jobs_dir), 2);

    // 앱을 다시 시작하면 남은 파일을 비운다.
    drop((before_update, before_delete));
    let _lock = fixture.paths.lock_and_clear_cache().expect("cache lock");
    assert!(!jobs_dir.exists());
}

/// v1.1.0이 설치한 자산의 ID와 SHA-256
const V1_1_0_ASSETS: [(&str, RuntimeComponent, Option<BackendKind>, &str); 5] = [
    (
        "whisper-cuda-windows-x86_64",
        RuntimeComponent::Whisper,
        Some(BackendKind::Cuda),
        "34f872ce724ca1ff0a4afca481853e5ee74250f8cb22153e499f953562846039",
    ),
    (
        "llama-cuda-windows-x86_64",
        RuntimeComponent::Llama,
        Some(BackendKind::Cuda),
        "dced4fab3ebf0da06bf015412d7ea37efcfb0df32b9a00b2b3dc352cca8ae90d",
    ),
    (
        DEFAULT_WHISPER_MODEL_ID,
        RuntimeComponent::WhisperModel,
        None,
        "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1",
    ),
    (
        DEFAULT_SILERO_VAD_MODEL_ID,
        RuntimeComponent::VisionModel,
        None,
        "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31",
    ),
    (
        DEFAULT_LLM_MODEL_ID,
        RuntimeComponent::LlmModel,
        None,
        "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8",
    ),
];

#[tokio::test]
async fn assets_installed_by_v1_1_0_are_reused_and_only_changed_ones_offer_an_update() {
    let fixture = Fixture::new();
    for (id, component, backend, sha256) in V1_1_0_ASSETS {
        fixture.register(id, component, backend, sha256);
    }
    // 나중에 추가된 비전 모델이 있어도 STT는 Silero VAD를 사용한다.
    fixture.register(
        "vision-scene",
        RuntimeComponent::VisionModel,
        None,
        &"3".repeat(64),
    );

    let job = fixture.start(|ctx, paths, db| async move {
        for (id, component, backend, _) in V1_1_0_ASSETS {
            let wanted = match backend {
                Some(backend) => AssetRef::Runtime(component, backend),
                None => AssetRef::Model(id),
            };
            let found =
                ensure_asset_installed(&paths, &db, &unreachable_manifest(), wanted, &ctx).await?;
            assert!(found.already_installed);
            assert_eq!(found.asset.asset_id, id);
        }
        Ok(())
    });
    let snapshot = job.await.expect("join");
    assert_eq!(snapshot.status, JobStatus::Completed, "{snapshot:?}");

    let hardware = windows_hardware(vec![BackendKind::Cuda, BackendKind::Cpu]);
    let overview = asset_overview(
        &fixture.paths,
        &fixture.db,
        &ManifestSource::BuiltIn,
        &hardware,
    )
    .await
    .expect("overview");
    let updates: Vec<&str> = overview
        .assets
        .iter()
        .filter(|asset| asset.update_available)
        .map(|asset| asset.id.as_str())
        .collect();
    assert_eq!(updates, ["llama-cuda-windows-x86_64"]);
    assert!(overview.free_bytes.is_some_and(|bytes| bytes > 0));

    let find = |id: &str| overview.assets.iter().find(|asset| asset.id == id);
    let small = find("whisper-small-q8_0").expect("설치하지 않은 모델도 선택할 수 있음");
    assert!(small.installed.is_none() && small.download_bytes > 0);
    let vision = find("vision-scene").expect("카탈로그에 없는 설치 자산");
    assert_eq!(
        vision.installed.as_ref().expect("installed").disk_bytes,
        "vision-scene".len() as u64
    );
    assert!(
        find("llama-rocm-windows-x86_64").is_none(),
        "사용할 수 없는 백엔드"
    );
    assert!(find("whisper-cpu-linux-x86_64").is_none(), "다른 운영체제");
    assert!(find(FFMPEG_ASSET_ID).is_none());

    // 카탈로그에 연결할 수 없어도 설치된 자산은 관리할 수 있다.
    let ffmpeg_dir = fixture.paths.runtimes_dir.join("ffmpeg");
    fs::create_dir_all(&ffmpeg_dir).expect("ffmpeg dir");
    for name in ["ffmpeg", "ffprobe"] {
        fs::write(
            ffmpeg_dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
            b"bin",
        )
        .expect("ffmpeg file");
    }
    let offline = asset_overview(
        &fixture.paths,
        &fixture.db,
        &unreachable_manifest(),
        &hardware,
    )
    .await
    .expect("offline overview");
    assert!(offline.catalog_error.is_some());
    assert_eq!(offline.assets.len(), V1_1_0_ASSETS.len() + 2);
    assert!(offline
        .assets
        .iter()
        .any(|asset| asset.id == FFMPEG_ASSET_ID));
    delete_asset(&fixture.paths, &fixture.db, FFMPEG_ASSET_ID).expect("delete ffmpeg");
    assert!(!ffmpeg_dir.exists());
}

#[test]
fn cuda_13_5_runtime_keeps_the_previous_asset_id() {
    let catalog = default_catalog();
    for id in ["llama-cuda-windows-x86_64", "llama-cuda-linux-x86_64"] {
        let asset = catalog
            .assets
            .iter()
            .find(|asset| asset.id == id)
            .expect(id);
        assert!(asset.url.contains("cuda-13.5"));
        assert_eq!(asset.companion_archives.len(), 1);
        assert!(asset.companion_archives[0].url.contains("cuda-13.5"));
    }
}

/// 전달받은 인자를 기록하고 고정된 인식 결과를 쓰는 whisper-cli
fn write_mock_whisper(dir: &Path) -> PathBuf {
    fs::write(
        dir.join("mock.cjs"),
        r#"const fs = require("fs"); const args = process.argv.slice(2);
fs.writeFileSync(__dirname + "/args.json", JSON.stringify(args));
fs.writeFileSync(args[args.indexOf("-of") + 1] + ".json", JSON.stringify({
  result: { language: args[args.indexOf("-l") + 1] },
  transcription: [{ offsets: { from: 200, to: 900 }, text: "테스트" }],
}));"#,
    )
    .expect("mock js");
    #[cfg(windows)]
    {
        let entry = dir.join("whisper-cli.cmd");
        fs::write(&entry, "@echo off\r\nnode \"%~dp0mock.cjs\" %*\r\n").expect("cmd");
        entry
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let entry = dir.join("whisper-cli");
        fs::write(
            &entry,
            "#!/bin/sh\nexec node \"$(dirname \"$0\")/mock.cjs\" \"$@\"\n",
        )
        .expect("sh");
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o755)).expect("chmod");
        entry
    }
}

#[tokio::test]
async fn stt_uses_the_selected_model_and_settings_from_the_screen_and_the_text_editor() {
    let fixture = Fixture::new();
    let host_runtimes = AppPaths::resolve_default()
        .expect("host paths")
        .runtimes_dir;
    let Ok(ffmpeg) = resolve_ffmpeg_tools(&host_runtimes, None) else {
        println!("[Skip] FFmpeg가 없어 STT 설정 반영 검증을 건너뜁니다.");
        return;
    };
    let media = fixture.paths.root.join("tone.mp4");
    let status = Command::new(&ffmpeg.ffmpeg)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:a",
            "aac",
        ])
        .arg(&media)
        .status()
        .expect("ffmpeg");
    assert!(status.success());

    let cli = fixture.register(
        "whisper-cpu-test",
        RuntimeComponent::Whisper,
        Some(BackendKind::Cpu),
        &"4".repeat(64),
    );
    let cli_dir = cli.parent().expect("dir").to_path_buf();
    let mut runtime_asset = get_installed_asset(&fixture.db, "whisper-cpu-test")
        .expect("db")
        .expect("runtime");
    runtime_asset.entrypoint_path =
        Some(write_mock_whisper(&cli_dir).to_string_lossy().into_owned());
    upsert_installed_asset(&fixture.db, &runtime_asset).expect("upsert");
    let base = fixture.register(
        "whisper-base-q8_0",
        RuntimeComponent::WhisperModel,
        None,
        &"5".repeat(64),
    );
    let turbo = fixture.register(
        DEFAULT_WHISPER_MODEL_ID,
        RuntimeComponent::WhisperModel,
        None,
        &"6".repeat(64),
    );

    let run = || {
        let media = media.clone();
        let cli_dir = cli_dir.clone();
        let fixture = &fixture;
        async move {
            let result = Arc::new(Mutex::new(None));
            let slot = result.clone();
            let job = fixture.start(move |ctx, paths, db| async move {
                let runtime =
                    RuntimeManager::with_hardware(windows_hardware(vec![BackendKind::Cpu]));
                let (stt, _) = run_stt_pipeline(
                    &paths,
                    &db,
                    &runtime,
                    &media,
                    Some("http://127.0.0.1:9/manifest.json"),
                    &ctx,
                    |_| {},
                )
                .await
                .map_err(|err| RuntimeError::Archive(err.to_string()))?;
                *slot.lock().expect("slot") = Some(stt);
                Ok(())
            });
            let snapshot = job.await.expect("join");
            assert_eq!(snapshot.status, JobStatus::Completed, "{snapshot:?}");
            let args: Vec<String> =
                serde_json::from_slice(&fs::read(cli_dir.join("args.json")).expect("args"))
                    .expect("json");
            let stt = result.lock().expect("result").take().expect("stt result");
            (args, stt)
        }
    };
    let has = |args: &[String], flag: &str, value: &str| {
        args.windows(2)
            .any(|pair| pair[0] == flag && pair[1] == value)
    };

    // 설정 화면에서 저장. VAD를 끄면 ONNX Runtime과 Silero VAD가 없어도 전체 음성을 인식한다.
    update_config(&fixture.paths.config_file, |config| {
        config.media.ffmpeg_dir = ffmpeg
            .ffmpeg
            .parent()
            .expect("dir")
            .to_string_lossy()
            .into_owned();
        config.vad.enabled = false;
        config.whisper.model = "whisper-base-q8_0".to_string();
        config.whisper.language = "ko".to_string();
        config.whisper.use_previous_context = false;
        config.whisper.logprob_threshold = -0.5;
    })
    .expect("save settings");
    let (args, stt) = run().await;
    assert!(has(&args, "-m", &base.to_string_lossy()), "{args:?}");
    assert!(has(&args, "-l", "ko") && has(&args, "-mc", "0") && has(&args, "-lpt", "-0.50"));
    assert_eq!(stt.model_id, "whisper-base-q8_0");
    assert!(!stt.vad_enabled);
    assert_eq!(stt.speech_duration_ms, stt.total_audio_ms);
    assert_eq!(
        (stt.segments[0].start_ms, stt.segments[0].end_ms),
        (200, 900)
    );

    // 텍스트 편집기로 수정
    let raw = fs::read_to_string(&fixture.paths.config_file).expect("read config");
    let edited = raw
        .replace(
            "model = \"whisper-base-q8_0\"",
            &format!("model = \"{DEFAULT_WHISPER_MODEL_ID}\""),
        )
        .replace("language = \"ko\"", "language = \"ja\"")
        .replace("beam_size = 5", "beam_size = 2");
    fs::write(&fixture.paths.config_file, edited).expect("edit config");
    let (args, _) = run().await;
    assert!(has(&args, "-m", &turbo.to_string_lossy()), "{args:?}");
    assert!(has(&args, "-l", "ja") && has(&args, "-bs", "2") && has(&args, "-mc", "0"));
    assert!(
        !load_or_init_config(&fixture.paths.config_file)
            .expect("config")
            .recovered
    );
}
