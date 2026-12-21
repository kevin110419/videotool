use crate::runtime::hardware::{BackendKind, TargetArch, TargetOs};
use crate::runtime::RuntimeError;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use tokio_util::sync::CancellationToken;

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const MANIFEST_URL_ENV: &str = "VIDEOTOOL_MANIFEST_URL";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    Runtime,
    Model,
}

impl AssetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Runtime => "runtime",
            Self::Model => "model",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "runtime" => Some(Self::Runtime),
            "model" => Some(Self::Model),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeComponent {
    Whisper,
    Llama,
    Ort,
    Ffmpeg,
    WhisperModel,
    LlmModel,
    VisionModel,
}

impl RuntimeComponent {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Whisper => "whisper",
            Self::Llama => "llama",
            Self::Ort => "ort",
            Self::Ffmpeg => "ffmpeg",
            Self::WhisperModel => "whisper_model",
            Self::LlmModel => "llm_model",
            Self::VisionModel => "vision_model",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "whisper" => Some(Self::Whisper),
            "llama" => Some(Self::Llama),
            "ort" => Some(Self::Ort),
            "ffmpeg" => Some(Self::Ffmpeg),
            "whisper_model" => Some(Self::WhisperModel),
            "llm_model" => Some(Self::LlmModel),
            "vision_model" => Some(Self::VisionModel),
            _ => None,
        }
    }

    pub fn kind(&self) -> AssetKind {
        match self {
            Self::Whisper | Self::Llama | Self::Ort | Self::Ffmpeg => AssetKind::Runtime,
            Self::WhisperModel | Self::LlmModel | Self::VisionModel => AssetKind::Model,
        }
    }

    pub fn is_backend_specific(&self) -> bool {
        matches!(self, Self::Whisper | Self::Llama | Self::Ort)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    Raw,
    Zip,
    TarGz,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestAsset {
    pub id: String,
    pub kind: AssetKind,
    pub component: RuntimeComponent,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<TargetOs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<TargetArch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendKind>,
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub archive_format: ArchiveFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_vram_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestCatalog {
    pub schema_version: u32,
    pub catalog_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_app_version: Option<String>,
    pub assets: Vec<ManifestAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestSource {
    Url(String),
    LocalFile(PathBuf),
    BuiltIn,
}

impl ManifestSource {
    pub fn describe(&self) -> String {
        match self {
            Self::Url(url) => url.clone(),
            Self::LocalFile(path) => path.to_string_lossy().into_owned(),
            Self::BuiltIn => "built-in".to_string(),
        }
    }
}

pub fn resolve_manifest_source(
    explicit_override: Option<&str>,
    config_manifest_url: Option<&str>,
) -> ManifestSource {
    let env_override = std::env::var(MANIFEST_URL_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let candidate = explicit_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(env_override)
        .or_else(|| {
            config_manifest_url
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

    match candidate {
        Some(raw) if raw.starts_with("http://") || raw.starts_with("https://") => {
            ManifestSource::Url(raw)
        }
        Some(raw) => ManifestSource::LocalFile(PathBuf::from(raw)),
        None => ManifestSource::BuiltIn,
    }
}

pub async fn load_manifest(
    source: &ManifestSource,
    client: &reqwest::Client,
    cancel_token: &CancellationToken,
) -> Result<ManifestCatalog, RuntimeError> {
    match source {
        ManifestSource::BuiltIn => Ok(default_catalog()),
        ManifestSource::LocalFile(path) => {
            if cancel_token.is_cancelled() {
                return Err(RuntimeError::Cancelled);
            }
            let content = tokio::fs::read_to_string(path).await.map_err(|source| {
                RuntimeError::Io {
                    path: path.clone(),
                    source,
                }
            })?;
            parse_manifest_json(&content)
        }
        ManifestSource::Url(url) => {
            let response = tokio::select! {
                _ = cancel_token.cancelled() => return Err(RuntimeError::Cancelled),
                res = client.get(url).send() => res.map_err(|e| RuntimeError::ManifestLoad(e.to_string()))?,
            };
            let status = response.status();
            if !status.is_success() {
                return Err(RuntimeError::ManifestLoad(format!(
                    "매니페스트 HTTP 오류 ({status}): {url}"
                )));
            }
            let body = tokio::select! {
                _ = cancel_token.cancelled() => return Err(RuntimeError::Cancelled),
                res = response.text() => res.map_err(|e| RuntimeError::ManifestLoad(e.to_string()))?,
            };
            parse_manifest_json(&body)
        }
    }
}

pub fn parse_manifest_json(raw: &str) -> Result<ManifestCatalog, RuntimeError> {
    let catalog: ManifestCatalog =
        serde_json::from_str(raw).map_err(|err| RuntimeError::ManifestParse(err.to_string()))?;
    validate_catalog(&catalog)?;
    Ok(catalog)
}

pub fn validate_catalog(catalog: &ManifestCatalog) -> Result<(), RuntimeError> {
    if catalog.schema_version != MANIFEST_SCHEMA_VERSION {
        return Err(RuntimeError::ManifestInvalid(format!(
            "지원하지 않는 매니페스트 스키마 버전입니다: {}",
            catalog.schema_version
        )));
    }
    if catalog.catalog_version.trim().is_empty() {
        return Err(RuntimeError::ManifestInvalid(
            "catalogVersion이 비어 있습니다.".to_string(),
        ));
    }

    let mut seen_ids = HashSet::new();
    for asset in &catalog.assets {
        if !is_safe_asset_id(&asset.id) {
            return Err(RuntimeError::ManifestInvalid(format!(
                "유효하지 않은 자산 ID입니다: {}",
                asset.id
            )));
        }
        if !seen_ids.insert(asset.id.as_str()) {
            return Err(RuntimeError::ManifestInvalid(format!(
                "중복된 자산 ID가 매니페스트에 포함되어 있습니다: {}",
                asset.id
            )));
        }
        if asset.kind != asset.component.kind() {
            return Err(RuntimeError::ManifestInvalid(format!(
                "자산 '{}'의 kind({:?})와 component({:?})가 일치하지 않습니다.",
                asset.id, asset.kind, asset.component
            )));
        }
        if !(asset.url.starts_with("https://") || asset.url.starts_with("http://")) {
            return Err(RuntimeError::ManifestInvalid(format!(
                "자산 '{}'의 URL은 http:// 또는 https://여야 합니다.",
                asset.id
            )));
        }
        if !is_valid_sha256_hex(&asset.sha256) {
            return Err(RuntimeError::ManifestInvalid(format!(
                "자산 '{}'의 SHA-256 해시 형식이 올바르지 않습니다.",
                asset.id
            )));
        }
        if let Some(entrypoint) = asset.entrypoint.as_deref() {
            validate_relative_path(Path::new(entrypoint))?;
        }
    }

    Ok(())
}

pub fn is_safe_asset_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        && !id.contains("..")
}

pub fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn validate_relative_path(path: &Path) -> Result<(), RuntimeError> {
    if path.as_os_str().is_empty() || path.is_absolute() {
        return Err(RuntimeError::UnsafeArchivePath(
            path.to_string_lossy().into_owned(),
        ));
    }
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(RuntimeError::UnsafeArchivePath(
                    path.to_string_lossy().into_owned(),
                ));
            }
        }
    }
    Ok(())
}

/// 대상 OS·아키텍처·백엔드 조건에 정확히 일치하는 매니페스트 자산을 선택한다.
pub fn match_asset<'a>(
    catalog: &'a ManifestCatalog,
    component: RuntimeComponent,
    os: TargetOs,
    arch: TargetArch,
    backend: Option<BackendKind>,
) -> Option<&'a ManifestAsset> {
    catalog.assets.iter().find(|asset| {
        if asset.component != component {
            return false;
        }
        if let Some(target_os) = asset.os {
            if target_os != os {
                return false;
            }
        }
        if let Some(target_arch) = asset.arch {
            if target_arch != arch {
                return false;
            }
        }
        match (component.is_backend_specific(), backend) {
            (true, Some(requested)) => asset.backend == Some(requested),
            (true, None) => asset.backend == Some(BackendKind::Cpu),
            (false, _) => asset.backend.is_none(),
        }
    })
}

