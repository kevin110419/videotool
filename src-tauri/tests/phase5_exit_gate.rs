use flate2::write::GzEncoder;
use flate2::Compression;
use std::fs;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use videotool_lib::db::Database;
use videotool_lib::jobs::{JobError, JobEventSink, JobKind, JobRunner, JobSnapshot, JobStatus};
use videotool_lib::paths::AppPaths;
use videotool_lib::runtime::downloader::{ensure_asset_installed, sha256_hex, EnsureAssetOutcome};
use videotool_lib::runtime::fallback::{
    evaluate_backend_health, probe_sidecar_binary, BackendFailureKind,
};
use videotool_lib::runtime::hardware::{
    evaluate_hardware, BackendKind, CpuInfo, DriverCapabilities, HardwareProbeData, TargetArch,
    TargetOs,
};
use videotool_lib::runtime::inventory::list_installed_assets;
use videotool_lib::runtime::manifest::{
    ArchiveFormat, AssetKind, ManifestAsset, ManifestCatalog, ManifestSource, RuntimeComponent,
    MANIFEST_SCHEMA_VERSION,
};
use videotool_lib::runtime::RuntimeError;
use zip::write::SimpleFileOptions;

struct NoopSink;
impl JobEventSink for NoopSink {
    fn emit(&self, _snapshot: JobSnapshot) {}
}

fn build_tar_gz_bytes(file_name: &str, payload: &[u8]) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);

    let mut header = tar::Header::new_gnu();
    header.set_size(payload.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder
        .append_data(&mut header, file_name, payload)
        .expect("append tar entry");

    let encoder = builder.into_inner().expect("finish tar");
    encoder.finish().expect("finish gzip")
}

fn build_zip_with_raw_entry_name(entry_name: &str, payload: &[u8]) -> Vec<u8> {
    let mut cursor = io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        writer
            .start_file(entry_name, SimpleFileOptions::default())
            .expect("start entry");
        writer.write_all(payload).expect("write payload");
        writer.finish().expect("finish zip");
    }
    cursor.into_inner()
}

