use crate::db::Database;
use crate::jobs::JobContext;
use crate::paths::{canonical_local_path, AppPaths};
use crate::runtime::hardware::{BackendKind, TargetArch, TargetOs};
use crate::runtime::inventory::{
    find_installed_asset, get_installed_asset, upsert_installed_asset, InstalledAsset,
};
use crate::runtime::manifest::{
    load_manifest, match_asset, validate_relative_path, ArchiveFormat, AssetRef, ManifestAsset,
    ManifestCatalog, ManifestSource, RuntimeComponent,
};
use crate::runtime::{format_bytes, RuntimeError};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tar::Archive;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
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
    asset: AssetRef<'_>,
) -> Result<Option<InstalledAsset>, RuntimeError> {
    let record = match asset {
        AssetRef::Runtime(component, backend) => find_installed_asset(db, component, Some(backend)),
        AssetRef::Model(id) => get_installed_asset(db, id),
    }?;
    Ok(record.filter(InstalledAsset::exists_on_disk))
}

pub fn http_client() -> Result<reqwest::Client, RuntimeError> {
    reqwest::Client::builder()
        .user_agent(concat!("videotool/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        // 연결이 끊겨도 오류가 오지 않는 경우에 멈춰 있지 않게 한다.
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|err| RuntimeError::Network(err.to_string()))
}

/// 온디맨드 자산 준비: 로컬 인벤토리 확인(오프라인 즉시 로드) → 매니페스트 매칭 → 스트리밍 다운로드 → SHA-256 검증 → 압축 해제 → 원자적 배치 → SQLite 기록.
pub async fn ensure_asset_installed(
    paths: &AppPaths,
    db: &Database,
    manifest_source: &ManifestSource,
    wanted: AssetRef<'_>,
    ctx: &JobContext,
) -> Result<EnsureAssetOutcome, RuntimeError> {
    ctx.check_cancelled()?;
    ctx.report_progress(2, "로컬 설치 인벤토리를 확인하는 중...");

    if let Some(installed) = lookup_offline_installed_asset(db, wanted)? {
        ctx.report_progress(100, "이미 설치된 자산을 오프라인에서 로드했습니다.");
        return Ok(EnsureAssetOutcome {
            asset: installed,
            already_installed: true,
        });
    }

    let client = http_client()?;
    ctx.report_progress(5, "원격 자산 카탈로그(manifest.json)를 불러오는 중...");
    let catalog = load_manifest(manifest_source, &client, ctx.cancel_token()).await?;

    let asset = match wanted {
        AssetRef::Runtime(component, backend) => {
            let os = TargetOs::current();
            let arch = TargetArch::current();
            match_asset(&catalog, component, os, arch, Some(backend)).ok_or_else(|| {
                RuntimeError::AssetNotFound {
                    component: component.as_str().to_string(),
                    os: os.as_str().to_string(),
                    arch: arch.as_str().to_string(),
                    backend: Some(backend.as_str().to_string()),
                }
            })?
        }
        AssetRef::Model(id) => find_by_id(&catalog, id)?,
    };

    install_manifest_asset(paths, db, &client, asset, ctx).await
}

/// 자산 하나를 카탈로그의 버전으로 설치한다. 이미 설치되어 있으면 교체한다.
pub async fn install_asset(
    paths: &AppPaths,
    db: &Database,
    manifest_source: &ManifestSource,
    asset_id: &str,
    ctx: &JobContext,
) -> Result<EnsureAssetOutcome, RuntimeError> {
    let client = http_client()?;
    ctx.report_progress(5, "원격 자산 카탈로그(manifest.json)를 불러오는 중...");
    let catalog = load_manifest(manifest_source, &client, ctx.cancel_token()).await?;
    let asset = find_by_id(&catalog, asset_id)?;
    install_manifest_asset(paths, db, &client, asset, ctx).await
}

fn find_by_id<'a>(
    catalog: &'a ManifestCatalog,
    id: &str,
) -> Result<&'a ManifestAsset, RuntimeError> {
    catalog
        .assets
        .iter()
        .find(|asset| asset.id == id)
        .ok_or_else(|| RuntimeError::UnknownAsset(id.to_string()))
}

