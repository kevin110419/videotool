use crate::db::Database;
use crate::jobs::JobContext;
use crate::paths::AppPaths;
use crate::runtime::hardware::{BackendKind, TargetArch, TargetOs};
use crate::runtime::inventory::{
    find_installed_asset, get_installed_asset, upsert_installed_asset, InstalledAsset,
};
use crate::runtime::manifest::{
    load_manifest, match_asset, validate_relative_path, ArchiveFormat, ManifestAsset,
    ManifestSource, RuntimeComponent,
};
use crate::runtime::RuntimeError;
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use tar::Archive;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;
use zip::ZipArchive;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnsureAssetOutcome {
    pub asset: InstalledAsset,
    pub already_installed: bool,
}

/// 자산 종류·컴포넌트·백엔드에 따라 OS 표준 앱 데이터 디렉터리 내 설치 경로를 결정한다.
pub fn resolve_install_dir(paths: &AppPaths, asset: &ManifestAsset) -> PathBuf {
    match asset.component {
        RuntimeComponent::Whisper => paths
            .runtimes_dir
            .join("whisper")
            .join(asset.backend.unwrap_or(BackendKind::Cpu).as_str()),
        RuntimeComponent::Llama => paths
            .runtimes_dir
            .join("llama")
            .join(asset.backend.unwrap_or(BackendKind::Cpu).as_str()),
        RuntimeComponent::Ort => paths
            .runtimes_dir
            .join("ort")
            .join(asset.backend.unwrap_or(BackendKind::Cpu).as_str()),
        RuntimeComponent::Ffmpeg => paths.runtimes_dir.join("ffmpeg"),
        RuntimeComponent::WhisperModel => paths.models_dir.join("whisper").join(&asset.id),
        RuntimeComponent::LlmModel => paths.models_dir.join("llm").join(&asset.id),
        RuntimeComponent::VisionModel => paths.models_dir.join("vision").join(&asset.id),
    }
}

/// 이미 설치되어 디스크에 존재하는 자산이 있으면 네트워크 접근 없이 즉시 반환한다.
pub fn lookup_offline_installed_asset(
    db: &Database,
    component: RuntimeComponent,
    backend: Option<BackendKind>,
) -> Result<Option<InstalledAsset>, RuntimeError> {
    let query_backend = if component.is_backend_specific() {
        Some(backend.unwrap_or(BackendKind::Cpu))
    } else {
        None
    };

    if let Some(record) = find_installed_asset(db, component, query_backend)? {
        if record.exists_on_disk() {
            return Ok(Some(record));
        }
    }
    Ok(None)
}

