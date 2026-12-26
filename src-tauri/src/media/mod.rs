pub mod downloader;
pub mod export;
pub mod ffprobe;
pub mod protocol;
pub mod proxy;
pub mod strip;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::UNIX_EPOCH;
use thiserror::Error;
use uuid::Uuid;

pub const FFMPEG_DIR_ENV: &str = "VIDEOTOOL_FFMPEG_DIR";

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("FFmpeg/FFprobe 실행 파일을 찾을 수 없습니다. config.toml의 [media].ffmpeg_dir, runtimes/ffmpeg 디렉터리 또는 시스템 PATH에 배치해 주세요.")]
    FfmpegNotFound,
    #[error("파일을 찾을 수 없거나 일반 파일이 아닙니다: {0}")]
    FileNotFound(String),
    #[error("파일 메타데이터를 읽지 못했습니다 ({path}): {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("FFprobe 실행 실패: {0}")]
    FfprobeExec(String),
    #[error("FFprobe 출력 파싱 실패: {0}")]
    FfprobeParse(String),
    #[error("영상 스트림을 찾을 수 없는 파일입니다: {0}")]
    NoVideoStream(String),
    #[error("등록되지 않은 미디어 항목입니다: {0}")]
    MediaNotFound(String),
    #[error("저장 요청이 올바르지 않습니다: {0}")]
    InvalidExportInput(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStreamInfo {
    pub index: usize,
    pub codec: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStrategy {
    Direct,
    NeedsProxy,
    ProxyReady,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyPlan {
    None,
    RemuxOnly,
    RemuxAudioAac,
    TranscodeH264,
}

impl ProxyPlan {
    pub fn cache_tag(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::RemuxOnly => "remux",
            Self::RemuxAudioAac => "remux_aac",
            Self::TranscodeH264 => "h264_720p",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaMetadata {
    pub id: String,
    pub path: String,
    pub file_name: String,
    pub file_size_bytes: u64,
    pub container_format: String,
    pub duration_sec: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub fps_rational: String,
    pub video_codec: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixel_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate_bps: Option<u64>,
    pub has_audio: bool,
    pub audio_streams: Vec<AudioStreamInfo>,
    pub keyframe_timestamps_sec: Vec<f64>,
    pub keyframes_loaded: bool,
    pub playback_strategy: PlaybackStrategy,
    pub proxy_plan: ProxyPlan,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playback_notice: Option<String>,
    pub stream_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegTools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

#[derive(Debug, Clone)]
pub struct RegisteredMedia {
    pub source_path: PathBuf,
    pub modified_epoch_ms: u128,
    pub proxy_path: Option<PathBuf>,
    pub thumbnails_path: Option<PathBuf>,
    pub metadata: MediaMetadata,
}

#[derive(Clone, Default)]
pub struct MediaRegistry {
    inner: Arc<RwLock<HashMap<String, RegisteredMedia>>>,
}

impl MediaRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_or_update(
        &self,
        source_path: PathBuf,
        modified_epoch_ms: u128,
        mut metadata: MediaMetadata,
    ) -> MediaMetadata {
        let mut guard = self.inner.write().expect("media registry poisoned");

        // 동일 원본 경로가 이미 등록되어 있으면 기존 ID와 유효한 프록시 상태를 재사용한다.
        if let Some(existing_id) = guard
            .iter()
            .find(|(_, entry)| entry.source_path == source_path)
            .map(|(id, _)| id.clone())
        {
            if let Some(existing) = guard.get_mut(&existing_id) {
                metadata.id = existing_id.clone();
                let proxy_valid = existing.modified_epoch_ms == modified_epoch_ms
                    && existing
                        .proxy_path
                        .as_ref()
                        .is_some_and(|path| path.is_file());

                if proxy_valid {
                    metadata.playback_strategy = PlaybackStrategy::ProxyReady;
                    metadata.proxy_plan = existing.metadata.proxy_plan;
                    metadata.stream_key = existing.metadata.stream_key.clone();
                    metadata.playback_notice = existing.metadata.playback_notice.clone();
                } else {
                    existing.proxy_path = None;
                    metadata.stream_key = existing_id.clone();
                }

                if existing.modified_epoch_ms == modified_epoch_ms
                    && existing.metadata.keyframes_loaded
                {
                    metadata.keyframe_timestamps_sec =
                        existing.metadata.keyframe_timestamps_sec.clone();
                    metadata.keyframes_loaded = true;
                }

                existing.modified_epoch_ms = modified_epoch_ms;
                existing.metadata = metadata.clone();
                return metadata;
            }
        }

        let id = Uuid::new_v4().to_string();
        metadata.id = id.clone();
        metadata.stream_key = id.clone();
        guard.insert(
            id,
            RegisteredMedia {
                source_path,
                modified_epoch_ms,
                proxy_path: None,
                thumbnails_path: None,
                metadata: metadata.clone(),
            },
        );
        metadata
    }

    pub fn get(&self, id: &str) -> Option<RegisteredMedia> {
        self.inner
            .read()
            .expect("media registry poisoned")
            .get(id)
            .cloned()
    }

    pub fn list(&self) -> Vec<MediaMetadata> {
        self.inner
            .read()
            .expect("media registry poisoned")
            .values()
            .map(|entry| entry.metadata.clone())
            .collect()
    }

    pub fn remove(&self, id: &str) -> bool {
        self.inner
            .write()
            .expect("media registry poisoned")
            .remove(id)
            .is_some()
    }

    pub fn set_keyframes(&self, id: &str, keyframes: Vec<f64>) -> Option<MediaMetadata> {
        let mut guard = self.inner.write().expect("media registry poisoned");
        let entry = guard.get_mut(id)?;
        entry.metadata.keyframe_timestamps_sec = keyframes;
        entry.metadata.keyframes_loaded = true;
        Some(entry.metadata.clone())
    }

    pub fn set_proxy(
        &self,
        id: &str,
        proxy_path: PathBuf,
        plan: ProxyPlan,
        notice: String,
    ) -> Option<MediaMetadata> {
        let mut guard = self.inner.write().expect("media registry poisoned");
        let entry = guard.get_mut(id)?;
        entry.proxy_path = Some(proxy_path);
        entry.metadata.playback_strategy = PlaybackStrategy::ProxyReady;
        entry.metadata.proxy_plan = plan;
        entry.metadata.playback_notice = Some(notice);
        // WebView가 이전 변환 파일의 캐시를 재생하지 않도록 변환 방식마다 주소를 다르게 한다.
        entry.metadata.stream_key = format!("proxy-{}-{id}", plan.cache_tag());
        Some(entry.metadata.clone())
    }

    pub fn set_thumbnails(&self, id: &str, thumbnails_path: PathBuf) {
        let mut guard = self.inner.write().expect("media registry poisoned");
        if let Some(entry) = guard.get_mut(id) {
            entry.thumbnails_path = Some(thumbnails_path);
        }
    }

    pub fn resolve_stream_path(&self, stream_key: &str) -> Option<PathBuf> {
        let guard = self.inner.read().expect("media registry poisoned");
        if let Some(key) = stream_key.strip_prefix("proxy-") {
            let (_, id) = key.split_once('-')?;
            guard.get(id).and_then(|entry| entry.proxy_path.clone())
        } else if let Some(id) = stream_key.strip_prefix("thumbs-") {
            guard.get(id).and_then(|entry| entry.thumbnails_path.clone())
        } else {
            guard
                .get(stream_key)
                .map(|entry| entry.source_path.clone())
        }
    }
}

pub fn file_modified_epoch_ms(metadata: &std::fs::Metadata) -> u128 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

pub fn resolve_ffmpeg_tools(
    runtimes_dir: &Path,
    configured_dir: Option<&str>,
) -> Result<FfmpegTools, MediaError> {
    let mut candidate_dirs: Vec<PathBuf> = Vec::new();

    if let Ok(env_dir) = env::var(FFMPEG_DIR_ENV) {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            candidate_dirs.push(PathBuf::from(trimmed));
        }
    }

    if let Some(dir) = configured_dir {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            candidate_dirs.push(PathBuf::from(trimmed));
        }
    }

    candidate_dirs.push(runtimes_dir.join("ffmpeg"));

    if let Some(path_os) = env::var_os("PATH") {
        candidate_dirs.extend(env::split_paths(&path_os));
    }

    resolve_ffmpeg_tools_in_dirs(&candidate_dirs)
}

pub fn resolve_ffmpeg_tools_in_dirs(dirs: &[PathBuf]) -> Result<FfmpegTools, MediaError> {
    let (ffmpeg_name, ffprobe_name) = binary_names();

    let mut found_ffmpeg: Option<PathBuf> = None;
    let mut found_ffprobe: Option<PathBuf> = None;

    for dir in dirs {
        let ff_candidate = dir.join(ffmpeg_name);
        let fp_candidate = dir.join(ffprobe_name);

        if ff_candidate.is_file() && fp_candidate.is_file() {
            return Ok(FfmpegTools {
                ffmpeg: ff_candidate,
                ffprobe: fp_candidate,
            });
        }

        if found_ffmpeg.is_none() && ff_candidate.is_file() {
            found_ffmpeg = Some(ff_candidate);
        }
        if found_ffprobe.is_none() && fp_candidate.is_file() {
            found_ffprobe = Some(fp_candidate);
        }
    }

    match (found_ffmpeg, found_ffprobe) {
        (Some(ffmpeg), Some(ffprobe)) => Ok(FfmpegTools { ffmpeg, ffprobe }),
        _ => Err(MediaError::FfmpegNotFound),
    }
}

pub(crate) fn binary_names() -> (&'static str, &'static str) {
    #[cfg(windows)]
    {
        ("ffmpeg.exe", "ffprobe.exe")
    }
    #[cfg(not(windows))]
    {
        ("ffmpeg", "ffprobe")
    }
}

#[cfg(windows)]
pub(crate) fn hide_console_window(command: &mut tokio::process::Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn hide_console_window(_command: &mut tokio::process::Command) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn resolves_ffmpeg_and_ffprobe_in_priority_order() {
        let temp = TempDir::new().expect("temp dir");
        let high = temp.path().join("high");
        let low = temp.path().join("low");
        fs::create_dir_all(&high).expect("high dir");
        fs::create_dir_all(&low).expect("low dir");

        let (ff, fp) = binary_names();
        fs::write(high.join(ff), b"high-ff").expect("write high ff");
        fs::write(high.join(fp), b"high-fp").expect("write high fp");
        fs::write(low.join(ff), b"low-ff").expect("write low ff");
        fs::write(low.join(fp), b"low-fp").expect("write low fp");

        let resolved =
            resolve_ffmpeg_tools_in_dirs(&[high.clone(), low]).expect("resolve ffmpeg tools");
        assert_eq!(resolved.ffmpeg, high.join(ff));
        assert_eq!(resolved.ffprobe, high.join(fp));
    }

    #[test]
    fn registry_deduplicates_same_path_and_switches_stream_key_on_proxy() {
        let temp = TempDir::new().expect("temp dir");
        let source = temp.path().join("clip.mkv");
        let proxy = temp.path().join("proxy.mp4");
        fs::write(&source, b"source").expect("write source");
        fs::write(&proxy, b"proxy").expect("write proxy");

        let registry = MediaRegistry::new();
        let meta = MediaMetadata {
            id: String::new(),
            path: source.to_string_lossy().into_owned(),
            file_name: "clip.mkv".to_string(),
            file_size_bytes: 6,
            container_format: "matroska,webm".to_string(),
            duration_sec: 10.0,
            width: 1920,
            height: 1080,
            fps: 30.0,
            fps_rational: "30/1".to_string(),
            video_codec: "hevc".to_string(),
            pixel_format: Some("yuv420p".to_string()),
            bitrate_bps: None,
            has_audio: false,
            audio_streams: Vec::new(),
            keyframe_timestamps_sec: Vec::new(),
            keyframes_loaded: false,
            playback_strategy: PlaybackStrategy::NeedsProxy,
            proxy_plan: ProxyPlan::TranscodeH264,
            playback_notice: None,
            stream_key: String::new(),
        };

        let first = registry.register_or_update(source.clone(), 1234, meta.clone());
        assert_eq!(
            registry.resolve_stream_path(&first.stream_key),
            Some(source.clone())
        );

        let set_proxy = |plan| {
            registry
                .set_proxy(&first.id, proxy.clone(), plan, "프록시 재생 중".to_string())
                .expect("set proxy")
        };
        let remuxed = set_proxy(ProxyPlan::RemuxOnly);
        let updated = set_proxy(ProxyPlan::TranscodeH264);
        assert_ne!(updated.stream_key, remuxed.stream_key);
        assert_eq!(updated.playback_strategy, PlaybackStrategy::ProxyReady);
        assert_eq!(
            registry.resolve_stream_path(&updated.stream_key),
            Some(proxy.clone())
        );

        let meta = MediaMetadata {
            proxy_plan: ProxyPlan::RemuxOnly,
            ..meta
        };
        let reloaded = registry.register_or_update(source, 1234, meta);
        assert_eq!(reloaded.id, first.id);
        assert_eq!(reloaded.playback_strategy, PlaybackStrategy::ProxyReady);
        assert_eq!(reloaded.proxy_plan, updated.proxy_plan);
        assert_eq!(reloaded.stream_key, updated.stream_key);
    }
}