pub async fn install_manifest_asset(
    paths: &AppPaths,
    db: &Database,
    client: &reqwest::Client,
    asset: &ManifestAsset,
    ctx: &JobContext,
) -> Result<EnsureAssetOutcome, RuntimeError> {
    ctx.check_cancelled()?;

    let archives: Vec<(&str, &str, u64, ArchiveFormat)> = std::iter::once((
        asset.url.as_str(),
        asset.sha256.as_str(),
        asset.size_bytes,
        asset.archive_format,
    ))
    .chain(asset.companion_archives.iter().map(|companion| {
        (
            companion.url.as_str(),
            companion.sha256.as_str(),
            companion.size_bytes,
            companion.archive_format,
        )
    }))
    .collect();

    let required = archives
        .iter()
        .map(|(_, sha256, size, format)| {
            let received = file_len(&part_path(paths, sha256));
            // shortcut: 압축을 푼 크기는 카탈로그에 없어 압축 파일의 2배로 계산한다. 크기 항목이 추가되면 교체한다.
            let unpacked = if *format == ArchiveFormat::Raw {
                0
            } else {
                size * 2
            };
            size.saturating_sub(received) + unpacked
        })
        .sum();
    ensure_free_space(&paths.root, required)?;

    // 이어받을 때 이미 받은 파일을 다시 받지 않도록, 전부 받은 다음에 압축을 푼다.
    let mut parts = Vec::new();
    let span = 77 / archives.len() as u8;
    for (index, (url, sha256, size, _)) in archives.iter().enumerate() {
        let start = 8 + span * index as u8;
        parts.push(
            download_verified(
                client,
                paths,
                url,
                sha256,
                *size,
                (start, start + span),
                ctx,
            )
            .await?,
        );
    }
    let total_downloaded_bytes = parts.iter().map(|part| file_len(part)).sum();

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

    for (index, (part, (_, _, _, format))) in parts.iter().zip(&archives).enumerate() {
        ctx.check_cancelled()?;
        let part = part.clone();
        let staging = staging_dir.clone();
        let format = *format;
        let raw_file_name = asset
            .entrypoint
            .clone()
            .filter(|_| index == 0)
            .unwrap_or_else(|| format!("{}.{index}.bin", asset.id));
        tokio::task::spawn_blocking(move || {
            stage_downloaded_payload(&part, &staging, format, &raw_file_name)
        })
        .await
        .map_err(|err| RuntimeError::Archive(format!("압축 해제 스레드 실패: {err}")))??;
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
        // 압축하지 않고 배포되는 실행 파일에는 실행 권한이 없다.
        #[cfg(unix)]
        if asset.kind == crate::runtime::manifest::AssetKind::Runtime {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&staged_entry, fs::Permissions::from_mode(0o755)).map_err(
                |source| RuntimeError::Io {
                    path: staged_entry.clone(),
                    source,
                },
            )?;
        }
    }

    atomic_replace_dir(&staging_dir, &final_dir)?;

    for part in &parts {
        let _ = fs::remove_file(part);
    }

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
        sha256: asset.sha256.clone(),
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

fn part_path(paths: &AppPaths, sha256: &str) -> PathBuf {
    paths
        .downloads_dir
        .join(format!("{}.part", sha256.to_ascii_lowercase()))
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |meta| meta.len())
}

/// 경로가 있는 디스크의 여유 공간. 확인할 수 없으면 없음을 반환한다.
pub fn free_space(path: &Path) -> Option<u64> {
    let path = canonical_local_path(path);
    sysinfo::Disks::new_with_refreshed_list()
        .iter()
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().components().count())
        .map(sysinfo::Disk::available_space)
}

fn ensure_free_space(path: &Path, required: u64) -> Result<(), RuntimeError> {
    match free_space(path) {
        Some(available) if available < required => Err(RuntimeError::InsufficientSpace {
            required,
            available,
        }),
        _ => Ok(()),
    }
}

