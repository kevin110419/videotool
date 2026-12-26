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
pub struct CompanionArchive {
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub archive_format: ArchiveFormat,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companion_archives: Vec<CompanionArchive>,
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
        for companion in &asset.companion_archives {
            if !(companion.url.starts_with("https://") || companion.url.starts_with("http://")) {
                return Err(RuntimeError::ManifestInvalid(format!(
                    "자산 '{}'의 동반 아카이브 URL은 http:// 또는 https://여야 합니다.",
                    asset.id
                )));
            }
            if !is_valid_sha256_hex(&companion.sha256) {
                return Err(RuntimeError::ManifestInvalid(format!(
                    "자산 '{}'의 동반 아카이브 SHA-256 해시 형식이 올바르지 않습니다.",
                    asset.id
                )));
            }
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

/// 필요한 자산. 런타임은 실행 환경에 맞는 항목을 찾고, 모델은 같은 종류가 여러 개 있으므로 ID로 지정한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetRef<'a> {
    Runtime(RuntimeComponent, BackendKind),
    Model(&'a str),
}

impl ManifestAsset {
    pub fn supports(&self, os: TargetOs, arch: TargetArch) -> bool {
        self.os.is_none_or(|target| target == os) && self.arch.is_none_or(|target| target == arch)
    }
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
        if asset.component != component || !asset.supports(os, arch) {
            return false;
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
/// 기본 로컬 LLM 번역 GGUF 모델 자산 ID (`PRESET-05`: Qwen3.5-9B, Q4_K_M)
pub const DEFAULT_LLM_MODEL_ID: &str = "llm-qwen3.5-9b-q4_k_m";

fn whisper_model(
    id: &str,
    version: &str,
    file_name: &str,
    sha256: &str,
    size_bytes: u64,
) -> ManifestAsset {
    ManifestAsset {
        id: id.to_string(),
        kind: AssetKind::Model,
        component: RuntimeComponent::WhisperModel,
        version: version.to_string(),
        os: None,
        arch: None,
        backend: None,
        url: format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{file_name}"),
        sha256: sha256.to_string(),
        size_bytes,
        archive_format: ArchiveFormat::Raw,
        recommended_vram_mb: None,
        entrypoint: Some(file_name.to_string()),
        companion_archives: Vec::new(),
    }
}

fn llm_model(
    id: &str,
    version: &str,
    repository: &str,
    file_name: &str,
    sha256: &str,
    size_bytes: u64,
    recommended_vram_mb: Option<u64>,
) -> ManifestAsset {
    ManifestAsset {
        id: id.to_string(),
        kind: AssetKind::Model,
        component: RuntimeComponent::LlmModel,
        version: version.to_string(),
        os: None,
        arch: None,
        backend: None,
        url: format!("https://huggingface.co/{repository}/resolve/main/{file_name}"),
        sha256: sha256.to_string(),
        size_bytes,
        archive_format: ArchiveFormat::Raw,
        recommended_vram_mb,
        entrypoint: Some(file_name.to_string()),
        companion_archives: Vec::new(),
    }
}

/// 내장 기본 자산 카탈로그.
/// STT(whisper.cpp, Whisper 모델, ONNX Runtime CPU, Silero VAD v6.3) 및
/// 번역(llama.cpp b13563, GGUF 모델)을 공식 릴리즈 URL·SHA-256으로 고정한다.
pub fn default_catalog() -> ManifestCatalog {
    let assets = vec![
        // whisper.cpp 공식 릴리즈 (ggml-org/whisper.cpp b5907). Windows Vulkan 파일은 앱에 포함한다.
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
            companion_archives: Vec::new(),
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
            companion_archives: Vec::new(),
        },
        // whisper.cpp 공식 릴리즈에 Linux Vulkan 빌드가 없어, whisper-subs가 수정 없이 빌드한 v1.9.5를 사용한다.
        ManifestAsset {
            id: "whisper-vulkan-linux-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Whisper,
            version: "v1.9.5".to_string(),
            os: Some(TargetOs::Linux),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Vulkan),
            url: "https://github.com/GeiserX/whisper-subs/releases/download/v4.18.0.0/whisper-cli-linux-x64-vulkan".to_string(),
            sha256: "845bcebd53d75f50cdb2eda31874fbef0edd5167ce0876de8cb3a60ed1e34168".to_string(),
            size_bytes: 40_220_504,
            archive_format: ArchiveFormat::Raw,
            recommended_vram_mb: None,
            entrypoint: Some("whisper-cli".to_string()),
            companion_archives: Vec::new(),
        },
        // PRESET-03·PRESET-08 확정 Whisper GGML 모델 (ggerganov/whisper.cpp)
        whisper_model(
            "whisper-base-q8_0",
            "base-q8_0",
            "ggml-base-q8_0.bin",
            "c577b9a86e7e048a0b7eada054f4dd79a56bbfa911fbdacf900ac5b567cbb7d9",
            81_768_585,
        ),
        whisper_model(
            "whisper-small-q8_0",
            "small-q8_0",
            "ggml-small-q8_0.bin",
            "49c8fb02b65e6049d5fa6c04f81f53b867b5ec9540406812c643f177317f779f",
            264_464_607,
        ),
        whisper_model(
            DEFAULT_WHISPER_MODEL_ID,
            "large-v3-turbo-q8_0",
            "ggml-large-v3-turbo-q8_0.bin",
            "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1",
            874_188_075,
        ),
        whisper_model(
            "whisper-large-v3-turbo-f16",
            "large-v3-turbo-f16",
            "ggml-large-v3-turbo.bin",
            "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
            1_624_555_275,
        ),
        whisper_model(
            "whisper-large-v3-f16",
            "large-v3-f16",
            "ggml-large-v3.bin",
            "64d182b440b98d5203c4f9bd541544d84c605196c4f7b845dfa11fb23594d1e2",
            3_095_033_483,
        ),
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
            companion_archives: Vec::new(),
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
            companion_archives: Vec::new(),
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
            companion_archives: Vec::new(),
        },
        // llama.cpp 공식 릴리즈 (ggml-org/llama.cpp b13563) - Windows x86_64
        ManifestAsset {
            id: "llama-cuda-windows-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Llama,
            version: "b13563-cuda13.5".to_string(),
            os: Some(TargetOs::Windows),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Cuda),
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b13563/llama-b13563-bin-win-cuda-13.5-x64.zip".to_string(),
            sha256: "4dcf5da98364d86b1debef13b1e6746db87aba67551207820f0684aeeb468c2f".to_string(),
            size_bytes: 239_734_880,
            archive_format: ArchiveFormat::Zip,
            recommended_vram_mb: Some(7168),
            entrypoint: Some("llama-server.exe".to_string()),
            companion_archives: vec![CompanionArchive {
                url: "https://github.com/ggml-org/llama.cpp/releases/download/b13563/cudart-llama-bin-win-cuda-13.5-x64.zip".to_string(),
                sha256: "c2bf4cc202bfbaaa7a0b75f5082457c3811326947bb216059b72839d844e9cba".to_string(),
                size_bytes: 426_314_199,
                archive_format: ArchiveFormat::Zip,
            }],
        },
        ManifestAsset {
            id: "llama-vulkan-windows-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Llama,
            version: "b13563".to_string(),
            os: Some(TargetOs::Windows),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Vulkan),
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b13563/llama-b13563-bin-win-vulkan-x64.zip".to_string(),
            sha256: "00052f25efdb02aa43bdcf18d2523cf02720f02a54c2a289a93aa1d0801d6416".to_string(),
            size_bytes: 31_121_522,
            archive_format: ArchiveFormat::Zip,
            recommended_vram_mb: Some(7168),
            entrypoint: Some("llama-server.exe".to_string()),
            companion_archives: Vec::new(),
        },
        ManifestAsset {
            id: "llama-rocm-windows-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Llama,
            version: "b13563".to_string(),
            os: Some(TargetOs::Windows),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Rocm),
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b13563/llama-b13563-bin-win-rocm-10.0-x64.zip".to_string(),
            sha256: "bc6215d281ab91d6d36b34eff9a5dcaddb6345c11becb9ed488871e49e9d5302".to_string(),
            size_bytes: 460_519_421,
            archive_format: ArchiveFormat::Zip,
            recommended_vram_mb: Some(7168),
            entrypoint: Some("llama-server.exe".to_string()),
            companion_archives: Vec::new(),
        },
        ManifestAsset {
            id: "llama-cpu-windows-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Llama,
            version: "b13563".to_string(),
            os: Some(TargetOs::Windows),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Cpu),
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b13563/llama-b13563-bin-win-cpu-x64.zip".to_string(),
            sha256: "bc15017ab93bc58482cad19d3c5f3fb5efaab826a4b8579688c3720b74fad24c".to_string(),
            size_bytes: 27_739_870,
            archive_format: ArchiveFormat::Zip,
            recommended_vram_mb: None,
            entrypoint: Some("llama-server.exe".to_string()),
            companion_archives: Vec::new(),
        },
        // llama.cpp 공식 릴리즈 (ggml-org/llama.cpp b13563) - Linux x86_64
        ManifestAsset {
            id: "llama-cuda-linux-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Llama,
            version: "b13563-cuda13.5".to_string(),
            os: Some(TargetOs::Linux),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Cuda),
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b13563/llama-b13563-bin-ubuntu-cuda-13.5-x64.tar.gz".to_string(),
            sha256: "622483c95b4dd93e32c9fbacf691131d3c3f3cf86b4337ae7e74693cd6c34d54".to_string(),
            size_bytes: 237_700_267,
            archive_format: ArchiveFormat::TarGz,
            recommended_vram_mb: Some(7168),
            entrypoint: Some("llama-b13563/llama-server".to_string()),
            companion_archives: vec![CompanionArchive {
                url: "https://github.com/ggml-org/llama.cpp/releases/download/b13563/cudart-llama-b13563-bin-ubuntu-cuda-13.5-x64.tar.gz".to_string(),
                sha256: "7557b2dfba857430c3b22bd8a3a2cd9da4f874c72f536524462574890ab8f7b3".to_string(),
                size_bytes: 444_080_217,
                archive_format: ArchiveFormat::TarGz,
            }],
        },
        ManifestAsset {
            id: "llama-vulkan-linux-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Llama,
            version: "b13563".to_string(),
            os: Some(TargetOs::Linux),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Vulkan),
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b13563/llama-b13563-bin-ubuntu-vulkan-x64.tar.gz".to_string(),
            sha256: "ea5081dfbbf2437e1d9a489dd0339f2c96435c05b34da3c2fa9e66197b778f97".to_string(),
            size_bytes: 29_482_558,
            archive_format: ArchiveFormat::TarGz,
            recommended_vram_mb: Some(7168),
            entrypoint: Some("llama-b13563/llama-server".to_string()),
            companion_archives: Vec::new(),
        },
        ManifestAsset {
            id: "llama-cpu-linux-x86_64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Llama,
            version: "b13563".to_string(),
            os: Some(TargetOs::Linux),
            arch: Some(TargetArch::X86_64),
            backend: Some(BackendKind::Cpu),
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b13563/llama-b13563-bin-ubuntu-x64.tar.gz".to_string(),
            sha256: "ddd0522c26eefbdd5d6cbe800608edef26ff1080405fa19d82b081a589ec83cf".to_string(),
            size_bytes: 24_812_834,
            archive_format: ArchiveFormat::TarGz,
            recommended_vram_mb: None,
            entrypoint: Some("llama-b13563/llama-server".to_string()),
            companion_archives: Vec::new(),
        },
        // PRESET-05·PRESET-09 확정 번역 GGUF 모델
        llm_model(
            "llm-qwen3.5-4b-q4_k_m",
            "Qwen3.5-4B-Q4_K_M",
            "unsloth/Qwen3.5-4B-GGUF",
            "Qwen3.5-4B-Q4_K_M.gguf",
            "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4",
            2_740_937_888,
            None,
        ),
        llm_model(
            DEFAULT_LLM_MODEL_ID,
            "Qwen3.5-9B-Q4_K_M",
            "unsloth/Qwen3.5-9B-GGUF",
            "Qwen3.5-9B-Q4_K_M.gguf",
            "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8",
            5_680_522_464,
            Some(7168),
        ),
        llm_model(
            "llm-gemma-4-e4b-qat-q4_0",
            "Gemma-4-E4B-QAT-Q4_0",
            "google/gemma-4-E4B-it-qat-q4_0-gguf",
            "gemma-4-E4B_q4_0-it.gguf",
            "676c35070db6dbe52f93e9c864ee0fba4eddea94b9c875d9cb10daff453fbaee",
            5_154_941_280,
            None,
        ),
        llm_model(
            "llm-gemma-4-12b-qat-q4_0",
            "Gemma-4-12B-QAT-Q4_0",
            "google/gemma-4-12B-it-qat-q4_0-gguf",
            "gemma-4-12b-it-qat-q4_0.gguf",
            "93567e57a8fe10b23569b9d9ec38cd005deedf71e29477c421a4b83f418a538b",
            6_975_879_296,
            None,
        ),
    ];

    ManifestCatalog {
        schema_version: MANIFEST_SCHEMA_VERSION,
        catalog_version: "2026.12.3".to_string(),
        min_app_version: Some("0.7.0".to_string()),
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

        // Windows의 GPU용 whisper.cpp는 앱에 포함된 Vulkan 파일이다.
        let win_whisper = |backend| {
            match_asset(
                &catalog,
                RuntimeComponent::Whisper,
                TargetOs::Windows,
                TargetArch::X86_64,
                Some(backend),
            )
        };
        assert!(win_whisper(BackendKind::Cuda).is_none());
        assert_eq!(
            win_whisper(BackendKind::Cpu)
                .expect("win cpu whisper")
                .entrypoint
                .as_deref(),
            Some("Release/whisper-cli.exe")
        );

        for id in [
            "whisper-base-q8_0",
            "whisper-small-q8_0",
            DEFAULT_WHISPER_MODEL_ID,
            "whisper-large-v3-turbo-f16",
            "whisper-large-v3-f16",
            DEFAULT_SILERO_VAD_MODEL_ID,
            DEFAULT_LLM_MODEL_ID,
            "llm-qwen3.5-4b-q4_k_m",
            "llm-gemma-4-e4b-qat-q4_0",
            "llm-gemma-4-12b-qat-q4_0",
        ] {
            assert!(
                catalog.assets.iter().any(|asset| asset.id == id),
                "{id} 모델이 카탈로그에 있어야 합니다"
            );
        }

        let win_ort = match_asset(
            &catalog,
            RuntimeComponent::Ort,
            TargetOs::Windows,
            TargetArch::X86_64,
            Some(BackendKind::Cpu),
        )
        .expect("win cpu ort");
        assert_eq!(win_ort.id, "ort-cpu-windows-x86_64");

        let win_llama_cuda = match_asset(
            &catalog,
            RuntimeComponent::Llama,
            TargetOs::Windows,
            TargetArch::X86_64,
            Some(BackendKind::Cuda),
        )
        .expect("win cuda llama");
        assert_eq!(win_llama_cuda.id, "llama-cuda-windows-x86_64");
        assert_eq!(win_llama_cuda.entrypoint.as_deref(), Some("llama-server.exe"));
        assert_eq!(win_llama_cuda.companion_archives.len(), 1);

        let linux_whisper_vulkan = match_asset(
            &catalog,
            RuntimeComponent::Whisper,
            TargetOs::Linux,
            TargetArch::X86_64,
            Some(BackendKind::Vulkan),
        )
        .expect("linux vulkan whisper asset");
        assert_eq!(linux_whisper_vulkan.id, "whisper-vulkan-linux-x86_64");

        let linux_vulkan = match_asset(
            &catalog,
            RuntimeComponent::Llama,
            TargetOs::Linux,
            TargetArch::X86_64,
            Some(BackendKind::Vulkan),
        )
        .expect("linux vulkan llama");
        assert_eq!(linux_vulkan.id, "llama-vulkan-linux-x86_64");
        assert_eq!(linux_vulkan.archive_format, ArchiveFormat::TarGz);
        assert_eq!(
            linux_vulkan.entrypoint.as_deref(),
            Some("llama-b13563/llama-server")
        );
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