/// 온디맨드 자산 준비: 로컬 인벤토리 확인(오프라인 즉시 로드) → 매니페스트 매칭 → 스트리밍 다운로드 → SHA-256 검증 → 압축 해제 → 원자적 배치 → SQLite 기록.
pub async fn ensure_asset_installed(
    paths: &AppPaths,
    db: &Database,
    manifest_source: &ManifestSource,
    component: RuntimeComponent,
    backend: Option<BackendKind>,
    ctx: &JobContext,
) -> Result<EnsureAssetOutcome, RuntimeError> {
    ctx.check_cancelled()?;
    ctx.report_progress(2, "로컬 설치 인벤토리를 확인하는 중...");

    if let Some(installed) = lookup_offline_installed_asset(db, component, backend)? {
        ctx.report_progress(100, "이미 설치된 자산을 오프라인에서 로드했습니다.");
        return Ok(EnsureAssetOutcome {
            asset: installed,
            already_installed: true,
        });
    }

    let client = reqwest::Client::builder()
        .user_agent(concat!("videotool/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| RuntimeError::Network(err.to_string()))?;

    ctx.report_progress(5, "원격 자산 카탈로그(manifest.json)를 불러오는 중...");
    let catalog = load_manifest(manifest_source, &client, ctx.cancel_token()).await?;

    let os = TargetOs::current();
    let arch = TargetArch::current();
    let asset = match_asset(&catalog, component, os, arch, backend)
        .ok_or_else(|| RuntimeError::AssetNotFound {
            component: component.as_str().to_string(),
            os: os.as_str().to_string(),
            arch: arch.as_str().to_string(),
            backend: backend.map(|b| b.as_str().to_string()),
        })?
        .clone();

    // 매니페스트의 동일 자산 ID가 이미 설치되어 있고 해시와 파일이 유효하면 재다운로드하지 않는다.
    if let Some(existing) = get_installed_asset(db, &asset.id)? {
        if existing.sha256.eq_ignore_ascii_case(&asset.sha256) && existing.exists_on_disk() {
            ctx.report_progress(100, "이미 설치된 자산을 확인했습니다.");
            return Ok(EnsureAssetOutcome {
                asset: existing,
                already_installed: true,
            });
        }
    }

    install_manifest_asset(paths, db, &client, &asset, ctx).await
}

pub async fn install_manifest_asset(
    paths: &AppPaths,
    db: &Database,
    client: &reqwest::Client,
    asset: &ManifestAsset,
    ctx: &JobContext,
) -> Result<EnsureAssetOutcome, RuntimeError> {
    ctx.check_cancelled()?;

    let temp_dir = ctx.temp_dir();
    fs::create_dir_all(temp_dir).map_err(|source| RuntimeError::Io {
        path: temp_dir.to_path_buf(),
        source,
    })?;

    let part_path = temp_dir.join(format!("{}.part", asset.id));
    ctx.register_temp_path(part_path.clone());

    ctx.report_progress(8, format!("'{}' 다운로드를 시작합니다...", asset.id));
    let (downloaded_bytes, actual_sha256) =
        stream_download_and_hash(client, &asset.url, asset.size_bytes, &part_path, ctx).await?;

    ctx.check_cancelled()?;
    ctx.report_progress(88, "SHA-256 무결성을 검증하는 중...");

    if !actual_sha256.eq_ignore_ascii_case(&asset.sha256) {
        let _ = fs::remove_file(&part_path);
        return Err(RuntimeError::ChecksumMismatch {
            expected: asset.sha256.to_ascii_lowercase(),
            actual: actual_sha256,
        });
    }

    ctx.check_cancelled()?;
    ctx.report_progress(92, "자산 압축 해제 및 원자적 배치를 수행하는 중...");

    let final_dir = resolve_install_dir(paths, asset);
    let parent_dir = final_dir.parent().ok_or_else(|| RuntimeError::Io {
        path: final_dir.clone(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "설치 상위 디렉터리 없음"),
    })?;
    fs::create_dir_all(parent_dir).map_err(|source| RuntimeError::Io {
        path: parent_dir.to_path_buf(),
        source,
    })?;

    // 동일 볼륨에서 원자적 rename이 가능하도록 최종 경로 옆에 스테이징 디렉터리를 둔다.
    let staging_dir = parent_dir.join(format!(".staging-{}-{}", asset.id, Uuid::new_v4()));
    fs::create_dir_all(&staging_dir).map_err(|source| RuntimeError::Io {
        path: staging_dir.clone(),
        source,
    })?;
    ctx.register_temp_path(staging_dir.clone());

    let extract_part = part_path.clone();
    let extract_staging = staging_dir.clone();
    let archive_format = asset.archive_format;
    let raw_file_name = asset
        .entrypoint
        .clone()
        .unwrap_or_else(|| format!("{}.bin", asset.id));

    tokio::task::spawn_blocking(move || {
        stage_downloaded_payload(
            &extract_part,
            &extract_staging,
            archive_format,
            &raw_file_name,
        )
    })
    .await
    .map_err(|err| RuntimeError::Archive(format!("압축 해제 스레드 실패: {err}")))??;

    // 동반 런타임 아카이브(예: CUDA cudart/cublas DLL)가 있으면 SHA-256 검증 후 동일 스테이징 경로에 병합 추출한다.
    let mut total_downloaded_bytes = downloaded_bytes;
    for (idx, companion) in asset.companion_archives.iter().enumerate() {
        ctx.check_cancelled()?;
        let comp_part = temp_dir.join(format!("{}.companion-{idx}.part", asset.id));
        ctx.register_temp_path(comp_part.clone());
        ctx.report_progress(
            93,
            format!("'{}' 동반 런타임({})을 다운로드하는 중...", asset.id, idx + 1),
        );
        let (comp_bytes, comp_sha) = stream_download_and_hash(
            client,
            &companion.url,
            companion.size_bytes,
            &comp_part,
            ctx,
        )
        .await?;

        if !comp_sha.eq_ignore_ascii_case(&companion.sha256) {
            let _ = fs::remove_file(&comp_part);
            return Err(RuntimeError::ChecksumMismatch {
                expected: companion.sha256.to_ascii_lowercase(),
                actual: comp_sha,
            });
        }

        let comp_part_extract = comp_part.clone();
        let comp_staging = staging_dir.clone();
        let comp_format = companion.archive_format;
        let comp_raw_name = format!("{}.companion-{idx}.bin", asset.id);
        tokio::task::spawn_blocking(move || {
            stage_downloaded_payload(
                &comp_part_extract,
                &comp_staging,
                comp_format,
                &comp_raw_name,
            )
        })
        .await
        .map_err(|err| RuntimeError::Archive(format!("동반 아카이브 압축 해제 실패: {err}")))??;

        let _ = fs::remove_file(&comp_part);
        total_downloaded_bytes = total_downloaded_bytes.saturating_add(comp_bytes);
    }

    ctx.check_cancelled()?;

    if let Some(entry_rel) = asset.entrypoint.as_deref() {
        validate_relative_path(Path::new(entry_rel))?;
        let staged_entry = staging_dir.join(entry_rel);
        if !staged_entry.is_file() {
            return Err(RuntimeError::Archive(format!(
                "압축 해제 결과에 필수 진입 파일('{entry_rel}')이 없습니다."
            )));
        }
    }

    atomic_replace_dir(&staging_dir, &final_dir)?;

    let _ = fs::remove_file(&part_path);

    let entrypoint_path = asset
        .entrypoint
        .as_deref()
        .map(|rel| final_dir.join(rel).to_string_lossy().into_owned());

    ctx.report_progress(98, "설치 인벤토리를 저장하는 중...");
    let installed = InstalledAsset {
        asset_id: asset.id.clone(),
        kind: asset.kind,
        component: asset.component,
        backend: asset.backend,
        version: asset.version.clone(),
        sha256: actual_sha256,
        size_bytes: total_downloaded_bytes,
        install_dir: final_dir.to_string_lossy().into_owned(),
        entrypoint_path,
        installed_at: String::new(),
    };
    upsert_installed_asset(db, &installed)?;

    let persisted = get_installed_asset(db, &asset.id)?.unwrap_or(installed);
    ctx.report_progress(100, "온디맨드 자산 준비가 완료되었습니다.");

    Ok(EnsureAssetOutcome {
        asset: persisted,
        already_installed: false,
    })
}

async fn stream_download_and_hash(
    client: &reqwest::Client,
    url: &str,
    expected_size_hint: u64,
    dest_path: &Path,
    ctx: &JobContext,
) -> Result<(u64, String), RuntimeError> {
    let mut response = tokio::select! {
        _ = ctx.cancel_token().cancelled() => return Err(RuntimeError::Cancelled),
        res = client.get(url).send() => res.map_err(|err| RuntimeError::Network(err.to_string()))?,
    };

    let status = response.status();
    if !status.is_success() {
        return Err(RuntimeError::Network(format!(
            "자산 다운로드 HTTP 오류 ({status}): {url}"
        )));
    }

    let total_bytes = response
        .content_length()
        .filter(|&len| len > 0)
        .or_else(|| (expected_size_hint > 0).then_some(expected_size_hint));

    let mut file = tokio::fs::File::create(dest_path)
        .await
        .map_err(|source| RuntimeError::Io {
            path: dest_path.to_path_buf(),
            source,
        })?;

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_percent: u8 = 8;

    loop {
        let next_chunk = tokio::select! {
            _ = ctx.cancel_token().cancelled() => {
                drop(file);
                let _ = fs::remove_file(dest_path);
                return Err(RuntimeError::Cancelled);
            }
            chunk = response.chunk() => {
                chunk.map_err(|err| RuntimeError::Network(err.to_string()))?
            }
        };

        let Some(bytes) = next_chunk else {
            break;
        };

        file.write_all(&bytes)
            .await
            .map_err(|source| RuntimeError::Io {
                path: dest_path.to_path_buf(),
                source,
            })?;
        hasher.update(&bytes);
        downloaded = downloaded.saturating_add(bytes.len() as u64);

        if let Some(total) = total_bytes {
            let pct = 8 + ((downloaded.saturating_mul(77)) / total.max(1)).min(77) as u8;
            if pct > last_percent {
                last_percent = pct;
                ctx.report_progress(
                    pct,
                    format!(
                        "다운로드 중... ({:.1} MB / {:.1} MB)",
                        downloaded as f64 / (1024.0 * 1024.0),
                        total as f64 / (1024.0 * 1024.0)
                    ),
                );
            }
        }
    }

    file.flush().await.map_err(|source| RuntimeError::Io {
        path: dest_path.to_path_buf(),
        source,
    })?;
    drop(file);

    let digest = hasher.finalize();
    let hex_hash = bytes_to_hex(&digest);
    Ok((downloaded, hex_hash))
}

fn stage_downloaded_payload(
    part_path: &Path,
    staging_dir: &Path,
    format: ArchiveFormat,
    raw_file_name: &str,
) -> Result<(), RuntimeError> {
    match format {
        ArchiveFormat::Raw => {
            let rel = Path::new(raw_file_name);
            validate_relative_path(rel)?;
            let target = staging_dir.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|source| RuntimeError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            fs::copy(part_path, &target).map_err(|source| RuntimeError::Io {
                path: target,
                source,
            })?;
            Ok(())
        }
        ArchiveFormat::Zip => extract_zip(part_path, staging_dir),
        ArchiveFormat::TarGz => extract_tar_gz(part_path, staging_dir),
    }
}

fn extract_zip(archive_path: &Path, dest_dir: &Path) -> Result<(), RuntimeError> {
    let file = File::open(archive_path).map_err(|source| RuntimeError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| RuntimeError::Archive(format!("ZIP 열기 실패: {err}")))?;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|err| RuntimeError::Archive(format!("ZIP 항목 읽기 실패: {err}")))?;
        let Some(rel_path) = entry.enclosed_name().map(PathBuf::from) else {
            return Err(RuntimeError::UnsafeArchivePath(entry.name().to_string()));
        };
        validate_relative_path(&rel_path)?;

        let out_path = dest_dir.join(&rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|source| RuntimeError::Io {
                path: out_path,
                source,
            })?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|source| RuntimeError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            let mut out_file = File::create(&out_path).map_err(|source| RuntimeError::Io {
                path: out_path.clone(),
                source,
            })?;
            io::copy(&mut entry, &mut out_file).map_err(|source| RuntimeError::Io {
                path: out_path.clone(),
                source,
            })?;

            #[cfg(unix)]
            if let Some(mode) = entry.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode));
            }
        }
    }
    Ok(())
}

