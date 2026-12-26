use super::{MediaMetadata, PlaybackStrategy, ProxyPlan};
use crate::jobs::{JobContext, JobError};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// WebView HTML5 `<video>` 직접 재생 가능 여부와 미지원 시 FFmpeg 경량 프록시/리먹싱 전략을 판별한다.
pub fn classify_playback_compatibility(
    metadata: &MediaMetadata,
    path: &Path,
) -> (PlaybackStrategy, ProxyPlan, Option<String>) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let format_lower = metadata.container_format.to_ascii_lowercase();

    let container_direct = is_webview_direct_container(&ext, &format_lower);
    let video_direct = is_webview_direct_video(&metadata.video_codec, metadata.pixel_format.as_deref());
    let video_mp4_copyable =
        is_mp4_copyable_video(&metadata.video_codec, metadata.pixel_format.as_deref());

    let primary_audio_codec = metadata
        .audio_streams
        .first()
        .map(|s| s.codec.as_str());
    let audio_direct = match primary_audio_codec {
        None => true,
        Some(codec) => is_webview_direct_audio(codec),
    };
    let audio_mp4_copyable = match primary_audio_codec {
        None => true,
        Some(codec) => matches!(codec, "aac" | "mp3"),
    };

    if container_direct && video_direct && audio_direct {
        return (PlaybackStrategy::Direct, ProxyPlan::None, None);
    }

    if video_mp4_copyable && audio_mp4_copyable {
        return (
            PlaybackStrategy::NeedsProxy,
            ProxyPlan::RemuxOnly,
            Some(format!(
                "컨테이너({})는 브라우저 직접 재생이 불안정하여 재인코딩 없이 MP4로 리먹싱해야 재생할 수 있습니다.",
                metadata.container_format
            )),
        );
    }

    if video_mp4_copyable {
        let audio_desc = primary_audio_codec.unwrap_or("unknown");
        return (
            PlaybackStrategy::NeedsProxy,
            ProxyPlan::RemuxAudioAac,
            Some(format!(
                "오디오 코덱({audio_desc})은 WebView에서 직접 재생되지 않아 비디오는 복사하고 오디오만 AAC로 인코딩해야 재생할 수 있습니다."
            )),
        );
    }

    let pix_desc = metadata
        .pixel_format
        .as_deref()
        .map(|p| format!("/{p}"))
        .unwrap_or_default();
    (
        PlaybackStrategy::NeedsProxy,
        ProxyPlan::TranscodeH264,
        Some(format!(
            "비디오 코덱({}{})은 WebView 직접 재생을 지원하지 않아 720p H.264/AAC로 인코딩해야 재생할 수 있습니다.",
            metadata.video_codec, pix_desc
        )),
    )
}

/// 런타임 `<video>` 디코딩 실패 시 적용할 폴백 프록시 전략을 선택한다.
pub fn select_fallback_proxy_plan(metadata: &MediaMetadata, force_transcode: bool) -> ProxyPlan {
    if force_transcode {
        return ProxyPlan::TranscodeH264;
    }

    if metadata.proxy_plan != ProxyPlan::None {
        return metadata.proxy_plan;
    }

    let video_mp4_copyable =
        is_mp4_copyable_video(&metadata.video_codec, metadata.pixel_format.as_deref());
    if video_mp4_copyable {
        let audio_mp4_copyable = metadata
            .audio_streams
            .first()
            .map(|s| matches!(s.codec.as_str(), "aac" | "mp3"))
            .unwrap_or(true);
        if audio_mp4_copyable {
            ProxyPlan::RemuxOnly
        } else {
            ProxyPlan::RemuxAudioAac
        }
    } else {
        ProxyPlan::TranscodeH264
    }
}