/// 파일 하나를 내려받아 SHA-256을 확인하고 경로를 반환한다. `size`를 모르면 0이다.
/// 일시정지·취소·네트워크 오류·앱 종료로 멈추면 받던 파일을 남겨 두고 다음 실행에서 이어받는다.
pub(crate) async fn download_verified(
    client: &reqwest::Client,
    paths: &AppPaths,
    url: &str,
    sha256: &str,
    size: u64,
    progress: (u8, u8),
    ctx: &JobContext,
) -> Result<PathBuf, RuntimeError> {
    fs::create_dir_all(&paths.downloads_dir).map_err(|source| RuntimeError::Io {
        path: paths.downloads_dir.clone(),
        source,
    })?;
    let part = part_path(paths, sha256);
    let mut percent = progress.0;

    ctx.set_downloading(true);
    ctx.report_progress(percent, "다운로드를 시작하는 중...");
    let received = loop {
        match receive_remaining(client, url, size, &part, &mut percent, progress, ctx).await {
            Ok(true) => break Ok(()),
            Ok(false) => {
                ctx.report_progress(
                    percent,
                    format!(
                        "다운로드 일시정지됨 ({} 받음)",
                        format_bytes(file_len(&part))
                    ),
                );
                tokio::select! {
                    _ = ctx.cancel_token().cancelled() => break Err(RuntimeError::Cancelled),
                    _ = ctx.wait_download_paused(false) => {}
                }
            }
            Err(err) => break Err(err),
        }
    };
    ctx.set_downloading(false);
    received?;

    ctx.report_progress(progress.1, "SHA-256 무결성을 검증하는 중...");
    let hash_target = part.clone();
    let cancel = ctx.cancel_token().clone();
    let actual = tokio::task::spawn_blocking(move || sha256_file(&hash_target, &cancel))
        .await
        .map_err(|err| RuntimeError::Archive(format!("SHA-256 검증 스레드 실패: {err}")))??;
    if !actual.eq_ignore_ascii_case(sha256) {
        let _ = fs::remove_file(&part);
        return Err(RuntimeError::ChecksumMismatch {
            expected: sha256.to_ascii_lowercase(),
            actual,
        });
    }
    Ok(part)
}

/// 받지 않은 부분을 받는다. 끝까지 받으면 `true`, 일시정지하면 `false`를 반환한다.
async fn receive_remaining(
    client: &reqwest::Client,
    url: &str,
    size: u64,
    part: &Path,
    percent: &mut u8,
    (progress_start, progress_end): (u8, u8),
    ctx: &JobContext,
) -> Result<bool, RuntimeError> {
    let mut received = file_len(part);
    if received > 0 && received == size {
        return Ok(true);
    }

    let paused = ctx.wait_download_paused(true);
    tokio::pin!(paused);

    let mut request = client.get(url);
    if received > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={received}-"));
    }
    let mut response = tokio::select! {
        _ = ctx.cancel_token().cancelled() => return Err(RuntimeError::Cancelled),
        _ = &mut paused => return Ok(false),
        res = request.send() => res.map_err(network_error)?,
    };

    match response.status() {
        reqwest::StatusCode::PARTIAL_CONTENT => {}
        // 이미 끝까지 받은 파일이다. 내용이 다르면 SHA-256 검증에서 폐기된다.
        reqwest::StatusCode::RANGE_NOT_SATISFIABLE if received > 0 => return Ok(true),
        // 이어받기를 지원하지 않는 서버는 처음부터 다시 보낸다.
        status if status.is_success() => received = 0,
        status => {
            return Err(RuntimeError::Network(format!(
                "자산 다운로드 HTTP 오류 ({status}): {url}"
            )));
        }
    }

    let total = match response.content_length() {
        Some(remaining) if remaining > 0 => {
            ensure_free_space(part, remaining)?;
            received + remaining
        }
        _ => size,
    };

    let io_error = |source| RuntimeError::Io {
        path: part.to_path_buf(),
        source,
    };
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(received == 0)
        .append(received > 0)
        .open(part)
        .await
        .map_err(io_error)?;

    let span = u64::from(progress_end - progress_start);
    let mut last_reported = None;
    let outcome = loop {
        let bytes = tokio::select! {
            _ = ctx.cancel_token().cancelled() => break Err(RuntimeError::Cancelled),
            _ = &mut paused => break Ok(false),
            chunk = response.chunk() => match chunk {
                Ok(Some(bytes)) => bytes,
                Ok(None) => break Ok(true),
                Err(err) => break Err(network_error(err)),
            },
        };
        if let Err(source) = file.write_all(&bytes).await {
            break Err(io_error(source));
        }
        received += bytes.len() as u64;

        // 크기가 큰 파일도 진행 중임을 알 수 있도록 0.1% 단위로 알린다.
        let permille = (received * 1000).checked_div(total).unwrap_or(0).min(1000);
        if last_reported != Some(permille) {
            last_reported = Some(permille);
            *percent = progress_start + (permille * span / 1000) as u8;
            ctx.report_progress(
                *percent,
                format!(
                    "다운로드 중... ({} / {})",
                    format_bytes(received),
                    format_bytes(total)
                ),
            );
        }
    };
    // 멈춘 지점까지 디스크에 남아 있어야 이어받을 수 있다.
    file.flush().await.map_err(io_error)?;
    outcome
}