fn extract_tar_gz(archive_path: &Path, dest_dir: &Path) -> Result<(), RuntimeError> {
    let file = File::open(archive_path).map_err(|source| RuntimeError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);

    let entries = archive
        .entries()
        .map_err(|err| RuntimeError::Archive(format!("tar.gz 항목 열거 실패: {err}")))?;

    for entry_res in entries {
        let mut entry = entry_res
            .map_err(|err| RuntimeError::Archive(format!("tar.gz 항목 읽기 실패: {err}")))?;
        let entry_path = entry
            .path()
            .map_err(|err| RuntimeError::Archive(format!("tar.gz 경로 읽기 실패: {err}")))?
            .into_owned();
        validate_relative_path(&entry_path)?;

        let out_path = dest_dir.join(&entry_path);
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            fs::create_dir_all(&out_path).map_err(|source| RuntimeError::Io {
                path: out_path,
                source,
            })?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|source| RuntimeError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            // 상위 디렉터리 탈출(..)이나 절대 경로 링크는 보안 오류로 차단한다.
            let link_target = entry
                .link_name()
                .map_err(|err| RuntimeError::Archive(format!("tar.gz 링크 대상 읽기 실패: {err}")))?
                .filter(|target| validate_relative_path(target).is_ok())
                .ok_or_else(|| {
                    RuntimeError::UnsafeArchivePath(entry_path.to_string_lossy().into_owned())
                })?;
            let linked = if entry_type.is_hard_link() {
                fs::hard_link(dest_dir.join(&link_target), &out_path)
            } else {
                create_symlink(&link_target, &out_path)
            };
            linked.map_err(|source| RuntimeError::Io {
                path: out_path,
                source,
            })?;
        } else if entry_type.is_file() {
            let mut out_file = File::create(&out_path).map_err(|source| RuntimeError::Io {
                path: out_path.clone(),
                source,
            })?;
            io::copy(&mut entry, &mut out_file).map_err(|source| RuntimeError::Io {
                path: out_path.clone(),
                source,
            })?;

            #[cfg(unix)]
            if let Ok(mode) = entry.header().mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode));
            }
        }
    }
    Ok(())
}

