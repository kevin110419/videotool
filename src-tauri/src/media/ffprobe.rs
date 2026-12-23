use super::proxy::classify_playback_compatibility;
use super::{
    file_modified_epoch_ms, hide_console_window, AudioStreamInfo, MediaError, MediaMetadata,
    PlaybackStrategy, ProxyPlan,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

#[derive(Debug, Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    streams: Vec<FfprobeStream>,
    format: Option<FfprobeFormat>,
}

#[derive(Debug, Deserialize)]
struct FfprobeFormat {
    format_name: Option<String>,
    duration: Option<String>,
    size: Option<String>,
    bit_rate: Option<String>,
    #[serde(default)]
    tags: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct FfprobeStream {
    index: Option<usize>,
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    pix_fmt: Option<String>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    duration: Option<String>,
    bit_rate: Option<String>,
    channels: Option<u32>,
    sample_rate: Option<String>,
    disposition: Option<FfprobeDisposition>,
    #[serde(default)]
    tags: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct FfprobeDisposition {
    #[serde(default)]
    attached_pic: i32,
}

#[derive(Debug, Clone)]
pub struct ProbedMedia {
    pub metadata: MediaMetadata,
    pub modified_epoch_ms: u128,
}

/// 원본 파일을 읽기 전용으로만 조회하여 FFprobe 메타데이터를 파싱한다.
pub async fn probe_media_file(ffprobe_bin: &Path, path: &Path) -> Result<ProbedMedia, MediaError> {
    let fs_meta = fs::metadata(path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            MediaError::FileNotFound(path.to_string_lossy().into_owned())
        } else {
            MediaError::Io {
                path: path.to_path_buf(),
                source,
            }
        }
    })?;

    if !fs_meta.is_file() {
        return Err(MediaError::FileNotFound(
            path.to_string_lossy().into_owned(),
        ));
    }

    let file_size_bytes = fs_meta.len();
    let modified_epoch_ms = file_modified_epoch_ms(&fs_meta);

    let mut cmd = Command::new(ffprobe_bin);
    cmd.args([
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ])
    .arg(path)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    hide_console_window(&mut cmd);

    let output = cmd
        .output()
        .await
        .map_err(|err| MediaError::FfprobeExec(err.to_string()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("종료 코드 {}", output.status)
        } else {
            stderr
        };
        return Err(MediaError::FfprobeExec(detail));
    }

    let raw_json = String::from_utf8_lossy(&output.stdout);
    let metadata = parse_ffprobe_json(&raw_json, path, file_size_bytes)?;

    Ok(ProbedMedia {
        metadata,
        modified_epoch_ms,
    })
}

/// 비디오 스트림 패킷 헤더만 읽어 키프레임 타임스탬프(파일 시작 기준 초)를 스트리밍 추출한다.
pub async fn probe_keyframes(ffprobe_bin: &Path, path: &Path) -> Result<Vec<f64>, MediaError> {
    if !path.is_file() {
        return Err(MediaError::FileNotFound(
            path.to_string_lossy().into_owned(),
        ));
    }

    let mut cmd = Command::new(ffprobe_bin);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "packet=pts_time,dts_time,flags:format=start_time",
        "-of",
        "compact=p=0",
    ])
    .arg(path)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    hide_console_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|err| MediaError::FfprobeExec(err.to_string()))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| MediaError::FfprobeExec("FFprobe stdout을 열 수 없습니다.".to_string()))?;

    let mut keyframes = Vec::new();
    let mut start_time_sec = 0.0;
    let mut lines = BufReader::new(stdout).lines();
    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|err| MediaError::FfprobeExec(err.to_string()))?
    {
        if let Some(ts) = parse_keyframe_compact_line(&line) {
            keyframes.push(ts);
        } else if let Some(raw) = line.trim().strip_prefix("start_time=") {
            start_time_sec = raw.parse().unwrap_or(0.0);
        }
    }

    let output = child
        .wait_with_output()
        .await
        .map_err(|err| MediaError::FfprobeExec(err.to_string()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(MediaError::FfprobeExec(if stderr.is_empty() {
            format!("종료 코드 {}", output.status)
        } else {
            stderr
        }));
    }

    // TS처럼 0초가 아닌 시각에서 시작하는 파일도 컷 시각과 같은 기준으로 맞춘다.
    for ts in &mut keyframes {
        *ts = (*ts - start_time_sec).max(0.0);
    }
    keyframes.sort_by(|a, b| a.total_cmp(b));
    keyframes.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    Ok(keyframes)
}

