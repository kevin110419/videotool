use crate::media::export::{EncodingMode, RateControl, VideoCodec, VideoEncoder};
use crate::paths::write_atomic;
use crate::runtime::hardware::BackendKind;
use crate::runtime::manifest::{
    is_safe_asset_id, DEFAULT_LLM_MODEL_ID, DEFAULT_WHISPER_MODEL_ID,
};
use crate::translate::chunker::{find_target_language, TranslateStyle, TARGET_LANGUAGES};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Map;
use std::fs;
use std::io::ErrorKind;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use thiserror::Error;
use toml::Value;

pub const CONFIG_SCHEMA_VERSION: u32 = 1;

// PRESET-04·PRESET-08 확정: VAD 및 Whisper 추론/환각 억제 항목의 허용 범위
const VAD_THRESHOLD_MIN: f64 = 0.05;
const VAD_THRESHOLD_MAX: f64 = 0.95;
const VAD_MIN_SPEECH_MS_MIN: u32 = 50;
const VAD_MIN_SPEECH_MS_MAX: u32 = 5_000;
const VAD_MIN_SILENCE_MS_MIN: u32 = 50;
const VAD_MIN_SILENCE_MS_MAX: u32 = 10_000;
const VAD_SPEECH_PAD_MS_MAX: u32 = 2_000;
const VAD_MAX_SPEECH_S_MIN: f64 = 5.0;
const VAD_MAX_SPEECH_S_MAX: f64 = 120.0;
const WHISPER_THREADS_MAX: u32 = 128;
const WHISPER_BEAM_SIZE_MIN: u32 = 1;
const WHISPER_BEAM_SIZE_MAX: u32 = 16;
const WHISPER_BEST_OF_MIN: u32 = 1;
const WHISPER_BEST_OF_MAX: u32 = 16;
const WHISPER_TEMPERATURE_MIN: f64 = 0.0;
const WHISPER_TEMPERATURE_MAX: f64 = 1.0;
const WHISPER_NO_SPEECH_THOLD_MIN: f64 = 0.0;
const WHISPER_NO_SPEECH_THOLD_MAX: f64 = 1.0;
const WHISPER_ENTROPY_THOLD_MIN: f64 = 0.0;
const WHISPER_ENTROPY_THOLD_MAX: f64 = 10.0;
const WHISPER_LOGPROB_THOLD_MIN: f64 = -10.0;
const WHISPER_LOGPROB_THOLD_MAX: f64 = 0.0;
/// PRESET-08 확정: 자동 인식과 수동 지정할 수 있는 원본 언어
const WHISPER_LANGUAGES: [&str; 14] = [
    "auto", "ko", "en", "ja", "zh", "es", "fr", "de", "ru", "pt", "it", "vi", "th", "id",
];
// PRESET-09 확정: 한 줄 권장 최대 글자 수의 허용 범위 (0은 제한 없음)
const TRANSLATE_MAX_LINE_CHARS_MIN: u32 = 10;
const TRANSLATE_MAX_LINE_CHARS_MAX: u32 = 60;
// PRESET-10 확정: 재인코딩 품질값과 평균 비트레이트의 허용 범위
const EXPORT_H264_QUALITY: RangeInclusive<u32> = 16..=30;
const EXPORT_AV1_QUALITY: RangeInclusive<u32> = 22..=50;
const EXPORT_BITRATE_MBPS: RangeInclusive<u32> = 1..=100;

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
    #[error("허용되지 않는 값이 있어 저장하지 않았습니다: {0}")]
    Invalid(String),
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
    pub check_updates_on_startup: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            default_workspace: WorkspaceId::Edit,
            check_updates_on_startup: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VadConfig {
    /// 끄면 무음을 제거하지 않고 전체 음성을 인식한다.
    pub enabled: bool,
    pub threshold: f64,
    pub min_speech_ms: u32,
    pub min_silence_ms: u32,
    pub speech_pad_ms: u32,
    pub max_speech_s: f64,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold: 0.5,
            min_speech_ms: 250,
            min_silence_ms: 500,
            speech_pad_ms: 200,
            max_speech_s: 30.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhisperConfig {
    /// 매니페스트의 Whisper 모델 자산 ID
    pub model: String,
    /// `auto` 또는 원본 언어 코드
    pub language: String,
    pub threads: u32,
    pub beam_size: u32,
    pub best_of: u32,
    pub temperature: f64,
    pub no_speech_threshold: f64,
    pub entropy_threshold: f64,
    pub logprob_threshold: f64,
    pub use_previous_context: bool,
}

impl Default for WhisperConfig {
    fn default() -> Self {
        Self {
            model: DEFAULT_WHISPER_MODEL_ID.to_string(),
            language: "auto".to_string(),
            threads: 0,
            beam_size: 5,
            best_of: 5,
            temperature: 0.0,
            no_speech_threshold: 0.6,
            entropy_threshold: 2.4,
            logprob_threshold: -1.0,
            use_previous_context: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateConfig {
    /// 매니페스트의 번역 모델 자산 ID
    pub model: String,
    pub target_language: String,
    pub style: TranslateStyle,
    /// 한 줄 권장 최대 글자 수. 0이면 제한하지 않는다.
    pub max_line_chars: u32,
}

impl Default for TranslateConfig {
    fn default() -> Self {
        Self {
            model: DEFAULT_LLM_MODEL_ID.to_string(),
            target_language: TARGET_LANGUAGES[0].code.to_string(),
            style: TranslateStyle::default(),
            max_line_chars: 0,
        }
    }
}

/// PRESET-10 확정: 영상 저장 옵션
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportConfig {
    pub mode: EncodingMode,
    pub codec: VideoCodec,
    pub encoder: VideoEncoder,
    pub rate_control: RateControl,
    pub h264_quality: u32,
    pub av1_quality: u32,
    pub bitrate_mbps: u32,
    /// 개별 컷 파일명 패턴 (확장자 제외)
    pub file_name_pattern: String,
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self {
            mode: EncodingMode::Lossless,
            codec: VideoCodec::H264,
            encoder: VideoEncoder::Software,
            rate_control: RateControl::Quality,
            h264_quality: 21,
            av1_quality: 32,
            bitrate_mbps: 10,
            file_name_pattern: "{원본명}_cut_{순번}".to_string(),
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
    /// 비어 있으면 권장 백엔드를 자동으로 사용한다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendKind>,
    /// 사용할 GPU 이름. 비어 있으면 자동으로 선택한다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub schema_version: u32,
    pub general: GeneralConfig,
    pub media: MediaConfig,
    pub vad: VadConfig,
    pub whisper: WhisperConfig,
    pub translate: TranslateConfig,
    pub export: ExportConfig,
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
            translate: TranslateConfig::default(),
            export: ExportConfig::default(),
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

    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == ErrorKind::InvalidData => {
            return recover_corrupted_file(
                path,
                "설정 파일이 UTF-8 인코딩이 아니어서 기본값으로 복구했습니다.".to_string(),
            );
        }
        Err(source) => {
            return Err(ConfigError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };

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

        // 이전 버전의 파일에 없는 항목은 안내 없이 기본값을 쓴다.
        match general.get("check_updates_on_startup") {
            None => {}
            Some(Value::Boolean(v)) => config.general.check_updates_on_startup = *v,
            Some(_) => notes.push(
                "general.check_updates_on_startup 값이 true 또는 false가 아니어서 기본값(true)으로 복구했습니다."
                    .to_string(),
            ),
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

    // 이전 버전의 파일에 없는 항목은 안내 없이 기본값을 쓴다.
    if let Some(vad) = root.get("vad").and_then(Value::as_table) {
        match vad.get("enabled") {
            None => {}
            Some(Value::Boolean(v)) => config.vad.enabled = *v,
            Some(_) => notes.push(
                "vad.enabled 값이 true 또는 false가 아니어서 기본값(true)으로 복구했습니다."
                    .to_string(),
            ),
        }

        match extract_number(vad.get("threshold")) {
            Some(v) if (VAD_THRESHOLD_MIN..=VAD_THRESHOLD_MAX).contains(&v) => {
                config.vad.threshold = v;
            }
            _ => notes.push(format!(
                "vad.threshold 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                VAD_THRESHOLD_MIN, VAD_THRESHOLD_MAX, defaults.vad.threshold
            )),
        }

        match extract_u32(vad.get("min_speech_ms")) {
            Some(v) if (VAD_MIN_SPEECH_MS_MIN..=VAD_MIN_SPEECH_MS_MAX).contains(&v) => {
                config.vad.min_speech_ms = v;
            }
            _ => notes.push(format!(
                "vad.min_speech_ms 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                VAD_MIN_SPEECH_MS_MIN, VAD_MIN_SPEECH_MS_MAX, defaults.vad.min_speech_ms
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

        match extract_u32(vad.get("speech_pad_ms")) {
            Some(v) if v <= VAD_SPEECH_PAD_MS_MAX => {
                config.vad.speech_pad_ms = v;
            }
            _ => notes.push(format!(
                "vad.speech_pad_ms 값이 허용 범위(0..={})를 벗어나 기본값({})으로 복구했습니다.",
                VAD_SPEECH_PAD_MS_MAX, defaults.vad.speech_pad_ms
            )),
        }

        match extract_number(vad.get("max_speech_s")) {
            Some(v) if (VAD_MAX_SPEECH_S_MIN..=VAD_MAX_SPEECH_S_MAX).contains(&v) => {
                config.vad.max_speech_s = v;
            }
            _ => notes.push(format!(
                "vad.max_speech_s 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                VAD_MAX_SPEECH_S_MIN, VAD_MAX_SPEECH_S_MAX, defaults.vad.max_speech_s
            )),
        }
    } else {
        notes.push("[vad] 섹션이 누락되어 기본값으로 복구했습니다.".to_string());
    }

    if let Some(whisper) = root.get("whisper").and_then(Value::as_table) {
        match whisper.get("model").map(|v| v.as_str().map(str::trim)) {
            None => {}
            Some(Some(id)) if is_safe_asset_id(id) => config.whisper.model = id.to_string(),
            Some(_) => notes.push(format!(
                "whisper.model 값이 올바른 모델 ID가 아니어서 기본값(\"{}\")으로 복구했습니다.",
                defaults.whisper.model
            )),
        }

        match whisper.get("language").map(|v| v.as_str().map(str::trim)) {
            None => {}
            Some(Some(code)) if WHISPER_LANGUAGES.contains(&code) => {
                config.whisper.language = code.to_string();
            }
            Some(_) => notes.push(format!(
                "whisper.language 값은 {} 중 하나여야 하므로 기본값(\"auto\")으로 복구했습니다.",
                WHISPER_LANGUAGES.join(", ")
            )),
        }

        match whisper.get("use_previous_context") {
            None => {}
            Some(Value::Boolean(v)) => config.whisper.use_previous_context = *v,
            Some(_) => notes.push(
                "whisper.use_previous_context 값이 true 또는 false가 아니어서 기본값(true)으로 복구했습니다."
                    .to_string(),
            ),
        }

        match whisper.get("logprob_threshold").map(|v| extract_number(Some(v))) {
            None => {}
            Some(Some(v))
                if (WHISPER_LOGPROB_THOLD_MIN..=WHISPER_LOGPROB_THOLD_MAX).contains(&v) =>
            {
                config.whisper.logprob_threshold = v;
            }
            Some(_) => notes.push(format!(
                "whisper.logprob_threshold 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                WHISPER_LOGPROB_THOLD_MIN,
                WHISPER_LOGPROB_THOLD_MAX,
                defaults.whisper.logprob_threshold
            )),
        }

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

        match extract_u32(whisper.get("best_of")) {
            Some(v) if (WHISPER_BEST_OF_MIN..=WHISPER_BEST_OF_MAX).contains(&v) => {
                config.whisper.best_of = v;
            }
            _ => notes.push(format!(
                "whisper.best_of 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                WHISPER_BEST_OF_MIN, WHISPER_BEST_OF_MAX, defaults.whisper.best_of
            )),
        }

        match extract_number(whisper.get("temperature")) {
            Some(v) if (WHISPER_TEMPERATURE_MIN..=WHISPER_TEMPERATURE_MAX).contains(&v) => {
                config.whisper.temperature = v;
            }
            _ => notes.push(format!(
                "whisper.temperature 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                WHISPER_TEMPERATURE_MIN, WHISPER_TEMPERATURE_MAX, defaults.whisper.temperature
            )),
        }

        match extract_number(whisper.get("no_speech_threshold")) {
            Some(v)
                if (WHISPER_NO_SPEECH_THOLD_MIN..=WHISPER_NO_SPEECH_THOLD_MAX).contains(&v) =>
            {
                config.whisper.no_speech_threshold = v;
            }
            _ => notes.push(format!(
                "whisper.no_speech_threshold 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                WHISPER_NO_SPEECH_THOLD_MIN,
                WHISPER_NO_SPEECH_THOLD_MAX,
                defaults.whisper.no_speech_threshold
            )),
        }

        match extract_number(whisper.get("entropy_threshold")) {
            Some(v) if (WHISPER_ENTROPY_THOLD_MIN..=WHISPER_ENTROPY_THOLD_MAX).contains(&v) => {
                config.whisper.entropy_threshold = v;
            }
            _ => notes.push(format!(
                "whisper.entropy_threshold 값이 허용 범위({}..={})를 벗어나 기본값({})으로 복구했습니다.",
                WHISPER_ENTROPY_THOLD_MIN,
                WHISPER_ENTROPY_THOLD_MAX,
                defaults.whisper.entropy_threshold
            )),
        }
    } else {
        notes.push("[whisper] 섹션이 누락되어 기본값으로 복구했습니다.".to_string());
    }

    // [translate], [export], [runtime] 섹션은 선택 항목으로 두어 기존 config.toml과 호환성을 유지한다.
    match root.get("translate").map(Value::as_table) {
        None => {}
        Some(None) => {
            notes.push("[translate] 섹션 형식이 올바르지 않아 기본값으로 복구했습니다.".to_string());
        }
        Some(Some(translate)) => {
            match translate.get("model").map(|v| v.as_str().map(str::trim)) {
                None => {}
                Some(Some(id)) if is_safe_asset_id(id) => config.translate.model = id.to_string(),
                Some(_) => notes.push(format!(
                    "translate.model 값이 올바른 모델 ID가 아니어서 기본값(\"{}\")으로 복구했습니다.",
                    defaults.translate.model
                )),
            }
            if let Some(value) = translate.get("target_language") {
                match value.as_str().and_then(|code| find_target_language(code.trim())) {
                    Some(lang) => config.translate.target_language = lang.code.to_string(),
                    None => notes.push(format!(
                        "translate.target_language 값은 {} 중 하나여야 하므로 기본값(\"{}\")으로 복구했습니다.",
                        TARGET_LANGUAGES.map(|lang| lang.code).join(", "),
                        defaults.translate.target_language
                    )),
                }
            }
            if let Some(value) = translate.get("style") {
                let name = value.as_str().map(str::trim);
                match TranslateStyle::ALL
                    .into_iter()
                    .find(|style| Some(style.as_str()) == name)
                {
                    Some(style) => config.translate.style = style,
                    None => notes.push(format!(
                        "translate.style 값은 {} 중 하나여야 하므로 기본값(\"{}\")으로 복구했습니다.",
                        TranslateStyle::ALL.map(TranslateStyle::as_str).join(", "),
                        defaults.translate.style.as_str()
                    )),
                }
            }
            if let Some(value) = translate.get("max_line_chars") {
                match extract_u32(Some(value)) {
                    Some(v)
                        if v == 0
                            || (TRANSLATE_MAX_LINE_CHARS_MIN..=TRANSLATE_MAX_LINE_CHARS_MAX)
                                .contains(&v) =>
                    {
                        config.translate.max_line_chars = v;
                    }
                    _ => notes.push(format!(
                        "translate.max_line_chars 값은 0(제한 없음) 또는 {}..={}이어야 하므로 기본값({})으로 복구했습니다.",
                        TRANSLATE_MAX_LINE_CHARS_MIN,
                        TRANSLATE_MAX_LINE_CHARS_MAX,
                        defaults.translate.max_line_chars
                    )),
                }
            }
        }
    }

    match root.get("export").map(Value::as_table) {
        None => {}
        Some(None) => {
            notes.push("[export] 섹션 형식이 올바르지 않아 기본값으로 복구했습니다.".to_string());
        }
        Some(Some(table)) => {
            let export = &mut config.export;
            read_export_field(table, "mode", &mut export.mode, |_| true, &mut notes);
            read_export_field(table, "codec", &mut export.codec, |_| true, &mut notes);
            read_export_field(table, "encoder", &mut export.encoder, |_| true, &mut notes);
            read_export_field(table, "rate_control", &mut export.rate_control, |_| true, &mut notes);
            read_export_field(
                table,
                "h264_quality",
                &mut export.h264_quality,
                |v| EXPORT_H264_QUALITY.contains(v),
                &mut notes,
            );
            read_export_field(
                table,
                "av1_quality",
                &mut export.av1_quality,
                |v| EXPORT_AV1_QUALITY.contains(v),
                &mut notes,
            );
            read_export_field(
                table,
                "bitrate_mbps",
                &mut export.bitrate_mbps,
                |v| EXPORT_BITRATE_MBPS.contains(v),
                &mut notes,
            );
            read_export_field(
                table,
                "file_name_pattern",
                &mut export.file_name_pattern,
                |v: &String| !v.trim().is_empty(),
                &mut notes,
            );
        }
    }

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
            if let Some(backend_val) = runtime.get("backend") {
                match backend_val.as_str().map(str::trim) {
                    Some("" | "auto") => config.runtime.backend = None,
                    Some(value) if BackendKind::parse(value).is_some() => {
                        config.runtime.backend = BackendKind::parse(value);
                    }
                    _ => notes.push(
                        "runtime.backend 값은 auto, cuda, vulkan, rocm, cpu 중 하나여야 하므로 auto로 복구했습니다."
                            .to_string(),
                    ),
                }
            }
            if let Some(gpu_val) = runtime.get("gpu") {
                match gpu_val.as_str().map(str::trim) {
                    Some("") => config.runtime.gpu = None,
                    Some(name) => config.runtime.gpu = Some(name.to_string()),
                    None => notes.push(
                        "runtime.gpu 값이 문자열이 아니어서 자동 선택으로 복구했습니다."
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

fn read_export_field<T: DeserializeOwned>(
    table: &toml::map::Map<String, Value>,
    key: &str,
    slot: &mut T,
    is_valid: impl Fn(&T) -> bool,
    notes: &mut Vec<String>,
) {
    let Some(value) = table.get(key) else {
        return;
    };
    match value.clone().try_into::<T>() {
        Ok(parsed) if is_valid(&parsed) => *slot = parsed,
        _ => notes.push(format!(
            "export.{key} 값({value})을 사용할 수 없어 기본값으로 복구했습니다."
        )),
    }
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

/// 설정 화면에서 바꾼 값을 저장한다. 텍스트 편집기로 바꾼 다른 값을 덮어쓰지 않도록 저장 직전에 다시 읽는다.
pub fn update_config(
    path: &Path,
    change: impl FnOnce(&mut AppConfig),
) -> Result<ConfigLoadResult, ConfigError> {
    let mut loaded = load_or_init_config(path)?;
    change(&mut loaded.config);
    save_loaded_config(path, loaded)
}

/// 설정 화면에서 바꾼 VAD·Whisper 항목만 저장한다. 나머지 항목은 파일의 현재 값을 유지한다.
pub fn update_stt_config(
    path: &Path,
    vad: Map<String, serde_json::Value>,
    whisper: Map<String, serde_json::Value>,
) -> Result<ConfigLoadResult, ConfigError> {
    let mut loaded = load_or_init_config(path)?;
    loaded.config.vad = merge_changes(&loaded.config.vad, vad)?;
    loaded.config.whisper = merge_changes(&loaded.config.whisper, whisper)?;
    save_loaded_config(path, loaded)
}

/// 번역 탭에서 바꾼 항목만 저장한다.
pub fn update_translate_config(
    path: &Path,
    translate: Map<String, serde_json::Value>,
) -> Result<ConfigLoadResult, ConfigError> {
    let mut loaded = load_or_init_config(path)?;
    loaded.config.translate = merge_changes(&loaded.config.translate, translate)?;
    save_loaded_config(path, loaded)
}

/// 영상 저장 설정 창에서 정한 항목을 저장한다.
pub fn update_export_config(
    path: &Path,
    export: Map<String, serde_json::Value>,
) -> Result<ConfigLoadResult, ConfigError> {
    let mut loaded = load_or_init_config(path)?;
    loaded.config.export = merge_changes(&loaded.config.export, export)?;
    save_loaded_config(path, loaded)
}

fn merge_changes<T: Serialize + DeserializeOwned>(
    current: &T,
    changes: Map<String, serde_json::Value>,
) -> Result<T, ConfigError> {
    serde_json::to_value(current)
        .and_then(serde_json::from_value::<Map<String, serde_json::Value>>)
        .and_then(|mut merged| {
            merged.extend(changes);
            serde_json::from_value(merged.into())
        })
        .map_err(|err| ConfigError::Invalid(err.to_string()))
}

fn save_loaded_config(
    path: &Path,
    loaded: ConfigLoadResult,
) -> Result<ConfigLoadResult, ConfigError> {
    // 파일에서 읽을 때와 같은 기준으로 검사해, 저장한 값이 다음 실행에서 되돌아가지 않게 한다.
    let rendered = render_config_toml(&loaded.config);
    let problems = match toml::from_str::<Value>(&rendered) {
        Ok(Value::Table(root)) => parse_and_validate(&root).1,
        _ => vec!["설정 파일로 저장할 수 없는 값이 있습니다.".to_string()],
    };
    if !problems.is_empty() {
        return Err(ConfigError::Invalid(problems.join(" ")));
    }
    write_config_file(path, &loaded.config)?;
    Ok(loaded)
}

fn write_config_file(path: &Path, config: &AppConfig) -> Result<(), ConfigError> {
    let rendered = render_config_toml(config);
    write_atomic(path, rendered.as_bytes()).map_err(|source| ConfigError::Write {
        path: path.to_path_buf(),
        source,
    })
}

fn toml_value(value: &impl Serialize) -> String {
    Value::try_from(value).map_or_else(|_| "\"\"".to_string(), |v| v.to_string())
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
# 앱을 시작할 때 새 버전 확인 여부 (false면 설정 화면에서 직접 확인할 때만 조회)
check_updates_on_startup = {check_updates_on_startup}

[media]
# FFmpeg / FFprobe 디렉터리 경로 (비어 있으면 runtimes/ffmpeg 또는 시스템 PATH 자동 탐색)
ffmpeg_dir = "{ffmpeg_dir}"

[vad]
# VAD 사용 여부 (false면 전체 음성을 그대로 인식)
enabled = {vad_enabled}
# Silero VAD 발화 판정 임계값 (0.05 ~ 0.95)
threshold = {threshold}
# 최소 발화 길이 (밀리초, 50 ~ 5000)
min_speech_ms = {min_speech_ms}
# 발화 구간 분리 최소 무음 길이 (밀리초, 50 ~ 10000)
min_silence_ms = {min_silence_ms}
# 발화 전후 패딩 (밀리초, 0 ~ 2000)
speech_pad_ms = {speech_pad_ms}
# 단일 발화 청크 최대 길이 (초, 5.0 ~ 120.0)
max_speech_s = {max_speech_s}

[whisper]
# 사용할 Whisper 모델 ID (설정 화면에서 선택 가능)
model = "{model}"
# 원본 언어: "auto"(자동 인식) | {languages}
language = "{language}"
# 추론 스레드 수 (0 = 자동, 0 ~ 128)
threads = {threads}
# 빔 탐색 크기 (1 ~ 16)
beam_size = {beam_size}
# 샘플링 후보 수 (1 ~ 16)
best_of = {best_of}
# 디코딩 온도 (0.0 ~ 1.0)
temperature = {temperature}
# 무음 판정 임계값 (0.0 ~ 1.0)
no_speech_threshold = {no_speech_threshold}
# 반복 환각 억제 엔트로피 임계값 (0.0 ~ 10.0)
entropy_threshold = {entropy_threshold}
# 평균 로그 확률 임계값 (-10.0 ~ 0.0)
logprob_threshold = {logprob_threshold}
# 이전 문맥 사용 여부 (false면 구간마다 독립적으로 인식)
use_previous_context = {use_previous_context}

[translate]
# 사용할 번역 모델 ID (번역 탭에서 선택 가능)
model = "{translate_model}"
# 번역 대상 언어: {target_languages}
target_language = "{target_language}"
# 번역 스타일: {styles}
style = "{style}"
# 한 줄 권장 최대 글자 수 (0 = 제한 없음, 10 ~ 60)
max_line_chars = {max_line_chars}

[export]
# 영상 저장 방식: "lossless"(무손실) | "reencode_mkv"(정밀 재인코딩)
mode = {export_mode}
# 재인코딩 비디오 코덱: "h264" | "av1"
codec = {export_codec}
# 재인코딩 인코더: "software" | "nvenc"(NVIDIA) | "amf"(AMD) | "qsv"(Intel)
encoder = {export_encoder}
# 품질 지정 방식: "quality"(품질값) | "bitrate"(평균 비트레이트)
rate_control = {export_rate_control}
# H.264 품질값 (16 ~ 30, 낮을수록 고화질)
h264_quality = {h264_quality}
# AV1 품질값 (22 ~ 50, 낮을수록 고화질)
av1_quality = {av1_quality}
# 평균 비트레이트 (Mbps, 1 ~ 100)
bitrate_mbps = {bitrate_mbps}
# 개별 컷 파일명 패턴 (확장자 제외). 변수: {{원본명}}, {{순번}}, {{시작}}, {{종료}}
file_name_pattern = {file_name_pattern}

[runtime]
# 원격 자산 카탈로그(manifest.json) URL 오버라이드 (비워두면 내장 카탈로그 사용)
manifest_url = "{manifest_url}"
# AI 추론 백엔드: "auto" | "cuda" | "vulkan" | "rocm" | "cpu"
backend = "{backend}"
# 사용할 GPU 이름 (비워두면 자동 선택, 설정 화면에 표시되는 이름과 같아야 함)
gpu = "{gpu}"
"#,
        schema_version = config.schema_version,
        default_workspace = config.general.default_workspace.as_str(),
        check_updates_on_startup = config.general.check_updates_on_startup,
        ffmpeg_dir = escaped_ffmpeg_dir,
        vad_enabled = config.vad.enabled,
        threshold = config.vad.threshold,
        min_speech_ms = config.vad.min_speech_ms,
        min_silence_ms = config.vad.min_silence_ms,
        speech_pad_ms = config.vad.speech_pad_ms,
        max_speech_s = config.vad.max_speech_s,
        model = config.whisper.model,
        languages = WHISPER_LANGUAGES[1..].join(" | "),
        language = config.whisper.language,
        threads = config.whisper.threads,
        beam_size = config.whisper.beam_size,
        best_of = config.whisper.best_of,
        temperature = config.whisper.temperature,
        no_speech_threshold = config.whisper.no_speech_threshold,
        entropy_threshold = config.whisper.entropy_threshold,
        logprob_threshold = config.whisper.logprob_threshold,
        use_previous_context = config.whisper.use_previous_context,
        translate_model = config.translate.model,
        target_languages = TARGET_LANGUAGES.map(|lang| lang.code).join(" | "),
        target_language = config.translate.target_language,
        styles = TranslateStyle::ALL.map(TranslateStyle::as_str).join(" | "),
        style = config.translate.style.as_str(),
        max_line_chars = config.translate.max_line_chars,
        export_mode = toml_value(&config.export.mode),
        export_codec = toml_value(&config.export.codec),
        export_encoder = toml_value(&config.export.encoder),
        export_rate_control = toml_value(&config.export.rate_control),
        h264_quality = config.export.h264_quality,
        av1_quality = config.export.av1_quality,
        bitrate_mbps = config.export.bitrate_mbps,
        file_name_pattern = toml_value(&config.export.file_name_pattern),
        manifest_url = config
            .runtime
            .manifest_url
            .as_deref()
            .unwrap_or("")
            .replace('\\', "\\\\")
            .replace('"', "\\\""),
        backend = config.runtime.backend.map_or("auto", |b| b.as_str()),
        gpu = config
            .runtime
            .gpu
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
min_speech_ms = 300
min_silence_ms = 800
speech_pad_ms = 150
max_speech_s = 25.0

[whisper]
threads = 4
beam_size = 3
best_of = 4
temperature = 0.2
no_speech_threshold = 0.55
entropy_threshold = 2.8
"#,
        )
        .expect("write custom config");

        let result = load_or_init_config(&path).expect("load custom config");
        assert!(!result.recovered);
        assert!(result.recovery_notes.is_empty());
        assert_eq!(result.config.general.default_workspace, WorkspaceId::Stt);
        assert_eq!(result.config.vad.threshold, 0.65);
        assert_eq!(result.config.vad.min_speech_ms, 300);
        assert_eq!(result.config.vad.min_silence_ms, 800);
        assert_eq!(result.config.vad.speech_pad_ms, 150);
        assert_eq!(result.config.vad.max_speech_s, 25.0);
        assert_eq!(result.config.whisper.threads, 4);
        assert_eq!(result.config.whisper.beam_size, 3);
        assert_eq!(result.config.whisper.best_of, 4);
        assert_eq!(result.config.whisper.temperature, 0.2);
        assert_eq!(result.config.whisper.no_speech_threshold, 0.55);
        assert_eq!(result.config.whisper.entropy_threshold, 2.8);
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
    fn recovers_config_saved_in_a_non_utf8_encoding() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join("config.toml");
        // 메모장에서 ANSI(CP949)로 저장한 "# 설정"
        let ansi = b"# \xBC\xB3\xC1\xA4\nschema_version = 1\n";
        fs::write(&path, ansi).expect("write ANSI config");

        let result = load_or_init_config(&path).expect("recover ANSI config");
        assert!(result.recovered);
        assert_eq!(result.config, AppConfig::default());
        let backup = result.backup_path.expect("backup path");
        assert_eq!(fs::read(backup).expect("read backup"), ansi);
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
min_speech_ms = 300
min_silence_ms = 750
speech_pad_ms = 100
max_speech_s = 20.0

[whisper]
threads = -2
beam_size = 8
best_of = 3
temperature = 0.1
no_speech_threshold = 0.7
entropy_threshold = 2.6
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
        assert_eq!(result.config.vad.min_speech_ms, 300);
        assert_eq!(result.config.vad.min_silence_ms, 750);
        assert_eq!(result.config.whisper.threads, WhisperConfig::default().threads);
        assert_eq!(result.config.whisper.beam_size, 8);
        assert_eq!(result.config.whisper.best_of, 3);

        let reloaded = load_or_init_config(&path).expect("reload repaired");
        assert!(!reloaded.recovered);
        assert_eq!(reloaded.config, result.config);
    }

    #[test]
    fn saved_settings_survive_reloading_and_text_editing() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join("config.toml");

        let saved = update_config(&path, |config| {
            config.general.check_updates_on_startup = false;
            config.runtime.backend = Some(BackendKind::Vulkan);
            config.runtime.gpu = Some(r#"GPU "A" \ B"#.to_string());
            config.vad.enabled = false;
            config.whisper.model = "whisper-base-q8_0".to_string();
            config.whisper.language = "ko".to_string();
            config.whisper.logprob_threshold = -0.5;
            config.whisper.use_previous_context = false;
            config.translate = TranslateConfig {
                model: "llm-qwen3.5-4b-q4_k_m".to_string(),
                target_language: "zh-Hant".to_string(),
                style: TranslateStyle::Literal,
                max_line_chars: 42,
            };
            config.export = ExportConfig {
                mode: EncodingMode::ReencodeMkv,
                codec: VideoCodec::Av1,
                encoder: VideoEncoder::Nvenc,
                rate_control: RateControl::Bitrate,
                h264_quality: 16,
                av1_quality: 50,
                bitrate_mbps: 100,
                file_name_pattern: r#"{시작}_"따옴표"\{원본명}"#.to_string(),
            };
        })
        .expect("save config");
        let loaded = load_or_init_config(&path).expect("reload config");
        assert!(!loaded.recovered);
        assert_eq!(loaded.config, saved.config);

        // 텍스트 편집기로 바꾼 값은 설정 화면에서 다른 항목을 저장해도 유지된다.
        let raw = fs::read_to_string(&path).expect("read config");
        fs::write(&path, raw.replace("beam_size = 5", "beam_size = 3")).expect("edit config");
        let updated = update_config(&path, |config| config.vad.threshold = 0.7).expect("update");
        assert_eq!(updated.config.whisper.beam_size, 3);
        assert_eq!(updated.config.whisper.model, "whisper-base-q8_0");

        // 설정 화면은 바꾼 항목만 보내므로, 화면에 표시된 이전 값이 파일의 값을 덮어쓰지 않는다.
        let raw = fs::read_to_string(&path).expect("read config");
        fs::write(&path, raw.replace("threshold = 0.7", "threshold = 0.6")).expect("edit config");
        let changes = |value: serde_json::Value| value.as_object().expect("object").clone();
        let updated = update_stt_config(
            &path,
            Map::new(),
            changes(serde_json::json!({ "language": "ja" })),
        )
        .expect("update stt");
        assert_eq!(updated.config.vad.threshold, 0.6);
        assert_eq!(updated.config.whisper.beam_size, 3);
        assert_eq!(updated.config.whisper.language, "ja");
        assert_eq!(
            load_or_init_config(&path).expect("reload config").config,
            updated.config
        );

        let updated = update_translate_config(
            &path,
            changes(serde_json::json!({ "style": "formal" })),
        )
        .expect("update translate");
        assert_eq!(updated.config.translate.style, TranslateStyle::Formal);
        assert_eq!(updated.config.translate.target_language, "zh-Hant");
        assert_eq!(updated.config.whisper.language, "ja");

        let updated = update_export_config(
            &path,
            changes(serde_json::json!({ "codec": "h264", "h264Quality": 30 })),
        )
        .expect("update export");
        assert_eq!(updated.config.export.codec, VideoCodec::H264);
        assert_eq!(updated.config.export.h264_quality, 30);
        assert_eq!(updated.config.export.encoder, VideoEncoder::Nvenc);

        // 허용 범위를 벗어난 값은 저장하지 않는다.
        let before = fs::read(&path).expect("read config");
        for vad in [
            serde_json::json!({ "threshold": 2 }),
            serde_json::json!({ "threshold": null }),
        ] {
            assert!(matches!(
                update_stt_config(&path, changes(vad), Map::new()),
                Err(ConfigError::Invalid(_))
            ));
        }
        for change in [
            (|config: &mut AppConfig| config.whisper.beam_size = 99) as fn(&mut AppConfig),
            |config| config.whisper.logprob_threshold = 0.1,
            |config| config.whisper.language = "xx".to_string(),
            |config| config.whisper.model = "../model".to_string(),
            |config| config.translate.target_language = "xx".to_string(),
            |config| config.translate.max_line_chars = 5,
            |config| config.export.h264_quality = 15,
            |config| config.export.av1_quality = 51,
            |config| config.export.bitrate_mbps = 0,
            |config| config.export.file_name_pattern = " ".to_string(),
        ] {
            assert!(matches!(
                update_config(&path, change),
                Err(ConfigError::Invalid(_))
            ));
        }
        assert_eq!(fs::read(&path).expect("read config"), before);
    }

    #[test]
    fn config_from_v1_1_0_loads_without_recovery() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join("config.toml");
        fs::write(&path, include_str!("../tests/fixtures/config-v1.1.0.toml"))
            .expect("write config");

        let loaded = load_or_init_config(&path).expect("load previous config");
        assert!(!loaded.recovered, "{:?}", loaded.recovery_notes);
        assert_eq!(loaded.config, AppConfig::default());

        for (invalid, expected_note) in [
            ("[vad]\nenabled = 1", "vad.enabled"),
            ("[whisper]\nmodel = \"a/b\"", "whisper.model"),
            ("[whisper]\nlanguage = \"한국어\"", "whisper.language"),
            (
                "[whisper]\nlogprob_threshold = 3",
                "whisper.logprob_threshold",
            ),
            (
                "[whisper]\nuse_previous_context = \"no\"",
                "whisper.use_previous_context",
            ),
            ("[runtime]\nbackend = \"metal\"", "runtime.backend"),
            ("[translate]\nmodel = \"a/b\"\n[runtime]", "translate.model"),
            ("[translate]\ntarget_language = \"zh\"\n[runtime]", "translate.target_language"),
            ("[translate]\nstyle = \"casual\"\n[runtime]", "translate.style"),
            ("[translate]\nmax_line_chars = 61\n[runtime]", "translate.max_line_chars"),
            ("[export]\ncodec = \"h265\"\n[runtime]", "export.codec"),
            ("[export]\nencoder = \"vaapi\"\n[runtime]", "export.encoder"),
            ("[export]\nh264_quality = 31\n[runtime]", "export.h264_quality"),
            ("[export]\nfile_name_pattern = 1\n[runtime]", "export.file_name_pattern"),
        ] {
            let section = if invalid.ends_with("[runtime]") {
                "[runtime]"
            } else {
                invalid.lines().next().expect("section")
            };
            let raw = include_str!("../tests/fixtures/config-v1.1.0.toml")
                .replace("\r\n", "\n")
                .replacen(section, invalid, 1);
            fs::write(&path, raw).expect("write invalid config");
            let loaded = load_or_init_config(&path).expect("recover invalid value");
            assert_eq!(
                loaded.recovery_notes.len(),
                1,
                "{:?}",
                loaded.recovery_notes
            );
            assert!(loaded.recovery_notes[0].contains(expected_note));
            assert_eq!(loaded.config, AppConfig::default());
        }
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
min_speech_ms = 250
min_silence_ms = 500
speech_pad_ms = 200
max_speech_s = 30.0

[whisper]
threads = 0
beam_size = 5
best_of = 5
temperature = 0.0
no_speech_threshold = 0.6
entropy_threshold = 2.4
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
min_speech_ms = 250
min_silence_ms = 500
speech_pad_ms = 200
max_speech_s = 30.0

[whisper]
threads = 0
beam_size = 5
best_of = 5
temperature = 0.0
no_speech_threshold = 0.6
entropy_threshold = 2.4
"#,
        )
        .expect("write invalid media config");

        let repaired = load_or_init_config(&path).expect("recover invalid media config");
        assert!(repaired.recovered);
        assert_eq!(repaired.config.media.ffmpeg_dir, "");
    }
}