fn network_error(err: reqwest::Error) -> RuntimeError {
    RuntimeError::Network(format!("{err} (다시 실행하면 받은 부분부터 이어받습니다)"))
}

fn sha256_file(path: &Path, cancel: &CancellationToken) -> Result<String, RuntimeError> {
    let io_error = |source| RuntimeError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = File::open(path).map_err(io_error)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(RuntimeError::Cancelled);
        }
        match file.read(&mut buffer).map_err(io_error)? {
            0 => return Ok(bytes_to_hex(&hasher.finalize())),
            read => hasher.update(&buffer[..read]),
        }
    }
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
            // 모델은 수 GB이므로 복사하지 않고 옮긴다.
            fs::rename(part_path, &target)
                .or_else(|_| fs::copy(part_path, &target).map(|_| ()))
                .map_err(|source| RuntimeError::Io {
                    path: target,
                    source,
                })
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
    use crate::runtime::manifest::{AssetKind, MANIFEST_SCHEMA_VERSION};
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
            .start_job(
                "온디맨드 다운로드 테스트",
                JobKind::General,
                sink.clone(),
                move |ctx| {
                    Box::pin(async move {
                        let outcome = ensure_asset_installed(
                            &paths_clone,
                            &db_clone,
                            &source,
                            AssetRef::Runtime(RuntimeComponent::Whisper, BackendKind::Cpu),
                            &ctx,
                        )
                        .await
                        .map_err(|e| JobError::Execution(e.to_string()))?;
                        *slot_clone.lock().expect("slot") = Some(outcome);
                        Ok(())
                    })
                },
            )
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
            .start_job(
                "오프라인 재로드 테스트",
                JobKind::General,
                RecordingSink::new(),
                move |ctx| {
                    Box::pin(async move {
                        let outcome = ensure_asset_installed(
                            &paths_clone2,
                            &db_clone2,
                            &offline_source,
                            AssetRef::Runtime(RuntimeComponent::Whisper, BackendKind::Cpu),
                            &ctx,
                        )
                        .await
                        .map_err(|e| JobError::Execution(e.to_string()))?;
                        *offline_slot_ref.lock().expect("slot") = Some(outcome);
                        Ok(())
                    })
                },
            )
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
            .start_job(
                "SHA 불일치 테스트",
                JobKind::General,
                RecordingSink::new(),
                move |ctx| {
                    Box::pin(async move {
                        match ensure_asset_installed(
                            &paths_clone,
                            &db_clone,
                            &source,
                            AssetRef::Runtime(RuntimeComponent::Whisper, BackendKind::Cpu),
                            &ctx,
                        )
                        .await
                        {
                            Err(RuntimeError::ChecksumMismatch { .. }) => {
                                *err_slot_ref.lock().expect("err slot") =
                                    Some("checksum_mismatch".to_string());
                                Err(JobError::Execution("checksum mismatch".to_string()))
                            }
                            other => panic!("expected ChecksumMismatch, got {other:?}"),
                        }
                    })
                },
            )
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
    async fn cancels_slow_download_and_clears_the_job_temp_folder() {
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
            .start_job(
                "다운로드 취소 테스트",
                JobKind::General,
                RecordingSink::new(),
                move |ctx| {
                    Box::pin(async move {
                        match ensure_asset_installed(
                            &paths_clone,
                            &db_clone,
                            &source,
                            AssetRef::Model("model-slow-cancel"),
                            &ctx,
                        )
                        .await
                        {
                            Err(RuntimeError::Cancelled) => Err(JobError::Cancelled),
                            Err(other) => Err(JobError::Execution(other.to_string())),
                            Ok(_) => Ok(()),
                        }
                    })
                },
            )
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
            .start_job(
                "동반 아카이브 테스트",
                JobKind::General,
                RecordingSink::new(),
                move |ctx| {
                    Box::pin(async move {
                        let out = ensure_asset_installed(
                            &paths_c,
                            &db_c,
                            &source,
                            AssetRef::Runtime(RuntimeComponent::Llama, BackendKind::Cuda),
                            &ctx,
                        )
                        .await
                        .map_err(|e| JobError::Execution(e.to_string()))?;
                        *slot_c.lock().expect("slot") = Some(out);
                        Ok(())
                    })
                },
            )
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
