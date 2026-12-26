use crate::db::Database;
use crate::media::resolve_ffmpeg_tools_in_dirs;
use crate::paths::{canonical_local_path, AppPaths};
use crate::runtime::downloader::{free_space, http_client};
use crate::runtime::hardware::{BackendKind, HardwareReport};
use crate::runtime::inventory::{
    delete_installed_asset, get_installed_asset, list_installed_assets,
};
use crate::runtime::manifest::{load_manifest, ManifestAsset, ManifestSource, RuntimeComponent};
use crate::runtime::RuntimeError;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

/// FFmpeg/FFprobe는 매니페스트와 설치 인벤토리에 없으므로 고정 ID로 구분한다.
pub const FFMPEG_ASSET_ID: &str = "ffmpeg";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetStatus {
    pub id: String,
    pub component: RuntimeComponent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendKind>,
    /// 카탈로그의 버전. 카탈로그에 없으면 설치된 버전이다.
    pub version: String,
    /// 내려받을 파일의 전체 크기. 알 수 없으면 0이다.
    pub download_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed: Option<InstalledState>,
    pub update_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledState {
    pub version: String,
    pub disk_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetOverview {
    pub assets: Vec<AssetStatus>,
    /// 이어받을 수 있도록 남겨 둔 파일의 크기
    pub partial_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    /// 카탈로그를 불러오지 못한 이유. 이 경우 설치된 자산만 표시한다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_error: Option<String>,
}

/// 이 PC에서 사용할 수 있는 자산과 설치된 자산의 목록을 만든다.
pub async fn asset_overview(
    paths: &AppPaths,
    db: &Database,
    source: &ManifestSource,
    hardware: &HardwareReport,
) -> Result<AssetOverview, RuntimeError> {
    let catalog = load_manifest(source, &http_client()?, &CancellationToken::new()).await;
    let (catalog_assets, catalog_error) = match catalog {
        Ok(catalog) => (catalog.assets, None),
        Err(err) => (Vec::new(), Some(err.to_string())),
    };

    let mut installed_assets = list_installed_assets(db)?;
    installed_assets.retain(|asset| asset.exists_on_disk());

    let mut assets: Vec<AssetStatus> = Vec::new();
    for asset in &catalog_assets {
        let installed = installed_assets
            .iter()
            .position(|installed| installed.asset_id == asset.id)
            .map(|index| installed_assets.swap_remove(index));
        let usable = asset.supports(hardware.os, hardware.arch)
            && asset
                .backend
                .is_none_or(|backend| hardware.available_backends.contains(&backend));
        if installed.is_none() && !usable {
            continue;
        }
        assets.push(AssetStatus {
            id: asset.id.clone(),
            component: asset.component,
            backend: asset.backend,
            version: asset.version.clone(),
            download_bytes: total_download_bytes(asset),
            update_available: installed
                .as_ref()
                .is_some_and(|installed| !installed.sha256.eq_ignore_ascii_case(&asset.sha256)),
            installed: installed.map(|installed| InstalledState {
                version: installed.version,
                disk_bytes: disk_usage(Path::new(&installed.install_dir)),
            }),
        });
    }
    assets.extend(installed_assets.into_iter().map(|installed| AssetStatus {
        id: installed.asset_id,
        component: installed.component,
        backend: installed.backend,
        version: installed.version.clone(),
        download_bytes: installed.size_bytes,
        update_available: false,
        installed: Some(InstalledState {
            version: installed.version,
            disk_bytes: disk_usage(Path::new(&installed.install_dir)),
        }),
    }));

    let ffmpeg_dir = paths.runtimes_dir.join("ffmpeg");
    if resolve_ffmpeg_tools_in_dirs(std::slice::from_ref(&ffmpeg_dir)).is_ok() {
        assets.push(AssetStatus {
            id: FFMPEG_ASSET_ID.to_string(),
            component: RuntimeComponent::Ffmpeg,
            backend: None,
            version: "latest".to_string(),
            download_bytes: 0,
            update_available: false,
            installed: Some(InstalledState {
                version: "latest".to_string(),
                disk_bytes: disk_usage(&ffmpeg_dir),
            }),
        });
    }

    Ok(AssetOverview {
        assets,
        partial_bytes: disk_usage(&paths.downloads_dir),
        free_bytes: free_space(&paths.root),
        catalog_error,
    })
}

fn total_download_bytes(asset: &ManifestAsset) -> u64 {
    asset.size_bytes
        + asset
            .companion_archives
            .iter()
            .map(|companion| companion.size_bytes)
            .sum::<u64>()
}

fn disk_usage(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => disk_usage(&entry.path()),
            // 링크가 가리키는 파일은 원래 위치에서 한 번만 센다.
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |meta| meta.len()),
            _ => 0,
        })
        .sum()
}

/// 자산의 파일과 인벤토리 기록을 함께 지운다. 실행 중인 작업이 없을 때만 호출해야 한다.
pub fn delete_asset(paths: &AppPaths, db: &Database, asset_id: &str) -> Result<(), RuntimeError> {
    if asset_id == FFMPEG_ASSET_ID {
        return remove_dir_at_once(paths, &paths.runtimes_dir.join("ffmpeg"), || Ok(()));
    }

    let asset = get_installed_asset(db, asset_id)?
        .ok_or_else(|| RuntimeError::UnknownAsset(asset_id.to_string()))?;
    let install_dir = PathBuf::from(&asset.install_dir);
    // 인벤토리의 경로가 앱 폴더 밖을 가리키면 사용자 파일을 지울 수 있으므로 거부한다.
    let resolved = canonical_local_path(&install_dir);
    let managed = [&paths.runtimes_dir, &paths.models_dir]
        .into_iter()
        .map(|root| canonical_local_path(root))
        .any(|root| resolved.starts_with(&root) && resolved != root);
    if install_dir.exists() && !managed {
        return Err(RuntimeError::UnsafeArchivePath(asset.install_dir));
    }

    remove_dir_at_once(paths, &install_dir, || delete_installed_asset(db, asset_id))
}

pub fn delete_partial_downloads(paths: &AppPaths) -> Result<(), RuntimeError> {
    remove_dir_at_once(paths, &paths.downloads_dir, || Ok(()))
}

/// 사용 중인 파일이 있으면 일부만 지워지지 않도록, 폴더를 옮길 수 있을 때만 지운다.
fn remove_dir_at_once(
    paths: &AppPaths,
    dir: &Path,
    after_detach: impl FnOnce() -> Result<(), RuntimeError>,
) -> Result<(), RuntimeError> {
    if !dir.exists() {
        return after_detach();
    }
    let io_error = |source| RuntimeError::Io {
        path: dir.to_path_buf(),
        source,
    };
    let detached = paths.new_trash_path().map_err(io_error)?;
    fs::rename(dir, &detached).map_err(io_error)?;
    if let Err(err) = after_detach() {
        let _ = fs::rename(&detached, dir);
        return Err(err);
    }
    let _ = fs::remove_dir_all(&detached);
    Ok(())
}