pub fn parse_ffprobe_json(
    raw_json: &str,
    path: &Path,
    fallback_file_size: u64,
) -> Result<MediaMetadata, MediaError> {
    let parsed: FfprobeOutput =
        serde_json::from_str(raw_json).map_err(|err| MediaError::FfprobeParse(err.to_string()))?;

    let video_stream = parsed
        .streams
        .iter()
        .find(|s| {
            s.codec_type.as_deref() == Some("video")
                && s.disposition.as_ref().map(|d| d.attached_pic).unwrap_or(0) == 0
        })
        .ok_or_else(|| MediaError::NoVideoStream(path.to_string_lossy().into_owned()))?;

    let width = video_stream.width.unwrap_or(0);
    let height = video_stream.height.unwrap_or(0);
    if width == 0 || height == 0 {
        return Err(MediaError::FfprobeParse(
            "비디오 해상도 정보를 확인할 수 없습니다.".to_string(),
        ));
    }

    let (fps, fps_rational) = resolve_fps(
        video_stream.avg_frame_rate.as_deref(),
        video_stream.r_frame_rate.as_deref(),
    );

    let video_codec = video_stream
        .codec_name
        .as_deref()
        .unwrap_or("unknown")
        .to_lowercase();
    let pixel_format = video_stream
        .pix_fmt
        .as_deref()
        .filter(|v| !v.is_empty())
        .map(str::to_lowercase);

    let format = parsed.format.as_ref();
    let container_format = format
        .and_then(|f| f.format_name.as_deref())
        .unwrap_or("unknown")
        .to_string();

    let duration_sec = resolve_duration_sec(format, video_stream);

    let file_size_bytes = format
        .and_then(|f| f.size.as_deref())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(fallback_file_size);

    let bitrate_bps = format
        .and_then(|f| f.bit_rate.as_deref())
        .or(video_stream.bit_rate.as_deref())
        .and_then(|s| s.parse::<u64>().ok());

    let audio_streams: Vec<AudioStreamInfo> = parsed
        .streams
        .iter()
        .enumerate()
        .filter(|(_, s)| s.codec_type.as_deref() == Some("audio"))
        .map(|(fallback_idx, s)| AudioStreamInfo {
            index: s.index.unwrap_or(fallback_idx),
            codec: s
                .codec_name
                .as_deref()
                .unwrap_or("unknown")
                .to_lowercase(),
            channels: s.channels,
            sample_rate_hz: s
                .sample_rate
                .as_deref()
                .and_then(|v| v.parse::<u32>().ok()),
            language: find_tag_case_insensitive(&s.tags, "language"),
            title: find_tag_case_insensitive(&s.tags, "title"),
        })
        .collect();

    let has_audio = !audio_streams.is_empty();
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());

    let mut metadata = MediaMetadata {
        id: String::new(),
        path: path.to_string_lossy().into_owned(),
        file_name,
        file_size_bytes,
        container_format,
        duration_sec,
        width,
        height,
        fps,
        fps_rational,
        video_codec,
        pixel_format,
        bitrate_bps,
        has_audio,
        audio_streams,
        keyframe_timestamps_sec: Vec::new(),
        keyframes_loaded: false,
        playback_strategy: PlaybackStrategy::Direct,
        proxy_plan: ProxyPlan::None,
        playback_notice: None,
        stream_key: String::new(),
    };

    let (strategy, plan, notice) = classify_playback_compatibility(&metadata, path);
    metadata.playback_strategy = strategy;
    metadata.proxy_plan = plan;
    metadata.playback_notice = notice;

    Ok(metadata)
}

