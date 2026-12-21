use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;
use toml::Value;

pub const CONFIG_SCHEMA_VERSION: u32 = 1;

// shortcut: Phase 6에서 PRESET-04 확정 시 VAD 및 Whisper 파라미터 스키마와 초기값을 정본 값으로 교체
const VAD_THRESHOLD_MIN: f64 = 0.05;
const VAD_THRESHOLD_MAX: f64 = 0.95;
const VAD_MIN_SILENCE_MS_MIN: u32 = 50;
const VAD_MIN_SILENCE_MS_MAX: u32 = 10_000;
const WHISPER_THREADS_MAX: u32 = 128;
const WHISPER_BEAM_SIZE_MIN: u32 = 1;
const WHISPER_BEAM_SIZE_MAX: u32 = 16;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("설정 파일 디렉터리 생성 실패 ({path}): {source}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("설정 파일 읽기 실패 ({path}): {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("설정 파일 쓰기 실패 ({path}): {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceId {
    Edit,
    Stt,
    Translate,
}

impl WorkspaceId {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Stt => "stt",
            Self::Translate => "translate",
        }
    }

    fn from_str_opt(value: &str) -> Option<Self> {
        match value {
            "edit" => Some(Self::Edit),
            "stt" => Some(Self::Stt),
            "translate" => Some(Self::Translate),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneralConfig {
    pub default_workspace: WorkspaceId,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            default_workspace: WorkspaceId::Edit,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VadConfig {
    pub threshold: f64,
    pub min_silence_ms: u32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            threshold: 0.5,
            min_silence_ms: 500,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhisperConfig {
    pub threads: u32,
    pub beam_size: u32,
}

impl Default for WhisperConfig {
    fn default() -> Self {
        Self {
            threads: 0,
            beam_size: 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaConfig {
    pub ffmpeg_dir: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub schema_version: u32,
    pub general: GeneralConfig,
    pub media: MediaConfig,
    pub vad: VadConfig,
    pub whisper: WhisperConfig,
    pub runtime: RuntimeConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            general: GeneralConfig::default(),
            media: MediaConfig::default(),
            vad: VadConfig::default(),
            whisper: WhisperConfig::default(),
            runtime: RuntimeConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigLoadResult {
    pub config: AppConfig,
    pub recovered: bool,
    pub recovery_notes: Vec<String>,
    pub backup_path: Option<PathBuf>,
}

pub fn load_or_init_config(path: &Path) -> Result<ConfigLoadResult, ConfigError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| ConfigError::CreateDir {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    if !path.exists() {
        let config = AppConfig::default();
        write_config_file(path, &config)?;
        return Ok(ConfigLoadResult {
            config,
            recovered: false,
            recovery_notes: Vec::new(),
            backup_path: None,
        });
    }

    let raw = fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })?;

    match toml::from_str::<Value>(&raw) {
        Ok(Value::Table(root)) => {
            let (config, notes) = parse_and_validate(&root);
            if notes.is_empty() {
                Ok(ConfigLoadResult {
                    config,
                    recovered: false,
                    recovery_notes: Vec::new(),
                    backup_path: None,
                })
            } else {
                write_config_file(path, &config)?;
                Ok(ConfigLoadResult {
                    config,
                    recovered: true,
                    recovery_notes: notes,
                    backup_path: None,
                })
            }
        }
        Ok(_) => recover_corrupted_file(
            path,
            "설정 파일 최상위 구조가 TOML 테이블이 아니어서 기본값으로 복구했습니다.".to_string(),
        ),
        Err(err) => recover_corrupted_file(
            path,
            format!("TOML 구문 오류로 기본값으로 복구했습니다: {err}"),
        ),
    }
}

fn recover_corrupted_file(path: &Path, reason: String) -> Result<ConfigLoadResult, ConfigError> {
    let backup_path = build_backup_path(path);
    // 손상된 사용자 파일의 내용 유실을 막기 위해 덮어쓰기 전에 백업한다.
    let saved_backup = fs::copy(path, &backup_path).ok().map(|_| backup_path);

    let config = AppConfig::default();
    write_config_file(path, &config)?;

    Ok(ConfigLoadResult {
        config,
        recovered: true,
        recovery_notes: vec![reason],
        backup_path: saved_backup,
    })
}

fn build_backup_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

fn parse_and_validate(root: &toml::map::Map<String, Value>) -> (AppConfig, Vec<String>) {
    let defaults = AppConfig::default();
    let mut config = defaults.clone();
    let mut notes = Vec::new();

    match root.get("schema_version").and_then(Value::as_integer) {
        Some(v) if v == i64::from(CONFIG_SCHEMA_VERSION) => {
            config.schema_version = CONFIG_SCHEMA_VERSION;
        }
        _ => {
            notes.push(format!(
                "schema_version이 누락되었거나 지원되지 않아 기본값({})으로 복구했습니다.",
                CONFIG_SCHEMA_VERSION
            ));
        }
    }

    if let Some(general) = root.get("general").and_then(Value::as_table) {
        match general
            .get("default_workspace")
            .and_then(Value::as_str)
            .and_then(WorkspaceId::from_str_opt)
        {
            Some(ws) => config.general.default_workspace = ws,
            None => notes.push(format!(
                "general.default_workspace 값이 올바르지 않아 기본값(\"{}\")으로 복구했습니다.",
                defaults.general.default_workspace.as_str()
            )),
        }
    } else {
        notes.push("[general] 섹션이 누락되어 기본값으로 복구했습니다.".to_string());
    }

    if let Some(media_val) = root.get("media") {
        if let Some(media) = media_val.as_table() {
            if let Some(dir_val) = media.get("ffmpeg_dir") {
                match dir_val.as_str() {
                    Some(dir) => config.media.ffmpeg_dir = dir.trim().to_string(),
                    None => notes.push(
                        "media.ffmpeg_dir 값이 문자열이 아니어서 기본값(\"\")으로 복구했습니다."
                            .to_string(),
                    ),
                }
            }
        } else {
            notes.push("[media] 섹션 형식이 올바르지 않아 기본값으로 복구했습니다.".to_string());
        }
    }

    if let Some(vad) = root.get("vad").and_then(Value::as_table) {
        match extract_number(vad.get("threshold")) {
            Some(v) if (VAD_THRESHOLD_MIN..=VAD_THRESHOLD_MAX).contains(&v) => {
                config.vad.threshold = v;
            }
            _ => notes.push(format!(
                "vad.threshold 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                VAD_THRESHOLD_MIN, VAD_THRESHOLD_MAX, defaults.vad.threshold
            )),
        }

        match extract_u32(vad.get("min_silence_ms")) {
            Some(v) if (VAD_MIN_SILENCE_MS_MIN..=VAD_MIN_SILENCE_MS_MAX).contains(&v) => {
                config.vad.min_silence_ms = v;
            }
            _ => notes.push(format!(
                "vad.min_silence_ms 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                VAD_MIN_SILENCE_MS_MIN, VAD_MIN_SILENCE_MS_MAX, defaults.vad.min_silence_ms
            )),
        }
    } else {
        notes.push("[vad] 섹션이 누락되어 기본값으로 복구했습니다.".to_string());
    }

    if let Some(whisper) = root.get("whisper").and_then(Value::as_table) {
        match extract_u32(whisper.get("threads")) {
            Some(v) if v <= WHISPER_THREADS_MAX => {
                config.whisper.threads = v;
            }
            _ => notes.push(format!(
                "whisper.threads 값이 허용 범위(0..={})를 벗어나 기본값({})으로 복구했습니다.",
                WHISPER_THREADS_MAX, defaults.whisper.threads
            )),
        }

        match extract_u32(whisper.get("beam_size")) {
            Some(v) if (WHISPER_BEAM_SIZE_MIN..=WHISPER_BEAM_SIZE_MAX).contains(&v) => {
                config.whisper.beam_size = v;
            }
            _ => notes.push(format!(
                "whisper.beam_size 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                WHISPER_BEAM_SIZE_MIN, WHISPER_BEAM_SIZE_MAX, defaults.whisper.beam_size
            )),
        }
    } else {
        notes.push("[whisper] 섹션이 누락되어 기본값으로 복구했습니다.".to_string());
    }

    // [runtime] 섹션은 선택 항목으로 두어 기존 config.toml과 호환성을 유지한다.
    if let Some(runtime_val) = root.get("runtime") {
        if let Some(runtime) = runtime_val.as_table() {
            if let Some(url_val) = runtime.get("manifest_url") {
                match url_val.as_str().map(str::trim) {
                    Some("") => config.runtime.manifest_url = None,
                    Some(url) if is_valid_manifest_url(url) => {
                        config.runtime.manifest_url = Some(url.to_string());
                    }
                    _ => notes.push(
                        "runtime.manifest_url 값이 올바른 http(s) URL이 아니어서 기본값으로 복구했습니다."
                            .to_string(),
                    ),
                }
            }
        } else {
            notes.push("[runtime] 섹션 형식이 올바르지 않아 기본값으로 복구했습니다.".to_string());
        }
    }

    (config, notes)
}

fn is_valid_manifest_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && url.len() > "http://".len()
}

fn extract_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Float(v) if v.is_finite() => Some(*v),
        Value::Integer(v) => Some(*v as f64),
        _ => None,
    }
}

fn extract_u32(value: Option<&Value>) -> Option<u32> {
    let raw = value?.as_integer()?;
    u32::try_from(raw).ok()
}

fn write_config_file(path: &Path, config: &AppConfig) -> Result<(), ConfigError> {
    let rendered = render_config_toml(config);
    fs::write(path, rendered).map_err(|source| ConfigError::Write {
        path: path.to_path_buf(),
        source,
    })
}

pub fn render_config_toml(config: &AppConfig) -> String {
    let escaped_ffmpeg_dir = config
        .media
        .ffmpeg_dir
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!(
        r#"# videotool 내장 설정 파일 (config.toml)
# 메모장 등 일반 텍스트 편집기로 직접 수정할 수 있습니다.
# 잘못된 형식이나 허용 범위를 벗어난 값이 입력되면 앱 실행 시 기본값으로 자동 복구됩니다.

schema_version = {schema_version}

[general]
# 기본 시작 작업 영역: "edit" | "stt" | "translate"
default_workspace = "{default_workspace}"

[media]
# FFmpeg / FFprobe 디렉터리 경로 (비어 있으면 runtimes/ffmpeg 또는 시스템 PATH 자동 탐색)
ffmpeg_dir = "{ffmpeg_dir}"

[vad]
# 음성 활동 감지(VAD) 임계값 (0.05 ~ 0.95)
threshold = {threshold}
# 최소 무음 길이 (밀리초, 50 ~ 10000)
min_silence_ms = {min_silence_ms}

[whisper]
# 추론 스레드 수 (0 = 자동, 0 ~ 128)
threads = {threads}
# 빔 탐색 크기 (1 ~ 16)
beam_size = {beam_size}

[runtime]
# 원격 자산 카탈로그(manifest.json) URL 오버라이드 (비워두면 내장 카탈로그 사용)
manifest_url = "{manifest_url}"
"#,
        schema_version = config.schema_version,
        default_workspace = config.general.default_workspace.as_str(),
        ffmpeg_dir = escaped_ffmpeg_dir,
        threshold = config.vad.threshold,
        min_silence_ms = config.vad.min_silence_ms,
        threads = config.whisper.threads,
        beam_size = config.whisper.beam_size,
        manifest_url = config
            .runtime
            .manifest_url
            .as_deref()
            .unwrap_or("")
            .replace('\\', "\\\\")
            .replace('"', "\\\""),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn creates_default_config_when_missing_and_loads_cleanly() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join("config").join("config.toml");

        let first = load_or_init_config(&path).expect("init config");
        assert!(path.is_file());
        assert!(!first.recovered);
        assert_eq!(first.config, AppConfig::default());

        let second = load_or_init_config(&path).expect("reload config");
        assert!(!second.recovered);
        assert_eq!(second.config, AppConfig::default());
    }

    #[test]
    fn loads_valid_user_edited_config_without_recovery() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join("config.toml");

        fs::write(
            &path,
            r#"
schema_version = 1

[general]
default_workspace = "stt"

[vad]
threshold = 0.65
min_silence_ms = 800

[whisper]
threads = 4
beam_size = 3
"#,
        )
        .expect("write custom config");

        let result = load_or_init_config(&path).expect("load custom config");
        assert!(!result.recovered);
        assert!(result.recovery_notes.is_empty());
        assert_eq!(result.config.general.default_workspace, WorkspaceId::Stt);
        assert_eq!(result.config.vad.threshold, 0.65);
        assert_eq!(result.config.vad.min_silence_ms, 800);
        assert_eq!(result.config.whisper.threads, 4);
        assert_eq!(result.config.whisper.beam_size, 3);
    }

    #[test]
    fn recovers_corrupted_toml_to_defaults_and_creates_backup() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join("config.toml");
        fs::write(&path, "[[[broken toml ===").expect("write broken");

        let result = load_or_init_config(&path).expect("recover broken");
        assert!(result.recovered);
        assert_eq!(result.config, AppConfig::default());
        assert!(!result.recovery_notes.is_empty());

        let backup = result.backup_path.expect("backup path");
        assert!(backup.is_file());
        assert_eq!(
            fs::read_to_string(&backup).expect("read backup"),
            "[[[broken toml ==="
        );

        let reloaded = load_or_init_config(&path).expect("reload after recovery");
        assert!(!reloaded.recovered);
        assert_eq!(reloaded.config, AppConfig::default());
    }

    #[test]
    fn recovers_only_invalid_fields_and_preserves_valid_values() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join("config.toml");

        fs::write(
            &path,
            r#"
schema_version = 1

[general]
default_workspace = "translate"

[vad]
threshold = 9.9
min_silence_ms = 750

[whisper]
threads = -2
beam_size = 8
"#,
        )
        .expect("write partially invalid config");

        let result = load_or_init_config(&path).expect("partial recover");
        assert!(result.recovered);
        assert_eq!(result.recovery_notes.len(), 2);
        assert_eq!(
            result.config.general.default_workspace,
            WorkspaceId::Translate
        );
        assert_eq!(result.config.vad.threshold, VadConfig::default().threshold);
        assert_eq!(result.config.vad.min_silence_ms, 750);
        assert_eq!(result.config.whisper.threads, WhisperConfig::default().threads);
        assert_eq!(result.config.whisper.beam_size, 8);

        let reloaded = load_or_init_config(&path).expect("reload repaired");
        assert!(!reloaded.recovered);
        assert_eq!(reloaded.config, result.config);
    }

    #[test]
    fn loads_and_recovers_optional_media_ffmpeg_dir_setting() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join("config.toml");

        fs::write(
            &path,
            r#"
schema_version = 1

[general]
default_workspace = "edit"

[media]
ffmpeg_dir = "C:\\tools\\ffmpeg"

[vad]
threshold = 0.5
min_silence_ms = 500

[whisper]
threads = 0
beam_size = 5
"#,
        )
        .expect("write media config");

        let valid = load_or_init_config(&path).expect("load valid media config");
        assert!(!valid.recovered);
        assert_eq!(valid.config.media.ffmpeg_dir, r"C:\tools\ffmpeg");

        fs::write(
            &path,
            r#"
schema_version = 1

[general]
default_workspace = "edit"

[media]
ffmpeg_dir = 12345

[vad]
threshold = 0.5
min_silence_ms = 500

[whisper]
threads = 0
beam_size = 5
"#,
        )
        .expect("write invalid media config");

        let repaired = load_or_init_config(&path).expect("recover invalid media config");
        assert!(repaired.recovered);
        assert_eq!(repaired.config.media.ffmpeg_dir, "");
    }
}