/// 내장 기본 자산 카탈로그 스키마.
// shortcut: Phase 6/7에서 PRESET-03/05 및 공식 릴리즈 아티팩트 확정 시 실제 URL·SHA-256으로 교체
pub fn default_catalog() -> ManifestCatalog {
    const PLACEHOLDER_SHA256: &str =
        "0000000000000000000000000000000000000000000000000000000000000000";

    let mut assets = Vec::new();
    for (os, ext, fmt) in [
        (TargetOs::Windows, ".exe", ArchiveFormat::Zip),
        (TargetOs::Linux, "", ArchiveFormat::TarGz),
    ] {
        for backend in [
            BackendKind::Cuda,
            BackendKind::Vulkan,
            BackendKind::Rocm,
            BackendKind::Cpu,
        ] {
            let vram = if backend.is_gpu() { Some(4096) } else { None };
            assets.push(ManifestAsset {
                id: format!("whisper-{}-{}-x86_64", backend.as_str(), os.as_str()),
                kind: AssetKind::Runtime,
                component: RuntimeComponent::Whisper,
                version: "0.0.0-placeholder".to_string(),
                os: Some(os),
                arch: Some(TargetArch::X86_64),
                backend: Some(backend),
                url: format!(
                    "https://releases.videotool.invalid/runtimes/whisper-{}-{}-x86_64.{}",
                    backend.as_str(),
                    os.as_str(),
                    if fmt == ArchiveFormat::Zip {
                        "zip"
                    } else {
                        "tar.gz"
                    }
                ),
                sha256: PLACEHOLDER_SHA256.to_string(),
                size_bytes: 0,
                archive_format: fmt,
                recommended_vram_mb: vram,
                entrypoint: Some(format!("whisper-cli{ext}")),
            });

            assets.push(ManifestAsset {
                id: format!("llama-{}-{}-x86_64", backend.as_str(), os.as_str()),
                kind: AssetKind::Runtime,
                component: RuntimeComponent::Llama,
                version: "0.0.0-placeholder".to_string(),
                os: Some(os),
                arch: Some(TargetArch::X86_64),
                backend: Some(backend),
                url: format!(
                    "https://releases.videotool.invalid/runtimes/llama-{}-{}-x86_64.{}",
                    backend.as_str(),
                    os.as_str(),
                    if fmt == ArchiveFormat::Zip {
                        "zip"
                    } else {
                        "tar.gz"
                    }
                ),
                sha256: PLACEHOLDER_SHA256.to_string(),
                size_bytes: 0,
                archive_format: fmt,
                recommended_vram_mb: if backend.is_gpu() { Some(6144) } else { None },
                entrypoint: Some(format!("llama-server{ext}")),
            });
        }
    }

    ManifestCatalog {
        schema_version: MANIFEST_SCHEMA_VERSION,
        catalog_version: "2026.12.0-dev".to_string(),
        min_app_version: Some("0.1.0".to_string()),
        assets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn default_catalog_passes_validation_and_matches_by_os_arch_backend() {
        let catalog = default_catalog();
        validate_catalog(&catalog).expect("default catalog valid");

        let win_cuda = match_asset(
            &catalog,
            RuntimeComponent::Whisper,
            TargetOs::Windows,
            TargetArch::X86_64,
            Some(BackendKind::Cuda),
        )
        .expect("win cuda whisper");
        assert_eq!(win_cuda.id, "whisper-cuda-windows-x86_64");
        assert_eq!(win_cuda.entrypoint.as_deref(), Some("whisper-cli.exe"));

        let linux_rocm = match_asset(
            &catalog,
            RuntimeComponent::Llama,
            TargetOs::Linux,
            TargetArch::X86_64,
            Some(BackendKind::Rocm),
        )
        .expect("linux rocm llama");
        assert_eq!(linux_rocm.id, "llama-rocm-linux-x86_64");
        assert_eq!(linux_rocm.archive_format, ArchiveFormat::TarGz);
    }

    #[test]
    fn rejects_invalid_sha256_and_unsafe_entrypoint() {
        let bad_sha = format!(
            r#"{{
                "schemaVersion": 1,
                "catalogVersion": "1.0",
                "assets": [{{
                    "id": "model-1",
                    "kind": "model",
                    "component": "whisper_model",
                    "version": "1.0",
                    "url": "https://example.com/model.bin",
                    "sha256": "not-a-valid-sha",
                    "sizeBytes": 12,
                    "archiveFormat": "raw"
                }}]
            }}"#
        );
        assert!(parse_manifest_json(&bad_sha).is_err());

        let bad_entry = format!(
            r#"{{
                "schemaVersion": 1,
                "catalogVersion": "1.0",
                "assets": [{{
                    "id": "whisper-cpu",
                    "kind": "runtime",
                    "component": "whisper",
                    "version": "1.0",
                    "os": "windows",
                    "arch": "x86_64",
                    "backend": "cpu",
                    "url": "https://example.com/whisper.zip",
                    "sha256": "{VALID_SHA}",
                    "sizeBytes": 12,
                    "archiveFormat": "zip",
                    "entrypoint": "../evil.exe"
                }}]
            }}"#
        );
        assert!(matches!(
            parse_manifest_json(&bad_entry),
            Err(RuntimeError::UnsafeArchivePath(_))
        ));
    }
}