/// FFprobe compact 출력(`pts_time=1.000000|dts_time=1.000000|flags=K__`)에서 키프레임 시각 추출.
pub fn parse_keyframe_compact_line(line: &str) -> Option<f64> {
    let mut pts: Option<f64> = None;
    let mut dts: Option<f64> = None;
    let mut is_keyframe = false;

    for token in line.trim().split('|') {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        match key {
            "flags" => {
                is_keyframe = value.contains('K');
            }
            "pts_time" => {
                pts = parse_finite_non_negative(value);
            }
            "dts_time" => {
                dts = parse_finite_non_negative(value);
            }
            _ => {}
        }
    }

    if !is_keyframe {
        return None;
    }

    pts.or(dts)
}

pub fn parse_rational_fps(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "N/A" {
        return None;
    }

    let fps = if let Some((num_s, den_s)) = trimmed.split_once('/') {
        let num = num_s.trim().parse::<f64>().ok()?;
        let den = den_s.trim().parse::<f64>().ok()?;
        if den <= 0.0 {
            return None;
        }
        num / den
    } else {
        trimmed.parse::<f64>().ok()?
    };

    if fps.is_finite() && fps > 0.0 && fps <= 1000.0 {
        Some(fps)
    } else {
        None
    }
}

pub fn parse_duration_str(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "N/A" {
        return None;
    }

    if let Some(secs) = parse_finite_non_negative(trimmed) {
        return Some(secs);
    }

    // MKV tags.DURATION 형식("HH:MM:SS.nnnnnnnnn") 지원
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() == 3 {
        let hours = parts[0].parse::<f64>().ok()?;
        let mins = parts[1].parse::<f64>().ok()?;
        let secs = parts[2].parse::<f64>().ok()?;
        let total = hours * 3600.0 + mins * 60.0 + secs;
        if total.is_finite() && total >= 0.0 {
            return Some(total);
        }
    }

    None
}

fn resolve_fps(avg_frame_rate: Option<&str>, r_frame_rate: Option<&str>) -> (f64, String) {
    if let Some(raw) = avg_frame_rate {
        if let Some(fps) = parse_rational_fps(raw) {
            return (fps, raw.trim().to_string());
        }
    }
    if let Some(raw) = r_frame_rate {
        if let Some(fps) = parse_rational_fps(raw) {
            return (fps, raw.trim().to_string());
        }
    }
    (0.0, "0/0".to_string())
}

fn resolve_duration_sec(format: Option<&FfprobeFormat>, video_stream: &FfprobeStream) -> f64 {
    let candidates: [Option<String>; 4] = [
        format.and_then(|f| f.duration.clone()),
        video_stream.duration.clone(),
        find_tag_case_insensitive(&video_stream.tags, "DURATION"),
        format.and_then(|f| find_tag_case_insensitive(&f.tags, "DURATION")),
    ];

    for candidate in candidates.into_iter().flatten() {
        if let Some(sec) = parse_duration_str(&candidate) {
            if sec > 0.0 {
                return sec;
            }
        }
    }
    0.0
}