pub fn build_ffmpeg_proxy_args(input: &Path, output: &Path, plan: ProxyPlan) -> Vec<String> {
    let mut args = vec![
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-progress".to_string(),
        "pipe:1".to_string(),
        "-y".to_string(),
        "-i".to_string(),
        input.to_string_lossy().into_owned(),
        "-map".to_string(),
        "0:v:0".to_string(),
        "-map".to_string(),
        "0:a:0?".to_string(),
    ];

    match plan {
        ProxyPlan::None | ProxyPlan::RemuxOnly => {
            args.extend([
                "-c".to_string(),
                "copy".to_string(),
            ]);
        }
        ProxyPlan::RemuxAudioAac => {
            args.extend([
                "-c:v".to_string(),
                "copy".to_string(),
                "-c:a".to_string(),
                "aac".to_string(),
                "-b:a".to_string(),
                "192k".to_string(),
                "-ac".to_string(),
                "2".to_string(),
            ]);
        }
        ProxyPlan::TranscodeH264 => {
            args.extend([
                "-vf".to_string(),
                "scale=-2:min(720\\,ih)".to_string(),
                "-c:v".to_string(),
                "libx264".to_string(),
                "-preset".to_string(),
                "ultrafast".to_string(),
                "-crf".to_string(),
                "26".to_string(),
                "-pix_fmt".to_string(),
                "yuv420p".to_string(),
                "-g".to_string(),
                "30".to_string(),
                "-c:a".to_string(),
                "aac".to_string(),
                "-b:a".to_string(),
                "128k".to_string(),
                "-ac".to_string(),
                "2".to_string(),
            ]);
        }
    }

    args.extend([
        "-movflags".to_string(),
        "+faststart".to_string(),
        "-f".to_string(),
        "mp4".to_string(),
        output.to_string_lossy().into_owned(),
    ]);

    args
}

pub fn compute_proxy_cache_path(
    cache_dir: &Path,
    source_path: &Path,
    file_size_bytes: u64,
    modified_epoch_ms: u128,
    plan: ProxyPlan,
) -> PathBuf {
    let tag = plan.cache_tag();
    let key = source_cache_key(source_path, file_size_bytes, modified_epoch_ms, tag);
    cache_dir
        .join("proxies")
        .join(format!("proxy_{key}_{tag}.mp4"))
}

/// 원본이 바뀌면 달라지는 캐시 파일 이름
pub(super) fn source_cache_key(
    source_path: &Path,
    file_size_bytes: u64,
    modified_epoch_ms: u128,
    tag: &str,
) -> String {
    let key_input = format!(
        "{}|{file_size_bytes}|{modified_epoch_ms}|{tag}",
        source_path.to_string_lossy(),
    );
    format!("{:016x}", fnv1a_64(key_input.as_bytes()))
}

pub fn parse_ffmpeg_progress_sec(line: &str) -> Option<f64> {
    let trimmed = line.trim();
    if let Some(raw_us) = trimmed.strip_prefix("out_time_us=") {
        let us = raw_us.parse::<f64>().ok()?;
        if us.is_finite() && us >= 0.0 {
            return Some(us / 1_000_000.0);
        }
    }
    if let Some(raw_ms) = trimmed.strip_prefix("out_time_ms=") {
        // FFmpeg의 out_time_ms 키는 실제로 마이크로초 단위로 출력된다.
        let us = raw_ms.parse::<f64>().ok()?;
        if us.is_finite() && us >= 0.0 {
            return Some(us / 1_000_000.0);
        }
    }
    if let Some(raw_tc) = trimmed.strip_prefix("out_time=") {
        return super::ffprobe::parse_duration_str(raw_tc);
    }
    None
}