async fn spawn_file_server(routes: Vec<(String, Vec<u8>)>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let addr = listener.local_addr().expect("local addr");
    let routes = Arc::new(routes);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let routes_ref = routes.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");

                if let Some((_, body)) = routes_ref.iter().find(|(route, _)| route == path) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                } else {
                    let _ = socket
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                }
            });
        }
    });

    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn exit_gate_tar_gz_remote_manifest_download_and_offline_reuse() {
    let temp = TempDir::new().expect("temp dir");
    let paths = AppPaths::from_root(temp.path().join("videotool"));
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runner = JobRunner::new(paths.cache_dir.clone());

    let archive = build_tar_gz_bytes("llama-server", b"mock-llama-binary");
    let archive_sha = sha256_hex(&archive);

    let (base_url, server_handle) = spawn_file_server(vec![
        ("/llama-vulkan.tar.gz".to_string(), archive.clone()),
        (
            "/manifest.json".to_string(),
            serde_json::to_vec(&ManifestCatalog {
                schema_version: MANIFEST_SCHEMA_VERSION,
                catalog_version: "2026.12.19".to_string(),
                min_app_version: Some("0.1.0".to_string()),
                assets: vec![ManifestAsset {
                    id: "llama-vulkan-test".to_string(),
                    kind: AssetKind::Runtime,
                    component: RuntimeComponent::Llama,
                    version: "b5000".to_string(),
                    os: Some(TargetOs::current()),
                    arch: Some(TargetArch::current()),
                    backend: Some(BackendKind::Vulkan),
                    url: String::new(), // 아래에서 서버 주소 주입
                    sha256: archive_sha.clone(),
                    size_bytes: archive.len() as u64,
                    archive_format: ArchiveFormat::TarGz,
                    recommended_vram_mb: Some(6144),
                    entrypoint: Some("llama-server".to_string()),
                    companion_archives: Vec::new(),
                }],
            })
            .expect("serialize"),
        ),
    ])
    .await;
    server_handle.abort();

    // 실제 바인딩된 base_url을 매니페스트에 포함해 원격 HTTP 매니페스트 로드를 검증한다.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    drop(listener);
    let _ = base_url;

    let (server_url, server_handle) = {
        let listener = TcpListener::bind(addr).await.expect("rebind");
        let bound_url = format!("http://{}", listener.local_addr().expect("bound"));
        let manifest_bytes = serde_json::to_vec(&ManifestCatalog {
            schema_version: MANIFEST_SCHEMA_VERSION,
            catalog_version: "2026.12.19".to_string(),
            min_app_version: Some("0.1.0".to_string()),
            assets: vec![ManifestAsset {
                id: "llama-vulkan-test".to_string(),
                kind: AssetKind::Runtime,
                component: RuntimeComponent::Llama,
                version: "b5000".to_string(),
                os: Some(TargetOs::current()),
                arch: Some(TargetArch::current()),
                backend: Some(BackendKind::Vulkan),
                url: format!("{bound_url}/llama-vulkan.tar.gz"),
                sha256: archive_sha.clone(),
                size_bytes: archive.len() as u64,
                archive_format: ArchiveFormat::TarGz,
                recommended_vram_mb: Some(6144),
                entrypoint: Some("llama-server".to_string()),
                companion_archives: Vec::new(),
            }],
        })
        .expect("serialize manifest");

        let routes = Arc::new(vec![
            ("/manifest.json".to_string(), manifest_bytes),
            ("/llama-vulkan.tar.gz".to_string(), archive.clone()),
        ]);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let routes_ref = routes.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    if let Some((_, body)) = routes_ref.iter().find(|(r, _)| r == path) {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = socket.write_all(header.as_bytes()).await;
                        let _ = socket.write_all(body).await;
                    }
                });
            }
        });
        (bound_url, handle)
    };

    let manifest_source = ManifestSource::Url(format!("{server_url}/manifest.json"));
    let outcome_slot: Arc<Mutex<Option<EnsureAssetOutcome>>> = Arc::new(Mutex::new(None));
    let paths_c = paths.clone();
    let db_c = db.clone();
    let slot_c = outcome_slot.clone();
    let src_c = manifest_source.clone();

    let job = runner
        .start_job("원격 tar.gz 설치", JobKind::General, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let out = ensure_asset_installed(
                    &paths_c,
                    &db_c,
                    &src_c,
                    RuntimeComponent::Llama,
                    Some(BackendKind::Vulkan),
                    &ctx,
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *slot_c.lock().expect("slot") = Some(out);
                Ok(())
            })
        })
        .expect("start tar.gz job");

    let snap = job.join_handle.await.expect("join");
    assert_eq!(snap.status, JobStatus::Completed);

    let first = outcome_slot.lock().expect("slot").clone().expect("outcome");
    assert!(!first.already_installed);
    assert!(first.asset.exists_on_disk());
    assert_eq!(
        fs::read(first.asset.entrypoint_path.as_deref().expect("entry")).expect("read"),
        b"mock-llama-binary"
    );
    assert_eq!(list_installed_assets(&db).expect("list").len(), 1);

    // 서버를 중단한 완전 오프라인 상태에서 재요청 시 재다운로드 없이 즉시 로드됨
    server_handle.abort();
    let offline_slot: Arc<Mutex<Option<EnsureAssetOutcome>>> = Arc::new(Mutex::new(None));
    let paths_c2 = paths.clone();
    let db_c2 = db.clone();
    let slot_c2 = offline_slot.clone();

    let offline_job = runner
        .start_job("오프라인 재로드", JobKind::General, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                let out = ensure_asset_installed(
                    &paths_c2,
                    &db_c2,
                    &manifest_source,
                    RuntimeComponent::Llama,
                    Some(BackendKind::Vulkan),
                    &ctx,
                )
                .await
                .map_err(|e| JobError::Execution(e.to_string()))?;
                *slot_c2.lock().expect("slot") = Some(out);
                Ok(())
            })
        })
        .expect("start offline");

    let snap2 = offline_job.join_handle.await.expect("join offline");
    assert_eq!(snap2.status, JobStatus::Completed);
    let second = offline_slot.lock().expect("slot").clone().expect("second");
    assert!(second.already_installed);
    assert_eq!(second.asset.entrypoint_path, first.asset.entrypoint_path);
}