fn find_tag_case_insensitive(tags: &HashMap<String, String>, key: &str) -> Option<String> {
    tags.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn parse_finite_non_negative(raw: &str) -> Option<f64> {
    let parsed = raw.trim().parse::<f64>().ok()?;
    if parsed.is_finite() && parsed >= 0.0 {
        Some(parsed)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mp4_metadata_including_rational_fps_and_audio_streams() {
        let json = r#"{
            "streams": [
                {
                    "index": 0,
                    "codec_type": "video",
                    "codec_name": "h264",
                    "width": 1920,
                    "height": 1080,
                    "pix_fmt": "yuv420p",
                    "avg_frame_rate": "30000/1001",
                    "r_frame_rate": "30000/1001",
                    "duration": "125.500000",
                    "disposition": { "attached_pic": 0 }
                },
                {
                    "index": 1,
                    "codec_type": "audio",
                    "codec_name": "aac",
                    "channels": 2,
                    "sample_rate": "48000",
                    "tags": { "language": "kor", "title": "Main Audio" }
                }
            ],
            "format": {
                "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
                "duration": "125.500000",
                "size": "52428800",
                "bit_rate": "3342000"
            }
        }"#;

        let sample_path = Path::new("videos").join("sample.mp4");
        let meta = parse_ffprobe_json(json, &sample_path, 0).expect("parse mp4");

        assert_eq!(meta.file_name, "sample.mp4");
        assert_eq!(meta.width, 1920);
        assert_eq!(meta.height, 1080);
        assert!((meta.fps - 29.97002997).abs() < 1e-4);
        assert_eq!(meta.fps_rational, "30000/1001");
        assert_eq!(meta.video_codec, "h264");
        assert_eq!(meta.pixel_format.as_deref(), Some("yuv420p"));
        assert!((meta.duration_sec - 125.5).abs() < 1e-6);
        assert_eq!(meta.file_size_bytes, 52_428_800);
        assert_eq!(meta.bitrate_bps, Some(3_342_000));
        assert!(meta.has_audio);
        assert_eq!(meta.audio_streams.len(), 1);
        assert_eq!(meta.audio_streams[0].codec, "aac");
        assert_eq!(meta.audio_streams[0].channels, Some(2));
        assert_eq!(meta.audio_streams[0].sample_rate_hz, Some(48_000));
        assert_eq!(meta.audio_streams[0].language.as_deref(), Some("kor"));
        assert_eq!(meta.playback_strategy, PlaybackStrategy::Direct);
    }

    #[test]
    fn parses_mkv_tag_duration_skips_attached_cover_and_flags_hevc_proxy() {
        let json = r#"{
            "streams": [
                {
                    "index": 0,
                    "codec_type": "video",
                    "codec_name": "mjpeg",
                    "width": 640,
                    "height": 360,
                    "disposition": { "attached_pic": 1 }
                },
                {
                    "index": 1,
                    "codec_type": "video",
                    "codec_name": "hevc",
                    "width": 2560,
                    "height": 1440,
                    "pix_fmt": "yuv420p10le",
                    "avg_frame_rate": "0/0",
                    "r_frame_rate": "60/1",
                    "tags": { "DURATION": "01:02:03.500000000" },
                    "disposition": { "attached_pic": 0 }
                }
            ],
            "format": {
                "format_name": "matroska,webm"
            }
        }"#;

        let meta = parse_ffprobe_json(json, Path::new("stream.mkv"), 1024).expect("parse mkv");
        assert_eq!(meta.width, 2560);
        assert_eq!(meta.height, 1440);
        assert_eq!(meta.video_codec, "hevc");
        assert!((meta.fps - 60.0).abs() < 1e-6);
        assert!((meta.duration_sec - 3723.5).abs() < 1e-6);
        assert!(!meta.has_audio);
        assert_eq!(meta.file_size_bytes, 1024);
        assert_eq!(meta.playback_strategy, PlaybackStrategy::NeedsProxy);
        assert_eq!(meta.proxy_plan, ProxyPlan::TranscodeH264);
    }

    #[test]
    fn rejects_audio_only_or_corrupted_ffprobe_output() {
        let audio_only = r#"{
            "streams": [{ "index": 0, "codec_type": "audio", "codec_name": "aac" }],
            "format": { "format_name": "mp3" }
        }"#;
        let err = parse_ffprobe_json(audio_only, Path::new("voice.mp3"), 100)
            .expect_err("audio only must fail");
        assert!(matches!(err, MediaError::NoVideoStream(_)));

        let broken = parse_ffprobe_json("{not json", Path::new("bad.mp4"), 100)
            .expect_err("broken json must fail");
        assert!(matches!(broken, MediaError::FfprobeParse(_)));
    }

    #[test]
    fn parses_keyframe_compact_lines_with_pts_and_dts_fallback() {
        assert_eq!(
            parse_keyframe_compact_line("pts_time=0.000000|dts_time=0.000000|flags=K__"),
            Some(0.0)
        );
        assert_eq!(
            parse_keyframe_compact_line("pts_time=0.033367|dts_time=0.033367|flags=___"),
            None
        );
        assert_eq!(
            parse_keyframe_compact_line("pts_time=N/A|dts_time=4.500000|flags=K_D"),
            Some(4.5)
        );
    }
}