/// Linux 실행 파일은 `libllama.so.0` 같은 링크 이름으로 공유 라이브러리를 찾으므로 링크도 풀어야 한다.
#[cfg(unix)]
fn create_symlink(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Windows용 자산은 심볼릭 링크를 쓰지 않으며, 링크를 만들려면 관리자 권한이 필요하므로 건너뛴다.
#[cfg(not(unix))]
fn create_symlink(_target: &Path, _link: &Path) -> io::Result<()> {
    Ok(())
}

fn atomic_replace_dir(staging_dir: &Path, final_dir: &Path) -> Result<(), RuntimeError> {
    let backup_dir = final_dir.with_file_name(format!(
        ".backup-{}-{}",
        final_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("asset"),
        Uuid::new_v4()
    ));

    let had_existing = final_dir.exists();
    if had_existing {
        fs::rename(final_dir, &backup_dir).map_err(|source| RuntimeError::Io {
            path: final_dir.to_path_buf(),
            source,
        })?;
    }

    if let Err(err) = fs::rename(staging_dir, final_dir) {
        if had_existing {
            let _ = fs::rename(&backup_dir, final_dir);
        }
        return Err(RuntimeError::Io {
            path: final_dir.to_path_buf(),
            source: err,
        });
    }

    if had_existing {
        let _ = fs::remove_dir_all(&backup_dir);
    }
    Ok(())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    bytes_to_hex(&digest)
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobError, JobEventSink, JobKind, JobRunner, JobSnapshot, JobStatus};
    use crate::runtime::manifest::{AssetKind, ManifestCatalog, MANIFEST_SCHEMA_VERSION};
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use zip::write::SimpleFileOptions;

    struct RecordingSink {
        snapshots: Mutex<Vec<JobSnapshot>>,
    }

    impl RecordingSink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                snapshots: Mutex::new(Vec::new()),
            })
        }

        fn all(&self) -> Vec<JobSnapshot> {
            self.snapshots.lock().expect("sink lock").clone()
        }
    }

    impl JobEventSink for RecordingSink {
        fn emit(&self, snapshot: JobSnapshot) {
            self.snapshots.lock().expect("sink lock").push(snapshot);
        }
    }

    fn build_zip_bytes(file_name: &str, contents: &[u8]) -> Vec<u8> {
        let mut cursor = io::Cursor::new(Vec::new());
        {
            let mut zip_writer = zip::ZipWriter::new(&mut cursor);
            zip_writer
                .start_file(file_name, SimpleFileOptions::default())
                .expect("start zip file");
            zip_writer.write_all(contents).expect("write zip body");
            zip_writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    fn build_tar_gz_with_link(entry_type: tar::EntryType, link: &str, target: &str) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o755);
        builder
            .append_data(&mut header, "llama/libllama.so.0.1", &b"lib"[..])
            .expect("append library");
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(entry_type);
        header.set_size(0);
        builder
            .append_link(&mut header, link, target)
            .expect("append link");
        builder
            .into_inner()
            .and_then(|gz| gz.finish())
            .expect("finish tar.gz")
    }

    #[test]
    fn extracts_library_links_and_rejects_links_that_leave_the_archive() {
        let temp = TempDir::new().expect("temp dir");
        let archive = temp.path().join("runtime.tar.gz");
        let extract = |entry_type, target: &str, dest: &str| {
            let bytes = build_tar_gz_with_link(entry_type, "llama/libllama.so.0", target);
            fs::write(&archive, bytes).expect("write archive");
            let dest = temp.path().join(dest);
            extract_tar_gz(&archive, &dest).map(|()| dest.join("llama").join("libllama.so.0"))
        };

        let hard_link = extract(tar::EntryType::Link, "llama/libllama.so.0.1", "hard")
            .expect("extract hard link");
        assert_eq!(fs::read(hard_link).expect("read hard link"), b"lib");

        let symlink = extract(tar::EntryType::Symlink, "libllama.so.0.1", "symbolic")
            .expect("extract symbolic link");
        if cfg!(unix) {
            assert_eq!(fs::read(symlink).expect("read symbolic link"), b"lib");
        }

        for target in ["../../outside", "/etc/passwd"] {
            assert!(matches!(
                extract(tar::EntryType::Symlink, target, "unsafe"),
                Err(RuntimeError::UnsafeArchivePath(_))
            ));
        }
    }

    async fn spawn_mock_http_server(
        routes: Vec<(String, Vec<u8>, Option<Duration>)>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock http server");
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

                    if let Some((_, body, chunk_delay)) =
                        routes_ref.iter().find(|(route, _, _)| route == path)
                    {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        if socket.write_all(header.as_bytes()).await.is_err() {
                            return;
                        }
                        if let Some(delay) = chunk_delay {
                            for chunk in body.chunks(1024) {
                                if socket.write_all(chunk).await.is_err() {
                                    return;
                                }
                                let _ = socket.flush().await;
                                tokio::time::sleep(*delay).await;
                            }
                        } else {
                            let _ = socket.write_all(body).await;
                        }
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
    async fn downloads_verifies_sha256_extracts_records_inventory_and_loads_offline() {
        let temp = TempDir::new().expect("temp dir");
        let paths = AppPaths::from_root(temp.path().join("videotool"));
        paths.ensure_dirs().expect("ensure dirs");
        let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
        let runner = JobRunner::new(paths.cache_dir.clone());

        let payload = vec![0x5Au8; 64 * 1024];
        let zip_bytes = build_zip_bytes("whisper-cli.bin", &payload);
        let zip_sha = sha256_hex(&zip_bytes);

        let (base_url, server_handle) = spawn_mock_http_server(vec![
            ("/whisper-cpu.zip".to_string(), zip_bytes.clone(), None),
        ])
        .await;

        let catalog = ManifestCatalog {
            schema_version: MANIFEST_SCHEMA_VERSION,
            catalog_version: "test-1.0".to_string(),
            min_app_version: None,
            assets: vec![ManifestAsset {
                id: "whisper-cpu-test".to_string(),
                kind: AssetKind::Runtime,
                component: RuntimeComponent::Whisper,
                version: "1.0.0".to_string(),
                os: Some(TargetOs::current()),
                arch: Some(TargetArch::current()),
                backend: Some(BackendKind::Cpu),
                url: format!("{base_url}/whisper-cpu.zip"),
                sha256: zip_sha.clone(),
                size_bytes: zip_bytes.len() as u64,
                archive_format: ArchiveFormat::Zip,
                recommended_vram_mb: None,
                entrypoint: Some("whisper-cli.bin".to_string()),
                companion_archives: Vec::new(),
            }],
        };
        let manifest_path = temp.path().join("manifest.json");
        fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&catalog).expect("serialize manifest"),
        )
        .expect("write manifest");

        let sink = RecordingSink::new();
        let outcome_slot: Arc<Mutex<Option<EnsureAssetOutcome>>> = Arc::new(Mutex::new(None));
        let paths_clone = paths.clone();
        let db_clone = db.clone();
        let source = ManifestSource::LocalFile(manifest_path.clone());
        let slot_clone = outcome_slot.clone();

        let job = runner
            .start_job("온디맨드 다운로드 테스트", JobKind::General, sink.clone(), move |ctx| {
                Box::pin(async move {
                    let outcome = ensure_asset_installed(
                        &paths_clone,
                        &db_clone,
                        &source,
                        RuntimeComponent::Whisper,
                        Some(BackendKind::Cpu),
                        &ctx,
                    )
                    .await
                    .map_err(|e| JobError::Execution(e.to_string()))?;
                    *slot_clone.lock().expect("slot") = Some(outcome);
                    Ok(())
                })
            })
            .expect("start download job");

        let final_snapshot = job.join_handle.await.expect("join");
        assert_eq!(final_snapshot.status, JobStatus::Completed);
        assert!(sink.all().iter().any(|s| s.progress > 8 && s.progress < 100));

        let first = outcome_slot
            .lock()
            .expect("slot")
            .clone()
            .expect("outcome");
        assert!(!first.already_installed);
        assert_eq!(first.asset.sha256, zip_sha);
        assert!(first.asset.exists_on_disk());

        // 서버를 종료하고 연결 불가 매니페스트 URL을 주어도 이미 설치된 자산은 오프라인으로 즉시 로드된다.
        server_handle.abort();
        let offline_source = ManifestSource::Url("http://127.0.0.1:9/offline-manifest.json".to_string());
        let offline_slot: Arc<Mutex<Option<EnsureAssetOutcome>>> = Arc::new(Mutex::new(None));
        let paths_clone2 = paths.clone();
        let db_clone2 = db.clone();
        let offline_slot_ref = offline_slot.clone();

        let offline_job = runner
            .start_job("오프라인 재로드 테스트", JobKind::General, RecordingSink::new(), move |ctx| {
                Box::pin(async move {
                    let outcome = ensure_asset_installed(
                        &paths_clone2,
                        &db_clone2,
                        &offline_source,
                        RuntimeComponent::Whisper,
                        Some(BackendKind::Cpu),
                        &ctx,
                    )
                    .await
                    .map_err(|e| JobError::Execution(e.to_string()))?;
                    *offline_slot_ref.lock().expect("slot") = Some(outcome);
                    Ok(())
                })
            })
            .expect("start offline job");

        let offline_snapshot = offline_job.join_handle.await.expect("join offline");
        assert_eq!(offline_snapshot.status, JobStatus::Completed);
        let second = offline_slot.lock().expect("slot").clone().expect("second");
        assert!(second.already_installed);
        assert_eq!(second.asset.asset_id, first.asset.asset_id);
    }

    #[tokio::test]
    async fn discards_download_on_sha256_mismatch() {
        let temp = TempDir::new().expect("temp dir");
        let paths = AppPaths::from_root(temp.path().join("videotool"));
        paths.ensure_dirs().expect("ensure dirs");
        let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
        let runner = JobRunner::new(paths.cache_dir.clone());

        let zip_bytes = build_zip_bytes("whisper-cli.bin", b"tampered-payload");
        let (base_url, server_handle) =
            spawn_mock_http_server(vec![("/bad.zip".to_string(), zip_bytes.clone(), None)]).await;

        let catalog = ManifestCatalog {
            schema_version: MANIFEST_SCHEMA_VERSION,
            catalog_version: "test-1.0".to_string(),
            min_app_version: None,
            assets: vec![ManifestAsset {
                id: "whisper-bad-sha".to_string(),
                kind: AssetKind::Runtime,
                component: RuntimeComponent::Whisper,
                version: "1.0.0".to_string(),
                os: Some(TargetOs::current()),
                arch: Some(TargetArch::current()),
                backend: Some(BackendKind::Cpu),
                url: format!("{base_url}/bad.zip"),
                sha256: "f".repeat(64),
                size_bytes: zip_bytes.len() as u64,
                archive_format: ArchiveFormat::Zip,
                recommended_vram_mb: None,
                entrypoint: Some("whisper-cli.bin".to_string()),
                companion_archives: Vec::new(),
            }],
        };
        let manifest_path = temp.path().join("bad-manifest.json");
        fs::write(&manifest_path, serde_json::to_string(&catalog).expect("json"))
            .expect("write manifest");

        let err_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let paths_clone = paths.clone();
        let db_clone = db.clone();
        let err_slot_ref = err_slot.clone();
        let source = ManifestSource::LocalFile(manifest_path);

        let job = runner
            .start_job("SHA 불일치 테스트", JobKind::General, RecordingSink::new(), move |ctx| {
                Box::pin(async move {
                    match ensure_asset_installed(
                        &paths_clone,
                        &db_clone,
                        &source,
                        RuntimeComponent::Whisper,
                        Some(BackendKind::Cpu),
                        &ctx,
                    )
                    .await
                    {
                        Err(RuntimeError::ChecksumMismatch { .. }) => {
                            *err_slot_ref.lock().expect("err slot") = Some("checksum_mismatch".to_string());
                            Err(JobError::Execution("checksum mismatch".to_string()))
                        }
                        other => panic!("expected ChecksumMismatch, got {other:?}"),
                    }
                })
            })
            .expect("start bad sha job");

        let final_snapshot = job.join_handle.await.expect("join");
        server_handle.abort();

        assert_eq!(final_snapshot.status, JobStatus::Failed);
        assert_eq!(
            err_slot.lock().expect("err slot").as_deref(),
            Some("checksum_mismatch")
        );
        assert!(
            !paths.runtimes_dir.join("whisper").join("cpu").exists(),
            "체크섬 불일치 파일은 최종 경로에 배치되면 안 됩니다"
        );
        assert!(
            !paths.cache_dir.join("jobs").join(&final_snapshot.job_id).exists(),
            "임시 다운로드 파일이 자동 폐기되어야 합니다"
        );
        assert!(
            get_installed_asset(&db, "whisper-bad-sha")
                .expect("db query")
                .is_none(),
            "실패한 자산은 SQLite 인벤토리에 기록되면 안 됩니다"
        );
    }

    #[tokio::test]
    async fn cancels_slow_download_and_removes_partial_temp_files() {
        let temp = TempDir::new().expect("temp dir");
        let paths = AppPaths::from_root(temp.path().join("videotool"));
        paths.ensure_dirs().expect("ensure dirs");
        let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
        let runner = JobRunner::new(paths.cache_dir.clone());

        let slow_body = vec![0xABu8; 32 * 1024];
        let sha = sha256_hex(&slow_body);
        let (base_url, server_handle) = spawn_mock_http_server(vec![(
            "/slow.bin".to_string(),
            slow_body.clone(),
            Some(Duration::from_millis(60)),
        )])
        .await;

        let catalog = ManifestCatalog {
            schema_version: MANIFEST_SCHEMA_VERSION,
            catalog_version: "test-1.0".to_string(),
            min_app_version: None,
            assets: vec![ManifestAsset {
                id: "model-slow-cancel".to_string(),
                kind: AssetKind::Model,
                component: RuntimeComponent::WhisperModel,
                version: "1.0.0".to_string(),
                os: None,
                arch: None,
                backend: None,
                url: format!("{base_url}/slow.bin"),
                sha256: sha,
                size_bytes: slow_body.len() as u64,
                archive_format: ArchiveFormat::Raw,
                recommended_vram_mb: None,
                entrypoint: Some("model.bin".to_string()),
                companion_archives: Vec::new(),
            }],
        };
        let manifest_path = temp.path().join("slow-manifest.json");
        fs::write(&manifest_path, serde_json::to_string(&catalog).expect("json"))
            .expect("write manifest");

        let paths_clone = paths.clone();
        let db_clone = db.clone();
        let source = ManifestSource::LocalFile(manifest_path);

        let job = runner
            .start_job("다운로드 취소 테스트", JobKind::General, RecordingSink::new(), move |ctx| {
                Box::pin(async move {
                    match ensure_asset_installed(
                        &paths_clone,
                        &db_clone,
                        &source,
                        RuntimeComponent::WhisperModel,
                        None,
                        &ctx,
                    )
                    .await
                    {
                        Err(RuntimeError::Cancelled) => Err(JobError::Cancelled),
                        Err(other) => Err(JobError::Execution(other.to_string())),
                        Ok(_) => Ok(()),
                    }
                })
            })
            .expect("start cancel job");

        tokio::time::sleep(Duration::from_millis(120)).await;
        runner.cancel_active_job().expect("cancel download");

        let final_snapshot = job.join_handle.await.expect("join cancelled");
        server_handle.abort();

        assert_eq!(final_snapshot.status, JobStatus::Cancelled);
        assert!(
            !paths.cache_dir.join("jobs").join(&final_snapshot.job_id).exists(),
            "취소된 다운로드의 임시 파일이 제거되어야 합니다"
        );
        assert!(
            !paths.models_dir.join("whisper").join("model-slow-cancel").exists(),
            "취소된 다운로드가 최종 모델 경로에 배치되면 안 됩니다"
        );
    }

    #[tokio::test]
    async fn downloads_and_merges_companion_archives_into_same_install_dir() {
        let temp = TempDir::new().expect("temp dir");
        let paths = AppPaths::from_root(temp.path().join("videotool"));
        paths.ensure_dirs().expect("ensure dirs");
        let db = Arc::new(Database::initialize(&paths.db_file).expect("init db"));
        let runner = JobRunner::new(paths.cache_dir.clone());

        let main_zip = build_zip_bytes("llama-server.exe", b"server-bin");
        let comp_zip = build_zip_bytes("cudart64_12.dll", b"cuda-runtime-dll");
        let main_sha = sha256_hex(&main_zip);
        let comp_sha = sha256_hex(&comp_zip);

        let (base_url, server_handle) = spawn_mock_http_server(vec![
            ("/llama.zip".to_string(), main_zip.clone(), None),
            ("/cudart.zip".to_string(), comp_zip.clone(), None),
        ])
        .await;

        let catalog = ManifestCatalog {
            schema_version: MANIFEST_SCHEMA_VERSION,
            catalog_version: "test-comp".to_string(),
            min_app_version: None,
            assets: vec![ManifestAsset {
                id: "llama-cuda-comp-test".to_string(),
                kind: AssetKind::Runtime,
                component: RuntimeComponent::Llama,
                version: "b13563".to_string(),
                os: Some(TargetOs::current()),
                arch: Some(TargetArch::current()),
                backend: Some(BackendKind::Cuda),
                url: format!("{base_url}/llama.zip"),
                sha256: main_sha,
                size_bytes: main_zip.len() as u64,
                archive_format: ArchiveFormat::Zip,
                recommended_vram_mb: Some(7168),
                entrypoint: Some("llama-server.exe".to_string()),
                companion_archives: vec![crate::runtime::manifest::CompanionArchive {
                    url: format!("{base_url}/cudart.zip"),
                    sha256: comp_sha,
                    size_bytes: comp_zip.len() as u64,
                    archive_format: ArchiveFormat::Zip,
                }],
            }],
        };
        let manifest_path = temp.path().join("comp-manifest.json");
        fs::write(&manifest_path, serde_json::to_string(&catalog).expect("json"))
            .expect("write manifest");

        let outcome_slot: Arc<Mutex<Option<EnsureAssetOutcome>>> = Arc::new(Mutex::new(None));
        let paths_c = paths.clone();
        let db_c = db.clone();
        let slot_c = outcome_slot.clone();
        let source = ManifestSource::LocalFile(manifest_path);

        let job = runner
            .start_job("동반 아카이브 테스트", JobKind::General, RecordingSink::new(), move |ctx| {
                Box::pin(async move {
                    let out = ensure_asset_installed(
                        &paths_c,
                        &db_c,
                        &source,
                        RuntimeComponent::Llama,
                        Some(BackendKind::Cuda),
                        &ctx,
                    )
                    .await
                    .map_err(|e| JobError::Execution(e.to_string()))?;
                    *slot_c.lock().expect("slot") = Some(out);
                    Ok(())
                })
            })
            .expect("start companion job");

        let snap = job.join_handle.await.expect("join");
        server_handle.abort();
        assert_eq!(snap.status, JobStatus::Completed);

        let installed = outcome_slot
            .lock()
            .expect("slot")
            .clone()
            .expect("installed")
            .asset;
        let install_dir = PathBuf::from(&installed.install_dir);
        assert!(install_dir.join("llama-server.exe").is_file());
        assert!(install_dir.join("cudart64_12.dll").is_file());
        assert_eq!(
            installed.size_bytes,
            (main_zip.len() + comp_zip.len()) as u64
        );
    }
}