#[tokio::test]
async fn exit_gate_rejects_zip_slip_path_traversal_archives() {
    let temp = TempDir::new().expect("temp dir");
    let paths = AppPaths::from_root(temp.path().join("videotool"));
    paths.ensure_dirs().expect("ensure dirs");
    let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
    let runner = JobRunner::new(paths.cache_dir.clone());

    let evil_zip = build_zip_with_raw_entry_name("../escaped.txt", b"evil");
    let evil_sha = sha256_hex(&evil_zip);
    let (base_url, server_handle) =
        spawn_file_server(vec![("/evil.zip".to_string(), evil_zip.clone())]).await;

    let manifest_path = temp.path().join("evil-manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_string(&ManifestCatalog {
            schema_version: MANIFEST_SCHEMA_VERSION,
            catalog_version: "evil-test".to_string(),
            min_app_version: None,
            assets: vec![ManifestAsset {
                id: "evil-zip".to_string(),
                kind: AssetKind::Runtime,
                component: RuntimeComponent::Ort,
                version: "1.0".to_string(),
                os: Some(TargetOs::current()),
                arch: Some(TargetArch::current()),
                backend: Some(BackendKind::Cpu),
                url: format!("{base_url}/evil.zip"),
                sha256: evil_sha,
                size_bytes: evil_zip.len() as u64,
                archive_format: ArchiveFormat::Zip,
                recommended_vram_mb: None,
                entrypoint: None,
                companion_archives: Vec::new(),
            }],
        })
        .expect("json"),
    )
    .expect("write");

    let paths_c = paths.clone();
    let db_c = db.clone();
    let source = ManifestSource::LocalFile(manifest_path);

    let job = runner
        .start_job("Zip-Slip 차단 테스트", JobKind::General, Arc::new(NoopSink), move |ctx| {
            Box::pin(async move {
                match ensure_asset_installed(
                    &paths_c,
                    &db_c,
                    &source,
                    RuntimeComponent::Ort,
                    Some(BackendKind::Cpu),
                    &ctx,
                )
                .await
                {
                    Err(RuntimeError::UnsafeArchivePath(_)) => {
                        Err(JobError::Execution("unsafe archive blocked".to_string()))
                    }
                    other => panic!("expected UnsafeArchivePath, got {other:?}"),
                }
            })
        })
        .expect("start job");

    let snap = job.join_handle.await.expect("join");
    server_handle.abort();
    assert_eq!(snap.status, JobStatus::Failed);
    assert!(!paths.runtimes_dir.join("ort").join("escaped.txt").exists());
    assert!(list_installed_assets(&db).expect("list").is_empty());
}

#[tokio::test]
async fn exit_gate_hardware_selection_and_gpu_to_cpu_automatic_fallback() {
    let linux_cpu_only = evaluate_hardware(HardwareProbeData {
        os: TargetOs::Linux,
        arch: TargetArch::X86_64,
        cpu: CpuInfo {
            brand: "Intel Xeon".to_string(),
            physical_cores: 4,
            logical_cores: 8,
            simd_features: vec!["AVX2".to_string()],
        },
        total_memory_bytes: 16 * 1024 * 1024 * 1024,
        gpus: vec![],
        drivers: DriverCapabilities::default(),
    });
    assert_eq!(linux_cpu_only.recommended_backend, BackendKind::Cpu);

    // GPU 미지원 환경에서 CUDA 요청 시 크래시 없이 CPU로 자동 폴백
    let report = evaluate_backend_health(&linux_cpu_only, BackendKind::Cuda, None)
        .expect("fallback on unsupported gpu");
    assert!(report.fell_back_to_cpu);
    assert_eq!(report.active_backend, BackendKind::Cpu);
    let event = report.fallback_event.expect("fallback event");
    assert_eq!(event.failure_kind, BackendFailureKind::DriverIncompatible);
    assert!(event.user_message.contains("CPU"));

    // 존재하지 않는 사이드카 바이너리 프로빙 시 RuntimeMissing으로 분류됨
    let missing_probe = probe_sidecar_binary(
        std::path::Path::new("nonexistent-whisper-binary-for-test"),
        &["--help"],
        Duration::from_secs(2),
    )
    .await;
    assert!(matches!(
        missing_probe,
        Err((BackendFailureKind::RuntimeMissing, _))
    ));
}
