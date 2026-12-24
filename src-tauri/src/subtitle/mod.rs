pub mod srt;

use crate::paths::write_atomic;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const DEFAULT_SUBTITLE_FORMAT: SubtitleFormat = SubtitleFormat::Srt;
pub const DEFAULT_SUBTITLE_ENCODING: &str = "utf-8";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubtitleFormat {
    Srt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleSegment {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleDocument {
    pub format: SubtitleFormat,
    pub segments: Vec<SubtitleSegment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleExportResult {
    pub path: String,
    pub format: SubtitleFormat,
    pub encoding: String,
    pub segment_count: usize,
}

#[derive(Debug, Error)]
pub enum SubtitleError {
    #[error("자막 파일을 찾을 수 없습니다: {0}")]
    FileNotFound(String),
    #[error("지원하지 않는 자막 파일 형식입니다(SRT .srt만 지원): {0}")]
    UnsupportedFormat(String),
    #[error("자막 파일은 UTF-8 인코딩이어야 합니다: {0}")]
    InvalidUtf8(String),
    #[error("SRT 파싱 오류 (줄 {line}): {message}")]
    ParseError { line: usize, message: String },
    #[error("유효한 자막 세그먼트가 없습니다.")]
    EmptySubtitles,
    #[error("잘못된 자막 데이터 (세그먼트 #{index}): {message}")]
    ValidationError { index: usize, message: String },
    #[error("자막 파일 입출력 오류 ({path}): {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

pub fn ensure_srt_extension_for_import(path: &Path) -> Result<(), SubtitleError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    if ext.as_deref() != Some("srt") {
        return Err(SubtitleError::UnsupportedFormat(
            path.to_string_lossy().into_owned(),
        ));
    }
    Ok(())
}

pub fn normalize_srt_export_path(path: &Path) -> PathBuf {
    let is_srt = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("srt"))
        .unwrap_or(false);
    if is_srt {
        path.to_path_buf()
    } else {
        let mut os = path.as_os_str().to_os_string();
        os.push(".srt");
        PathBuf::from(os)
    }
}

pub fn import_srt_file(path: &Path) -> Result<SubtitleDocument, SubtitleError> {
    if !path.is_file() {
        return Err(SubtitleError::FileNotFound(
            path.to_string_lossy().into_owned(),
        ));
    }
    ensure_srt_extension_for_import(path)?;

    let bytes = fs::read(path).map_err(|source| SubtitleError::Io {
        path: path.to_string_lossy().into_owned(),
        source,
    })?;
    let content = String::from_utf8(bytes)
        .map_err(|_| SubtitleError::InvalidUtf8(path.to_string_lossy().into_owned()))?;

    let segments = srt::parse_srt(&content)?;
    Ok(SubtitleDocument {
        format: DEFAULT_SUBTITLE_FORMAT,
        segments,
        source_path: Some(path.to_string_lossy().into_owned()),
    })
}

pub fn export_srt_file(
    path: &Path,
    segments: &[SubtitleSegment],
) -> Result<SubtitleExportResult, SubtitleError> {
    let final_path = normalize_srt_export_path(path);
    let serialized = srt::serialize_srt(segments)?;

    if let Some(parent) = final_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|source| SubtitleError::Io {
                path: parent.to_string_lossy().into_owned(),
                source,
            })?;
        }
    }

    write_atomic(&final_path, serialized.as_bytes()).map_err(|source| SubtitleError::Io {
        path: final_path.to_string_lossy().into_owned(),
        source,
    })?;

    Ok(SubtitleExportResult {
        path: final_path.to_string_lossy().into_owned(),
        format: DEFAULT_SUBTITLE_FORMAT,
        encoding: DEFAULT_SUBTITLE_ENCODING.to_string(),
        segment_count: segments.len(),
    })
}
