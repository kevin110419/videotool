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

/// 기본 STT Whisper GGML 모델 자산 ID (`PRESET-03`: large-v3-turbo, q8_0)
pub const DEFAULT_WHISPER_MODEL_ID: &str = "whisper-large-v3-turbo-q8_0";
/// 기본 Silero VAD ONNX 모델 자산 ID
pub const DEFAULT_SILERO_VAD_MODEL_ID: &str = "silero-vad-v6.3";

/// 내장 기본 자산 카탈로그.
/// Phase 6 STT(whisper.cpp, large-v3-turbo-q8_0, ONNX Runtime CPU, Silero VAD v6.3)는 공식 릴리즈 URL·SHA-256으로 고정한다.
// shortcut: Phase 7에서 PRESET-05 확정 시 llama.cpp 및 기본 LLM GGUF 자산을 공식 릴리즈 URL·SHA-256으로 교체
pub fn default_catalog() -> ManifestCatalog {
    const PLACEHOLDER_SHA256: &str =
        "0000000000000000000000000000000000000000000000000000000000000000";

    let mut assets = vec![
        // whisper.cpp 공식 릴리즈 (ggml-org/whisper.cpp b5907)
        ManifestAsset {
            id: "whisper-cuda-windows-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Whisper,
            version: "b5907".to_string(),
            os: Some(TargetOs::Windows),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Cuda),
            url: "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-win-cuda-12.4.0-x64.zip".to_string(),
            sha256: "34f872ce724ca1ff0a4afca481853e5ee74250f8cb22153e499f953562846039".to_string(),
            size_bytes: 735_571_214,
            archive_format: ArchiveFormat::Zip,
            recommended_vram_mb: Some(4096),
            entrypoint: Some("Release/whisper-cli.exe".to_string()),
        },
        ManifestAsset {
            id: "whisper-cpu-windows-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Whisper,
            version: "b5907".to_string(),
            os: Some(TargetOs::Windows),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Cpu),
            url: "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip".to_string(),
            sha256: "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b".to_string(),
            size_bytes: 9_168_428,
            archive_format: ArchiveFormat::Zip,
            recommended_vram_mb: None,
            entrypoint: Some("Release/whisper-cli.exe".to_string()),
        },
        ManifestAsset {
            id: "whisper-cpu-linux-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Whisper,
            version: "b5907".to_string(),
            os: Some(TargetOs::Linux),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Cpu),
            url: "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-ubuntu-x64.tar.gz".to_string(),
            sha256: "a6199027fe5b4239c84171d2bca4c0ff44ec86a515494d5a39b237b212d429bd".to_string(),
            size_bytes: 10_413_708,
            archive_format: ArchiveFormat::TarGz,
            recommended_vram_mb: None,
            entrypoint: Some("whisper-bin-ubuntu-x64/whisper-cli".to_string()),
        },
        // PRESET-03 확정 Whisper GGML 모델 (ggerganov/whisper.cpp)
        ManifestAsset {
            id: DEFAULT_WHISPER_MODEL_ID.to_string(),
            kind: AssetKind::Model,
            component: RuntimeComponent::WhisperModel,
            version: "large-v3-turbo-q8_0".to_string(),
            os: None,
            arch: None,
            backend: None,
            url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q8_0.bin".to_string(),
            sha256: "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1".to_string(),
            size_bytes: 874_188_075,
            archive_format: ArchiveFormat::Raw,
            recommended_vram_mb: Some(2048),
            entrypoint: Some("ggml-large-v3-turbo-q8_0.bin".to_string()),
        },
        // ONNX Runtime CPU 동적 라이브러리 (microsoft/onnxruntime v1.31.1, ort api-31 호환)
        ManifestAsset {
            id: "ort-cpu-windows-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Ort,
            version: "1.31.1".to_string(),
            os: Some(TargetOs::Windows),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Cpu),
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-win-x64-1.31.1.zip".to_string(),
            sha256: "5869e26bb25314375f2d5ef1877e3ea06b1543d6c710e6e4a1ec2f7177ab4b2c".to_string(),
            size_bytes: 82_929_944,
            archive_format: ArchiveFormat::Zip,
            recommended_vram_mb: None,
            entrypoint: Some("onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll".to_string()),
        },
        ManifestAsset {
            id: "ort-cpu-linux-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Ort,
            version: "1.31.1".to_string(),
            os: Some(TargetOs::Linux),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Cpu),
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-linux-x64-1.31.1.tgz".to_string(),
            sha256: "c849e36a1ef3e22d4ff217b9d1ce4a3cf5b9467b975610913ae959ad5b16bdc9".to_string(),
            size_bytes: 11_413_655,
            archive_format: ArchiveFormat::TarGz,
            recommended_vram_mb: None,
            entrypoint: Some("onnxruntime-linux-x64-1.31.1/lib/libonnxruntime.so.1.31.1".to_string()),
        },
        // Silero VAD ONNX 모델 (snakers4/silero-vad v6.3)
        ManifestAsset {
            id: DEFAULT_SILERO_VAD_MODEL_ID.to_string(),
            kind: AssetKind::Model,
            component: RuntimeComponent::VisionModel,
            version: "6.3".to_string(),
            os: None,
            arch: None,
            backend: None,
            url: "https://raw.githubusercontent.com/snakers4/silero-vad/v6.3/src/silero_vad/data/silero_vad.onnx".to_string(),
            sha256: "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31".to_string(),
            size_bytes: 2_204_103,
            archive_format: ArchiveFormat::Raw,
            recommended_vram_mb: None,
            entrypoint: Some("silero_vad.onnx".to_string()),
        },
    ];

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
        catalog_version: "2026.12.1".to_string(),
        min_app_version: Some("0.6.0".to_string()),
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
        assert_eq!(
            win_cuda.entrypoint.as_deref(),
            Some("Release/whisper-cli.exe")
        );

        let whisper_model = match_asset(
            &catalog,
            RuntimeComponent::WhisperModel,
            TargetOs::Windows,
            TargetArch::X86_64,
            None,
        )
        .expect("default whisper model");
        assert_eq!(whisper_model.id, DEFAULT_WHISPER_MODEL_ID);
        assert_eq!(
            whisper_model.entrypoint.as_deref(),
            Some("ggml-large-v3-turbo-q8_0.bin")
        );

        let vad_model = match_asset(
            &catalog,
            RuntimeComponent::VisionModel,
            TargetOs::Windows,
            TargetArch::X86_64,
            None,
        )
        .expect("default silero vad model");
        assert_eq!(vad_model.id, DEFAULT_SILERO_VAD_MODEL_ID);

        let win_ort = match_asset(
            &catalog,
            RuntimeComponent::Ort,
            TargetOs::Windows,
            TargetArch::X86_64,
            Some(BackendKind::Cpu),
        )
        .expect("win cpu ort");
        assert_eq!(win_ort.id, "ort-cpu-windows-x86_64");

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