/// Phase 1 JobRunner 컨텍스트에서 FFmpeg 경량 프록시/리먹싱을 실행하고 원자적으로 캐시에 배치한다.
pub async fn generate_proxy_with_job(
    ctx: &JobContext,
    ffmpeg_bin: &Path,
    source_path: &Path,
    final_path: &Path,
    duration_sec: f64,
    plan: ProxyPlan,
) -> Result<PathBuf, JobError> {
    ctx.check_cancelled()?;

    if let Ok(meta) = fs::metadata(final_path) {
        if meta.is_file() && meta.len() > 0 {
            ctx.report_progress(95, "기존 캐시 인코딩 파일을 재사용하는 중...");
            return Ok(final_path.to_path_buf());
        }
    }

    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent).map_err(|source| JobError::TempIo {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let part_name = format!(
        "{}.part.{}.mp4",
        final_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("proxy"),
        ctx.job_id()
    );
    let temp_output = final_path.with_file_name(part_name);
    ctx.register_temp_path(temp_output.clone());

    let stage_label = match plan {
        ProxyPlan::RemuxOnly => "MP4 컨테이너 리먹싱 중...",
        ProxyPlan::RemuxAudioAac => "비디오 복사 및 오디오 AAC 인코딩 중...",
        ProxyPlan::TranscodeH264 | ProxyPlan::None => "H.264 미리보기 인코딩 중...",
    };
    ctx.report_progress(5, stage_label);

    let args = build_ffmpeg_proxy_args(source_path, &temp_output, plan);
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(&args);

    let mut last_percent: u8 = 5;
    ctx.run_subprocess_with_stdout_lines(cmd, |line| {
        if duration_sec > 0.0 {
            if let Some(out_sec) = parse_ffmpeg_progress_sec(line) {
                let ratio = (out_sec / duration_sec).clamp(0.0, 1.0);
                let pct = (5.0 + ratio * 90.0).round() as u8;
                if pct > last_percent {
                    last_percent = pct.min(95);
                    ctx.report_progress(last_percent, stage_label);
                }
            }
        }
    })
    .await?;

    ctx.check_cancelled()?;
    ctx.report_progress(97, "인코딩 파일을 캐시에 배치하는 중...");

    if final_path.exists() {
        let _ = fs::remove_file(final_path);
    }
    fs::rename(&temp_output, final_path).map_err(|source| JobError::TempIo {
        path: final_path.to_path_buf(),
        source,
    })?;

    Ok(final_path.to_path_buf())
}

fn is_webview_direct_container(ext: &str, format_lower: &str) -> bool {
    if matches!(ext, "ts" | "m2ts" | "mts" | "avi" | "flv" | "wmv" | "asf") {
        return false;
    }
    if format_lower.contains("mpegts")
        || format_lower.contains("avi")
        || format_lower.contains("flv")
        || format_lower.contains("asf")
    {
        return false;
    }
    matches!(ext, "mp4" | "m4v" | "mov" | "webm" | "mkv" | "ogv" | "ogg")
        || format_lower.contains("mp4")
        || format_lower.contains("webm")
        || format_lower.contains("matroska")
        || format_lower.contains("ogg")
}

fn is_8bit_yuv420(pixel_format: Option<&str>) -> bool {
    match pixel_format {
        None => true,
        Some(pix) => matches!(pix, "yuv420p" | "yuvj420p" | "nv12"),
    }
}

fn is_webview_direct_video(codec: &str, pixel_format: Option<&str>) -> bool {
    match codec {
        "h264" => is_8bit_yuv420(pixel_format),
        "vp8" | "vp9" | "av1" => true,
        _ => false,
    }
}

fn is_mp4_copyable_video(codec: &str, pixel_format: Option<&str>) -> bool {
    codec == "h264" && is_8bit_yuv420(pixel_format)
}

fn is_webview_direct_audio(codec: &str) -> bool {
    matches!(codec, "aac" | "mp3" | "opus" | "vorbis")
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::AudioStreamInfo;

    fn sample_meta(
        container: &str,
        video_codec: &str,
        pixel_format: Option<&str>,
        audio_codec: Option<&str>,
    ) -> MediaMetadata {
        MediaMetadata {
            id: "id-1".to_string(),
            path: "sample".to_string(),
            file_name: "sample".to_string(),
            file_size_bytes: 1000,
            container_format: container.to_string(),
            duration_sec: 10.0,
            width: 1920,
            height: 1080,
            fps: 30.0,
            fps_rational: "30/1".to_string(),
            video_codec: video_codec.to_string(),
            pixel_format: pixel_format.map(str::to_string),
            bitrate_bps: None,
            has_audio: audio_codec.is_some(),
            audio_streams: audio_codec
                .map(|c| {
                    vec![AudioStreamInfo {
                        index: 1,
                        codec: c.to_string(),
                        channels: Some(2),
                        sample_rate_hz: Some(48000),
                        language: None,
                        title: None,
                    }]
                })
                .unwrap_or_default(),
            keyframe_timestamps_sec: Vec::new(),
            keyframes_loaded: false,
            playback_strategy: PlaybackStrategy::Direct,
            proxy_plan: ProxyPlan::None,
            playback_notice: None,
            stream_key: "id-1".to_string(),
        }
    }

    #[test]
    fn classifies_direct_remux_and_transcode_combinations() {
        let mp4_h264_aac = sample_meta("mov,mp4", "h264", Some("yuv420p"), Some("aac"));
        let (strategy, plan, _) =
            classify_playback_compatibility(&mp4_h264_aac, Path::new("clip.mp4"));
        assert_eq!(strategy, PlaybackStrategy::Direct);
        assert_eq!(plan, ProxyPlan::None);

        let ts_h264_aac = sample_meta("mpegts", "h264", Some("yuv420p"), Some("aac"));
        let (strategy, plan, _) =
            classify_playback_compatibility(&ts_h264_aac, Path::new("broadcast.ts"));
        assert_eq!(strategy, PlaybackStrategy::NeedsProxy);
        assert_eq!(plan, ProxyPlan::RemuxOnly);

        let mkv_h264_ac3 = sample_meta("matroska,webm", "h264", Some("yuv420p"), Some("ac3"));
        let (strategy, plan, _) =
            classify_playback_compatibility(&mkv_h264_ac3, Path::new("movie.mkv"));
        assert_eq!(strategy, PlaybackStrategy::NeedsProxy);
        assert_eq!(plan, ProxyPlan::RemuxAudioAac);

        let mkv_hevc_aac = sample_meta("matroska,webm", "hevc", Some("yuv420p10le"), Some("aac"));
        let (strategy, plan, _) =
            classify_playback_compatibility(&mkv_hevc_aac, Path::new("hdr.mkv"));
        assert_eq!(strategy, PlaybackStrategy::NeedsProxy);
        assert_eq!(plan, ProxyPlan::TranscodeH264);
    }

    #[test]
    fn builds_expected_ffmpeg_arguments_per_plan() {
        let remux = build_ffmpeg_proxy_args(
            Path::new("in.ts"),
            Path::new("out.mp4"),
            ProxyPlan::RemuxOnly,
        );
        assert!(remux.windows(2).any(|w| w == ["-c", "copy"]));
        assert!(remux.windows(2).any(|w| w == ["-movflags", "+faststart"]));

        let audio = build_ffmpeg_proxy_args(
            Path::new("in.mkv"),
            Path::new("out.mp4"),
            ProxyPlan::RemuxAudioAac,
        );
        assert!(audio.windows(2).any(|w| w == ["-c:v", "copy"]));
        assert!(audio.windows(2).any(|w| w == ["-c:a", "aac"]));

        let transcode = build_ffmpeg_proxy_args(
            Path::new("in.mkv"),
            Path::new("out.mp4"),
            ProxyPlan::TranscodeH264,
        );
        assert!(transcode.windows(2).any(|w| w == ["-c:v", "libx264"]));
        assert!(transcode.windows(2).any(|w| w == ["-pix_fmt", "yuv420p"]));
    }

    #[test]
    fn parses_ffmpeg_progress_timestamps() {
        assert_eq!(parse_ffmpeg_progress_sec("out_time_us=12500000"), Some(12.5));
        assert_eq!(parse_ffmpeg_progress_sec("out_time=00:01:02.500000"), Some(62.5));
        assert_eq!(parse_ffmpeg_progress_sec("progress=continue"), None);
    }
}
