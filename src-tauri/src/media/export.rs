use super::ffprobe::parse_rational_fps;
use super::proxy::parse_ffmpeg_progress_sec;
use super::{hide_console_window, MediaError, MediaMetadata, MediaRegistry};
use crate::config::ExportConfig;
use crate::jobs::{JobContext, JobError};
use crate::subtitle::srt::format_srt_timestamp;
use futures_util::{stream, StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// PRESET-01·PRESET-10: 정밀 재인코딩의 고정 파라미터
pub const PRESET_REENCODE_CONTAINER: &str = "matroska";
pub const PRESET_REENCODE_EXTENSION: &str = "mkv";
pub const PRESET_REENCODE_PIX_FMT: &str = "yuv420p";
pub const PRESET_REENCODE_AUDIO_CODEC: &str = "libopus";
pub const PRESET_REENCODE_AUDIO_BITRATE: &str = "96k";

const MIN_CLIP_DURATION_SEC: f64 = 0.01;
/// 폴더와 확장자, 중복 방지 번호를 붙여도 파일 시스템의 255자(Linux는 바이트) 제한을 넘지 않는 길이
const MAX_FILE_NAME_LEN: usize = 230;
const FPS_COMPAT_TOLERANCE: f64 = 0.05;
/// 컷 시각을 화면에 보이는 프레임의 시작으로 맞추는 최대 거리. 멈춘 화면처럼 더 긴 프레임에서는 지정한 시각을 유지한다.
const MAX_FRAME_SNAP_SEC: f64 = 0.1;
/// 컷 시각과 키프레임 시각이 같은 프레임인지 비교할 때 허용하는 반올림 오차
const KEYFRAME_TOLERANCE_SEC: f64 = 0.002;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportMode {
    Merge,
    IndividualCuts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncodingMode {
    Lossless,
    ReencodeMkv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    H264,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoEncoder {
    Software,
    Nvenc,
    Amf,
    Qsv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateControl {
    Quality,
    Bitrate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportCutClip {
    pub media_id: String,
    pub start_sec: f64,
    pub end_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRequest {
    pub clips: Vec<ExportCutClip>,
    pub mode: ExportMode,
    pub output_dir: String,
    #[serde(default)]
    pub allow_reencode: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityMismatch {
    pub field: String,
    pub clip_index: usize,
    pub file_name: String,
    pub expected: String,
    pub actual: String,
    /// 클립을 이 (시작, 종료) 시각으로 넓히면 불일치가 해결된다. 해결할 수 없는 항목은 `None`이다.
    pub keyframe_range: Option<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityReport {
    pub compatible: bool,
    pub mismatches: Vec<CompatibilityMismatch>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportCompletedEvent {
    pub mode: ExportMode,
    pub encoding_mode: EncodingMode,
    pub output_paths: Vec<String>,
    pub used_reencode: bool,
    /// 하드웨어 인코더가 실패해 소프트웨어 인코더로 저장했을 때의 안내
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_notice: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedExportClip {
    pub source_path: PathBuf,
    pub metadata: MediaMetadata,
    pub start_sec: f64,
    pub end_sec: f64,
    /// 스트림 복사로 이 구간만 꺼내는 (탐색 시각, dts 상한). `None`이면 삭제한 장면이 함께 복사되므로 재인코딩해야 한다.
    pub copy_range: Option<(f64, f64)>,
    /// 재인코딩할 때 첫 프레임까지 온전히 디코딩되는 탐색 시각
    pub decode_from_sec: f64,
}

impl ResolvedExportClip {
    pub fn duration_sec(&self) -> f64 {
        (self.end_sec - self.start_sec).max(0.0)
    }
}

pub async fn resolve_export_clips(
    registry: &MediaRegistry,
    ffmpeg_bin: &Path,
    clips: &[ExportCutClip],
) -> Result<Vec<ResolvedExportClip>, MediaError> {
    if clips.is_empty() {
        return Err(MediaError::InvalidExportInput(
            "저장할 클립이 없습니다.".to_string(),
        ));
    }

    let pending: Vec<_> = clips
        .iter()
        .enumerate()
        .map(|(idx, clip)| resolve_export_clip(registry, ffmpeg_bin, idx, clip))
        .collect();
    stream::iter(pending).buffered(4).try_collect().await
}

async fn resolve_export_clip(
    registry: &MediaRegistry,
    ffmpeg_bin: &Path,
    idx: usize,
    clip: &ExportCutClip,
) -> Result<ResolvedExportClip, MediaError> {
    let entry = registry
        .get(&clip.media_id)
        .ok_or_else(|| MediaError::MediaNotFound(clip.media_id.clone()))?;
    let source = &entry.source_path;

    if !source.is_file() {
        return Err(MediaError::FileNotFound(
            source.to_string_lossy().into_owned(),
        ));
    }

    if !clip.start_sec.is_finite() || !clip.end_sec.is_finite() {
        return Err(MediaError::InvalidExportInput(format!(
            "클립 #{}의 시작/종료 시각이 유효하지 않습니다.",
            idx + 1
        )));
    }

    let max_dur = entry.metadata.duration_sec;
    let mut start_sec = clip.start_sec.clamp(0.0, max_dur);
    let mut end_sec = clip.end_sec.clamp(0.0, max_dur);

    let (mut copy_from, mut decode_from_sec) = (Some(0.0), 0.0);
    if start_sec > 0.0 {
        (start_sec, _) = locate_cut(ffmpeg_bin, source, start_sec).await;
        (copy_from, decode_from_sec) = locate_start(ffmpeg_bin, source, start_sec).await;
    }
    let mut copy_until = end_sec;
    if end_sec < max_dur {
        (end_sec, copy_until) = locate_cut(ffmpeg_bin, source, end_sec).await;
    }

    if end_sec - start_sec < MIN_CLIP_DURATION_SEC {
        return Err(MediaError::InvalidExportInput(format!(
            "클립 #{}({})의 구간 길이가 너무 짧습니다.",
            idx + 1,
            entry.metadata.file_name
        )));
    }

    Ok(ResolvedExportClip {
        source_path: entry.source_path,
        metadata: entry.metadata,
        start_sec,
        end_sec,
        copy_range: copy_from
            .filter(|from| *from < copy_until)
            .map(|from| (from, copy_until)),
        decode_from_sec,
    })
}

/// `at_sec`에 화면에 보이는 프레임의 시각과, 그 앞 프레임까지만 복사하는 dts 상한을 찾는다.
async fn locate_cut(ffmpeg_bin: &Path, source: &Path, at_sec: f64) -> (f64, f64) {
    let packets = probe_copied_packets(
        ffmpeg_bin,
        source,
        (at_sec - 1.0).max(0.0).floor(),
        // 저장 명령과 같이 오디오도 매핑해야 TS에서 시각의 기준점이 같다.
        &["-map", "0:a:0?", "-copyinkf", "-t", "3"],
    )
    .await;

    let shown_sec = packets
        .iter()
        .map(|&(pts, _)| pts)
        .filter(|pts| *pts <= at_sec + 0.001)
        .fold(f64::NEG_INFINITY, f64::max);
    let cut_sec = if at_sec - shown_sec <= MAX_FRAME_SNAP_SEC {
        shown_sec
    } else {
        at_sec
    };

    let mut last_kept_dts = None;
    for (pts, dts) in packets {
        if pts > cut_sec - 1e-6 {
            // 두 패킷의 중간값을 쓰면 시각 반올림에 영향을 받지 않는다.
            return (
                cut_sec,
                last_kept_dts.map_or(dts, |kept: f64| (kept + dts) / 2.0),
            );
        }
        last_kept_dts = Some(dts);
    }
    (cut_sec, cut_sec)
}

/// `start_sec` 프레임부터 복사되는 탐색 시각(키프레임이 아니면 `None`)과, 그 프레임을 온전히 디코딩할 수 있는 탐색 시각을 찾는다.
async fn locate_start(ffmpeg_bin: &Path, source: &Path, start_sec: f64) -> (Option<f64>, f64) {
    // FFmpeg는 B-프레임이 있는 MKV에서 요청보다 3/23초 앞을 탐색하고, TS에서는 탐색 위치 다음 키프레임부터 읽는다.
    for shift in [0.15, 0.0, -1.0, -3.0, -8.0, -20.0, -60.0] {
        let seek_sec = (start_sec + shift).max(0.0);
        let packets =
            probe_copied_packets(ffmpeg_bin, source, seek_sec, &["-frames:v", "1"]).await;
        let Some(&(first_sec, _)) = packets.first() else {
            continue;
        };
        if shift >= 0.0 && (first_sec - start_sec).abs() < 0.002 {
            return (Some(seek_sec), start_sec);
        }
        if first_sec < start_sec + 0.002 || seek_sec == 0.0 {
            return (None, seek_sec.min(start_sec));
        }
    }
    (None, 0.0)
}

/// `seek_sec`부터 스트림 복사할 때 FFmpeg가 실제로 내보내는 비디오 패킷의 (pts, dts)를 디코딩 순서로 읽는다. 실행에 실패하면 빈 목록이다.
async fn probe_copied_packets(
    ffmpeg_bin: &Path,
    source: &Path,
    seek_sec: f64,
    output_options: &[&str],
) -> Vec<(f64, f64)> {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-ss"])
        .arg(format!("{seek_sec:.6}"))
        .arg("-i")
        .arg(source)
        .args(["-map", "0:v:0", "-c", "copy"])
        .args(output_options)
        .args(["-f", "framecrc", "-"]);
    hide_console_window(&mut cmd);
    let Ok(output) = cmd.output().await else {
        return Vec::new();
    };

    let mut time_base = 1.0;
    let mut packets = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(raw) = line.strip_prefix("#tb 0:") {
            time_base = parse_rational_fps(raw).unwrap_or(1.0);
        } else if let Some(columns) = line.strip_prefix("0,") {
            let mut columns = columns.split(',').map(|raw| raw.trim().parse::<f64>());
            if let (Some(Ok(dts)), Some(Ok(pts))) = (columns.next(), columns.next()) {
                packets.push((seek_sec + pts * time_base, seek_sec + dts * time_base));
            }
        }
    }
    packets
}

/// 클립 구간의 바깥쪽에서 가장 가까운 키프레임의 (시작, 종료) 시각을 찾는다. 키프레임을 분석하지 못했으면 `None`이다.
fn outer_keyframe_range(clip: &ResolvedExportClip) -> Option<(f64, f64)> {
    let keyframes = &clip.metadata.keyframe_timestamps_sec;
    if keyframes.is_empty() {
        return None;
    }
    let start_sec = keyframes
        .iter()
        .rfind(|sec| **sec <= clip.start_sec + KEYFRAME_TOLERANCE_SEC);
    let end_sec = keyframes
        .iter()
        .find(|sec| **sec >= clip.end_sec - KEYFRAME_TOLERANCE_SEC);
    Some((
        start_sec.copied().unwrap_or(0.0),
        end_sec.copied().unwrap_or(clip.metadata.duration_sec),
    ))
}

/// 모든 클립을 무손실로 저장할 수 있는지 검증한다.
/// 시작 지점(키프레임)은 모든 클립에서, 스트림 형식(비디오 코덱, 해상도, FPS, 픽셀 포맷, 오디오)은 병합할 때만 확인한다.
pub fn check_stream_compatibility(
    clips: &[ResolvedExportClip],
    mode: ExportMode,
) -> CompatibilityReport {
    let baseline = &clips[0].metadata;
    let baseline_audio = baseline.audio_streams.first();
    let mut mismatches = Vec::new();
    let mut starts_off_keyframe = false;

    for (idx, clip) in clips.iter().enumerate() {
        let meta = &clip.metadata;

        if clip.copy_range.is_none() {
            starts_off_keyframe = true;
            let keyframe_range = outer_keyframe_range(clip);
            mismatches.push(CompatibilityMismatch {
                field: "시작 지점".to_string(),
                clip_index: idx,
                file_name: meta.file_name.clone(),
                expected: keyframe_range.map_or_else(
                    || "키프레임".to_string(),
                    |(sec, _)| format!("이전 키프레임 {}", format_clock(sec)),
                ),
                actual: format_clock(clip.start_sec),
                keyframe_range,
            });
        }

        if idx == 0 || mode == ExportMode::IndividualCuts {
            continue;
        }

        if !meta.video_codec.eq_ignore_ascii_case(&baseline.video_codec) {
            mismatches.push(CompatibilityMismatch {
                field: "비디오 코덱".to_string(),
                clip_index: idx,
                file_name: meta.file_name.clone(),
                expected: baseline.video_codec.clone(),
                actual: meta.video_codec.clone(),
                keyframe_range: None,
            });
        }

        if meta.width != baseline.width || meta.height != baseline.height {
            mismatches.push(CompatibilityMismatch {
                field: "해상도".to_string(),
                clip_index: idx,
                file_name: meta.file_name.clone(),
                expected: format!("{}x{}", baseline.width, baseline.height),
                actual: format!("{}x{}", meta.width, meta.height),
                keyframe_range: None,
            });
        }

        if (meta.fps - baseline.fps).abs() > FPS_COMPAT_TOLERANCE {
            mismatches.push(CompatibilityMismatch {
                field: "프레임레이트(FPS)".to_string(),
                clip_index: idx,
                file_name: meta.file_name.clone(),
                expected: format!("{:.2} fps ({})", baseline.fps, baseline.fps_rational),
                actual: format!("{:.2} fps ({})", meta.fps, meta.fps_rational),
                keyframe_range: None,
            });
        }

        let base_pix = baseline
            .pixel_format
            .as_deref()
            .unwrap_or("unknown")
            .to_ascii_lowercase();
        let curr_pix = meta
            .pixel_format
            .as_deref()
            .unwrap_or("unknown")
            .to_ascii_lowercase();
        if base_pix != curr_pix {
            mismatches.push(CompatibilityMismatch {
                field: "픽셀 포맷".to_string(),
                clip_index: idx,
                file_name: meta.file_name.clone(),
                expected: base_pix,
                actual: curr_pix,
                keyframe_range: None,
            });
        }

        let curr_audio = meta.audio_streams.first();
        match (baseline_audio, curr_audio) {
            (None, None) => {}
            (Some(_), None) | (None, Some(_)) => {
                mismatches.push(CompatibilityMismatch {
                    field: "오디오 스트림 유무".to_string(),
                    clip_index: idx,
                    file_name: meta.file_name.clone(),
                    expected: if baseline_audio.is_some() {
                        "있음".to_string()
                    } else {
                        "없음".to_string()
                    },
                    actual: if curr_audio.is_some() {
                        "있음".to_string()
                    } else {
                        "없음".to_string()
                    },
                    keyframe_range: None,
                });
            }
            (Some(base_a), Some(curr_a)) => {
                if !curr_a.codec.eq_ignore_ascii_case(&base_a.codec) {
                    mismatches.push(CompatibilityMismatch {
                        field: "오디오 코덱".to_string(),
                        clip_index: idx,
                        file_name: meta.file_name.clone(),
                        expected: base_a.codec.clone(),
                        actual: curr_a.codec.clone(),
                        keyframe_range: None,
                    });
                }
                if base_a.sample_rate_hz != curr_a.sample_rate_hz {
                    mismatches.push(CompatibilityMismatch {
                        field: "오디오 샘플 레이트".to_string(),
                        clip_index: idx,
                        file_name: meta.file_name.clone(),
                        expected: format_opt_hz(base_a.sample_rate_hz),
                        actual: format_opt_hz(curr_a.sample_rate_hz),
                        keyframe_range: None,
                    });
                }
                if base_a.channels != curr_a.channels {
                    mismatches.push(CompatibilityMismatch {
                        field: "오디오 채널".to_string(),
                        clip_index: idx,
                        file_name: meta.file_name.clone(),
                        expected: format_opt_ch(base_a.channels),
                        actual: format_opt_ch(curr_a.channels),
                        keyframe_range: None,
                    });
                }
            }
        }
    }

    if mismatches.is_empty() {
        CompatibilityReport {
            compatible: true,
            mismatches,
            summary: "모든 클립을 무손실로 저장할 수 있습니다.".to_string(),
        }
    } else {
        let mut summary = format!(
            "무손실로 저장할 수 없는 항목 {}건이 감지되었습니다.",
            mismatches.len()
        );
        if starts_off_keyframe {
            summary.push_str(" 무손실 저장은 키프레임에서만 시작할 수 있습니다.");
        }
        CompatibilityReport {
            compatible: false,
            mismatches,
            summary,
        }
    }
}

fn format_clock(sec: f64) -> String {
    format_srt_timestamp((sec * 1000.0).round() as u64).replace(',', ".")
}

fn format_opt_hz(val: Option<u32>) -> String {
    val.map(|hz| format!("{hz} Hz"))
        .unwrap_or_else(|| "알 수 없음".to_string())
}

fn format_opt_ch(val: Option<u32>) -> String {
    val.map(|ch| format!("{ch}ch"))
        .unwrap_or_else(|| "알 수 없음".to_string())
}

pub fn resolve_source_extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "mp4".to_string())
}

pub fn resolve_file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("video")
        .to_string()
}

/// PRESET-01 병합 파일명: `{첫번째원본명}_merged.{확장자}` (재인코딩 시 `.mkv`)
pub fn build_merged_output_path(
    output_dir: &Path,
    first_source: &Path,
    reencode: bool,
    protected_sources: &HashSet<PathBuf>,
) -> PathBuf {
    let stem = resolve_file_stem(first_source);
    let ext = if reencode {
        PRESET_REENCODE_EXTENSION.to_string()
    } else {
        resolve_source_extension(first_source)
    };
    let base_name = format!("{stem}_merged");
    resolve_non_colliding_path(output_dir, &base_name, &ext, protected_sources)
}

/// PRESET-10 개별 컷 파일명: 패턴의 변수를 채우고 확장자를 붙인다. (재인코딩 시 `.mkv`)
pub fn build_individual_cut_output_path(
    output_dir: &Path,
    clip: &ResolvedExportClip,
    one_based_index: usize,
    pattern: &str,
    reencode: bool,
    protected_sources: &HashSet<PathBuf>,
) -> PathBuf {
    let ext = if reencode {
        PRESET_REENCODE_EXTENSION.to_string()
    } else {
        resolve_source_extension(&clip.source_path)
    };
    let clock = |sec: f64| format_clock(sec)[..8].replace(':', "");
    let base_name = sanitize_file_name(
        &pattern
            .replace("{순번}", &format!("{one_based_index:03}"))
            .replace("{시작}", &clock(clip.start_sec))
            .replace("{종료}", &clock(clip.end_sec))
            // 원본명에 다른 변수와 같은 글자가 있어도 바뀌지 않도록 마지막에 채운다.
            .replace("{원본명}", &resolve_file_stem(&clip.source_path)),
    );
    resolve_non_colliding_path(output_dir, &base_name, &ext, protected_sources)
}

/// Windows와 Linux에서 모두 쓸 수 있는 파일명으로 바꾼다.
fn sanitize_file_name(raw: &str) -> String {
    let mut name: String = raw
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let len = |name: &str| {
        if cfg!(windows) {
            name.encode_utf16().count()
        } else {
            name.len()
        }
    };
    while len(&name) > MAX_FILE_NAME_LEN {
        name.pop();
    }
    let name = name.trim().trim_end_matches(['.', ' ']);

    // Windows는 확장자를 붙여도 장치 이름으로 시작하는 파일을 만들 수 없다.
    let device = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let is_numbered_device = ["COM", "LPT"].iter().any(|prefix| {
        device
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit())
    });
    if name.is_empty() || is_numbered_device || ["CON", "PRN", "AUX", "NUL"].contains(&&*device) {
        return format!("_{name}");
    }
    name.to_string()
}

fn resolve_non_colliding_path(
    output_dir: &Path,
    base_name: &str,
    ext: &str,
    protected_sources: &HashSet<PathBuf>,
) -> PathBuf {
    let first = output_dir.join(format!("{base_name}.{ext}"));
    if !first.exists() && !protected_sources.contains(&first) {
        return first;
    }

    for suffix in 1..10_000 {
        let candidate = output_dir.join(format!("{base_name}_{suffix}.{ext}"));
        if !candidate.exists() && !protected_sources.contains(&candidate) {
            return candidate;
        }
    }

    output_dir.join(format!("{base_name}_{}.{ext}", uuid::Uuid::new_v4()))
}

/// 단일 구간 무손실 자르기(`-c copy`) FFmpeg 인자 생성.
pub fn build_lossless_cut_args(
    input: &Path,
    start_sec: f64,
    duration_sec: f64,
    output: &Path,
) -> Vec<String> {
    vec![
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-progress".to_string(),
        "pipe:1".to_string(),
        "-y".to_string(),
        "-ss".to_string(),
        format!("{start_sec:.6}"),
        "-i".to_string(),
        input.to_string_lossy().into_owned(),
        "-t".to_string(),
        format!("{duration_sec:.6}"),
        "-map".to_string(),
        "0:v:0".to_string(),
        "-map".to_string(),
        "0:a:0?".to_string(),
        "-c".to_string(),
        "copy".to_string(),
        "-avoid_negative_ts".to_string(),
        "make_zero".to_string(),
        output.to_string_lossy().into_owned(),
    ]
}

/// FFmpeg concat demuxer 목록 파일 콘텐츠 생성.
pub fn format_concat_demuxer_list(segment_paths: &[PathBuf]) -> String {
    let mut lines = Vec::with_capacity(segment_paths.len());
    for path in segment_paths {
        let normalized = path.to_string_lossy().replace('\\', "/");
        let escaped = normalized.replace('\'', r"'\''");
        lines.push(format!("file '{escaped}'"));
    }
    lines.join("\n") + "\n"
}

/// 무손실 `concat` demuxer 병합 FFmpeg 인자 생성.
pub fn build_lossless_concat_args(list_file: &Path, output: &Path) -> Vec<String> {
    vec![
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-progress".to_string(),
        "pipe:1".to_string(),
        "-y".to_string(),
        "-f".to_string(),
        "concat".to_string(),
        "-safe".to_string(),
        "0".to_string(),
        "-i".to_string(),
        list_file.to_string_lossy().into_owned(),
        "-c".to_string(),
        "copy".to_string(),
        output.to_string_lossy().into_owned(),
    ]
}

fn ensure_even_dimension(value: u32) -> u32 {
    let clamped = value.max(2);
    if clamped % 2 == 0 {
        clamped
    } else {
        clamped - 1
    }
}

/// 선택한 코덱·인코더·품질의 비디오 인코더 인자. 하드웨어 인코더도 같은 품질값에서 소프트웨어 인코더 이상의 화질로 저장한다.
fn build_video_encoder_args(options: &ExportConfig, encoder: VideoEncoder) -> Vec<String> {
    let (name, preset) = match (options.codec, encoder) {
        (VideoCodec::H264, VideoEncoder::Software) => ("libx264", "fast"),
        (VideoCodec::H264, VideoEncoder::Nvenc) => ("h264_nvenc", "p5"),
        (VideoCodec::H264, VideoEncoder::Amf) => ("h264_amf", "balanced"),
        (VideoCodec::H264, VideoEncoder::Qsv) => ("h264_qsv", "medium"),
        (VideoCodec::Av1, VideoEncoder::Software) => ("libsvtav1", "8"),
        (VideoCodec::Av1, VideoEncoder::Nvenc) => ("av1_nvenc", "p5"),
        (VideoCodec::Av1, VideoEncoder::Amf) => ("av1_amf", "balanced"),
        (VideoCodec::Av1, VideoEncoder::Qsv) => ("av1_qsv", "medium"),
    };
    let mut args = vec!["-c:v".to_string(), name.to_string()];
    args.extend(["-preset".to_string(), preset.to_string()]);

    if options.rate_control == RateControl::Bitrate {
        args.extend(["-b:v".to_string(), format!("{}M", options.bitrate_mbps)]);
    } else {
        let quality = match options.codec {
            VideoCodec::H264 => options.h264_quality,
            VideoCodec::Av1 => options.av1_quality,
        };
        let q = quality.to_string();
        let q = q.as_str();
        let quality_args = match encoder {
            VideoEncoder::Software => vec!["-crf", q],
            VideoEncoder::Nvenc => vec!["-rc", "vbr", "-cq", q, "-b:v", "0"],
            // 스트림을 지정하지 않으면 libopus에도 적용되어 오디오 인코더가 열리지 않는다.
            VideoEncoder::Qsv => vec!["-global_quality:v", q],
            VideoEncoder::Amf if options.codec == VideoCodec::H264 => {
                vec!["-rc", "cqp", "-qp_i", q, "-qp_p", q, "-qp_b", q]
            }
            VideoEncoder::Amf => {
                // av1_amf의 QP는 0~255 범위이며, 측정 결과 CRF의 약 3.2배에서 화질이 같다.
                let qp = (quality * 16 / 5).to_string();
                args.extend(
                    ["-rc", "cqp", "-qp_i", &qp, "-qp_p", &qp].map(str::to_string),
                );
                Vec::new()
            }
        };
        args.extend(quality_args.into_iter().map(str::to_string));
    }

    // QSV 인코더는 yuv420p 입력을 받지 않는다.
    let pix_fmt = match encoder {
        VideoEncoder::Qsv => "nv12",
        _ => PRESET_REENCODE_PIX_FMT,
    };
    args.extend(["-pix_fmt".to_string(), pix_fmt.to_string()]);
    args
}

/// 정밀 재인코딩 병합 FFmpeg 인자 생성. MKV 컨테이너와 Opus(libopus, 96k) 오디오는 고정이다.
pub fn build_reencode_merge_args(
    clips: &[ResolvedExportClip],
    output: &Path,
    options: &ExportConfig,
    encoder: VideoEncoder,
) -> Vec<String> {
    let target_w = ensure_even_dimension(clips[0].metadata.width);
    let target_h = ensure_even_dimension(clips[0].metadata.height);
    let target_fps = if clips[0].metadata.fps.is_finite() && clips[0].metadata.fps > 0.0 {
        clips[0].metadata.fps
    } else {
        30.0
    };
    let has_any_audio = clips.iter().any(|c| c.metadata.has_audio);

    let mut args = vec![
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-progress".to_string(),
        "pipe:1".to_string(),
        "-y".to_string(),
    ];

    for clip in clips {
        args.extend([
            // 클립 시작이 0초가 되도록 옮긴다. 10µs 여유는 시간 단위 반올림으로 첫 프레임이 빠지는 것을 막는다.
            "-itsoffset".to_string(),
            format!("{:.6}", clip.decode_from_sec - clip.start_sec + 0.00001),
            "-ss".to_string(),
            format!("{:.6}", clip.decode_from_sec),
            "-t".to_string(),
            format!("{:.6}", clip.duration_sec()),
            "-i".to_string(),
            clip.source_path.to_string_lossy().into_owned(),
        ]);
    }

    let mut filter_parts = Vec::new();
    let mut concat_inputs = String::new();

    for (idx, clip) in clips.iter().enumerate() {
        let duration = clip.duration_sec();
        // 영상과 소리를 각자의 첫 시각이 아니라 클립 시작(0초)에 맞춰야, 프레임 간격이 불규칙하거나 소리가 늦게 시작하는 원본에서도 어긋나지 않는다.
        filter_parts.push(format!(
            "[{idx}:v:0]scale={target_w}:{target_h}:force_original_aspect_ratio=decrease,pad={target_w}:{target_h}:(ow-iw)/2:(oh-ih)/2:black,fps={target_fps:.6}:start_time=0,trim=duration={duration:.6},format={PRESET_REENCODE_PIX_FMT},setsar=1[v{idx}]"
        ));

        if has_any_audio {
            if clip.metadata.has_audio {
                filter_parts.push(format!(
                    "[{idx}:a:0]aformat=sample_fmts=fltp:sample_rates=48000:channel_layouts=stereo,aresample=async=1:first_pts=0,atrim=duration={duration:.6}[a{idx}]"
                ));
            } else {
                filter_parts.push(format!(
                    "anullsrc=channel_layout=stereo:sample_rate=48000,atrim=duration={duration:.6},asetpts=PTS-STARTPTS[a{idx}]"
                ));
            }
            concat_inputs.push_str(&format!("[v{idx}][a{idx}]"));
        } else {
            concat_inputs.push_str(&format!("[v{idx}]"));
        }
    }

    let n = clips.len();
    if has_any_audio {
        filter_parts.push(format!("{concat_inputs}concat=n={n}:v=1:a=1[vout][aout]"));
    } else {
        filter_parts.push(format!("{concat_inputs}concat=n={n}:v=1:a=0[vout]"));
    }

    args.extend([
        "-filter_complex".to_string(),
        filter_parts.join(";"),
        "-map".to_string(),
        "[vout]".to_string(),
    ]);

    if has_any_audio {
        args.extend(["-map".to_string(), "[aout]".to_string()]);
    }

    args.extend(build_video_encoder_args(options, encoder));

    if has_any_audio {
        args.extend([
            "-c:a".to_string(),
            PRESET_REENCODE_AUDIO_CODEC.to_string(),
            "-b:a".to_string(),
            PRESET_REENCODE_AUDIO_BITRATE.to_string(),
        ]);
    }

    args.extend([
        "-f".to_string(),
        PRESET_REENCODE_CONTAINER.to_string(),
        output.to_string_lossy().into_owned(),
    ]);

    args
}

/// Phase 1 JobRunner 컨텍스트에서 내보내기(병합 또는 개별 컷)를 실행한다.
pub async fn run_export_with_job(
    ctx: &JobContext,
    ffmpeg_bin: &Path,
    clips: &[ResolvedExportClip],
    mode: ExportMode,
    output_dir: &Path,
    use_reencode: bool,
    options: &ExportConfig,
) -> Result<ExportCompletedEvent, JobError> {
    ctx.check_cancelled()?;

    fs::create_dir_all(output_dir).map_err(|source| JobError::TempIo {
        path: output_dir.to_path_buf(),
        source,
    })?;

    let protected_sources: HashSet<PathBuf> = clips.iter().map(|c| c.source_path.clone()).collect();
    let mut reencoder = Reencoder {
        ffmpeg_bin,
        options,
        encoder: options.encoder,
        fallback_notice: None,
    };

    let output_paths = match mode {
        ExportMode::IndividualCuts => {
            execute_individual_cuts(
                ctx,
                ffmpeg_bin,
                clips,
                output_dir,
                &protected_sources,
                use_reencode,
                &mut reencoder,
            )
            .await?
        }
        ExportMode::Merge if use_reencode => vec![
            execute_reencode_merge(ctx, clips, output_dir, &protected_sources, &mut reencoder)
                .await?,
        ],
        ExportMode::Merge => vec![
            execute_lossless_merge(ctx, ffmpeg_bin, clips, output_dir, &protected_sources).await?,
        ],
    };

    Ok(ExportCompletedEvent {
        mode,
        encoding_mode: if use_reencode {
            EncodingMode::ReencodeMkv
        } else {
            EncodingMode::Lossless
        },
        output_paths: output_paths
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        used_reencode: use_reencode,
        fallback_notice: reencoder.fallback_notice,
    })
}

struct Reencoder<'a> {
    ffmpeg_bin: &'a Path,
    options: &'a ExportConfig,
    /// 하드웨어 인코더가 한 번 실패하면 남은 컷도 소프트웨어 인코더로 저장한다.
    encoder: VideoEncoder,
    fallback_notice: Option<String>,
}

impl Reencoder<'_> {
    async fn run(
        &mut self,
        ctx: &JobContext,
        clips: &[ResolvedExportClip],
        output: &Path,
        start_pct: u8,
        end_pct: u8,
        stage: &str,
    ) -> Result<(), JobError> {
        let duration = clips
            .iter()
            .map(ResolvedExportClip::duration_sec)
            .sum::<f64>()
            .max(0.001);
        let args = build_reencode_merge_args(clips, output, self.options, self.encoder);
        let result = run_ffmpeg_with_progress(
            ctx, self.ffmpeg_bin, &args, duration, start_pct, end_pct, stage,
        )
        .await;

        let detail = match result {
            Err(JobError::Subprocess(detail)) if self.encoder != VideoEncoder::Software => detail,
            other => return other,
        };
        self.fallback_notice = Some(describe_encoder_failure(
            self.options.codec,
            self.encoder,
            &detail,
        ));
        self.encoder = VideoEncoder::Software;
        let stage = format!("{stage} 하드웨어 인코더를 사용할 수 없어 소프트웨어 인코더로 전환했습니다.");
        ctx.report_progress(start_pct, &stage);
        let args = build_reencode_merge_args(clips, output, self.options, self.encoder);
        run_ffmpeg_with_progress(
            ctx, self.ffmpeg_bin, &args, duration, start_pct, end_pct, &stage,
        )
        .await
    }
}

fn describe_encoder_failure(codec: VideoCodec, encoder: VideoEncoder, detail: &str) -> String {
    let (label, vendor) = match encoder {
        VideoEncoder::Nvenc => ("NVIDIA NVENC", "NVIDIA"),
        VideoEncoder::Amf => ("AMD AMF", "AMD"),
        VideoEncoder::Qsv => ("Intel QSV", "Intel"),
        VideoEncoder::Software => ("소프트웨어", ""),
    };
    let codec = match codec {
        VideoCodec::H264 => "H.264",
        VideoCodec::Av1 => "AV1",
    };
    let cause: String = detail.lines().next().unwrap_or("").chars().take(300).collect();
    format!(
        "{label} 인코더로 저장하지 못해 소프트웨어 인코더로 저장했습니다. {codec} 인코딩을 지원하는 {vendor} GPU와 최신 드라이버가 필요합니다. 원인: {cause}"
    )
}

async fn execute_individual_cuts(
    ctx: &JobContext,
    ffmpeg_bin: &Path,
    clips: &[ResolvedExportClip],
    output_dir: &Path,
    protected_sources: &HashSet<PathBuf>,
    use_reencode: bool,
    reencoder: &mut Reencoder<'_>,
) -> Result<Vec<PathBuf>, JobError> {
    let total_duration: f64 = clips.iter().map(ResolvedExportClip::duration_sec).sum();
    let safe_total = total_duration.max(0.001);
    let mut completed_duration = 0.0;
    let mut final_paths = Vec::with_capacity(clips.len());
    let total_clips = clips.len();
    let reencoder_pattern = reencoder.options.file_name_pattern.clone();

    for (idx, clip) in clips.iter().enumerate() {
        ctx.check_cancelled()?;
        // 무손실 모드에서는 재인코딩을 허용해도 무손실로 저장할 수 있는 클립은 그대로 복사한다.
        let precise = reencoder.options.mode == EncodingMode::ReencodeMkv;
        let reencode = use_reencode && (precise || clip.copy_range.is_none());
        // 저장하는 동안 같은 이름의 파일이 생겨도 덮어쓰지 않도록 이름은 저장 직전에 다시 정한다.
        let output_path = || {
            build_individual_cut_output_path(
                output_dir,
                clip,
                idx + 1,
                &reencoder_pattern,
                reencode,
                protected_sources,
            )
        };

        let ext = resolve_source_extension(&output_path());
        let temp_output = build_part_path(output_dir, ctx.job_id(), idx, &ext);
        ctx.register_temp_path(temp_output.clone());

        let stage = format!(
            "개별 컷 저장 ({}/{total_clips}): {}",
            idx + 1,
            clip.metadata.file_name
        );
        let base_pct = (5.0 + (completed_duration / safe_total) * 90.0).round() as u8;
        ctx.report_progress(base_pct.clamp(5, 95), &stage);

        let clip_dur = clip.duration_sec();
        let end_pct = (5.0 + ((completed_duration + clip_dur) / safe_total) * 90.0).round() as u8;
        if reencode {
            reencoder
                .run(
                    ctx,
                    std::slice::from_ref(clip),
                    &temp_output,
                    base_pct,
                    end_pct,
                    &stage,
                )
                .await?;
        } else {
            copy_clip(ctx, ffmpeg_bin, clip, &temp_output, base_pct, end_pct, &stage).await?;
        }

        ctx.check_cancelled()?;
        let final_path = output_path();
        commit_output_file(&temp_output, &final_path)?;
        completed_duration += clip_dur;
        final_paths.push(final_path);
    }

    ctx.report_progress(98, "개별 컷 저장을 마무리하는 중...");
    Ok(final_paths)
}

async fn execute_lossless_merge(
    ctx: &JobContext,
    ffmpeg_bin: &Path,
    clips: &[ResolvedExportClip],
    output_dir: &Path,
    protected_sources: &HashSet<PathBuf>,
) -> Result<PathBuf, JobError> {
    // 저장하는 동안 같은 이름의 파일이 생겨도 덮어쓰지 않도록 이름은 저장 직전에 다시 정한다.
    let output_path =
        || build_merged_output_path(output_dir, &clips[0].source_path, false, protected_sources);
    let ext = resolve_source_extension(&output_path());

    if clips.len() == 1 {
        let clip = &clips[0];
        let temp_output = build_part_path(output_dir, ctx.job_id(), 0, &ext);
        ctx.register_temp_path(temp_output.clone());

        let stage = "무손실 영상 자르기 실행 중...";
        ctx.report_progress(5, stage);
        copy_clip(ctx, ffmpeg_bin, clip, &temp_output, 5, 95, stage).await?;
        ctx.check_cancelled()?;
        ctx.report_progress(98, "출력 파일을 저장하는 중...");
        let final_path = output_path();
        commit_output_file(&temp_output, &final_path)?;
        return Ok(final_path);
    }

    fs::create_dir_all(ctx.temp_dir()).map_err(|source| JobError::TempIo {
        path: ctx.temp_dir().to_path_buf(),
        source,
    })?;

    let total_duration: f64 = clips.iter().map(ResolvedExportClip::duration_sec).sum();
    let safe_total = total_duration.max(0.001);
    let mut completed_duration = 0.0;
    let mut segment_paths = Vec::with_capacity(clips.len());
    let total_clips = clips.len();

    for (idx, clip) in clips.iter().enumerate() {
        ctx.check_cancelled()?;
        let seg_path = ctx.temp_dir().join(format!("seg_{idx:03}.{ext}"));
        let stage = format!("무손실 컷 구간 추출 중 ({}/{total_clips})...", idx + 1);
        let start_pct = (5.0 + (completed_duration / safe_total) * 65.0).round() as u8;
        let end_pct =
            (5.0 + ((completed_duration + clip.duration_sec()) / safe_total) * 65.0).round() as u8;
        ctx.report_progress(start_pct.clamp(5, 70), &stage);

        copy_clip(ctx, ffmpeg_bin, clip, &seg_path, start_pct, end_pct, &stage).await?;

        completed_duration += clip.duration_sec();
        segment_paths.push(seg_path);
    }

    ctx.check_cancelled()?;
    let concat_list_content = format_concat_demuxer_list(&segment_paths);
    let list_file = ctx.create_temp_file("concat_list.txt", concat_list_content.as_bytes())?;

    let temp_output = build_part_path(output_dir, ctx.job_id(), 999, &ext);
    ctx.register_temp_path(temp_output.clone());

    let merge_stage = "무손실 스트림 병합(concat) 실행 중...";
    ctx.report_progress(72, merge_stage);
    let concat_args = build_lossless_concat_args(&list_file, &temp_output);
    run_ffmpeg_with_progress(
        ctx,
        ffmpeg_bin,
        &concat_args,
        safe_total,
        72,
        96,
        merge_stage,
    )
    .await?;

    ctx.check_cancelled()?;
    ctx.report_progress(98, "병합 파일을 저장하는 중...");
    let final_path = output_path();
    commit_output_file(&temp_output, &final_path)?;
    Ok(final_path)
}

async fn execute_reencode_merge(
    ctx: &JobContext,
    clips: &[ResolvedExportClip],
    output_dir: &Path,
    protected_sources: &HashSet<PathBuf>,
    reencoder: &mut Reencoder<'_>,
) -> Result<PathBuf, JobError> {
    let temp_output = build_part_path(output_dir, ctx.job_id(), 0, PRESET_REENCODE_EXTENSION);
    ctx.register_temp_path(temp_output.clone());

    let stage = "정밀 재인코딩 병합 중 (MKV)...";
    ctx.report_progress(5, stage);
    reencoder.run(ctx, clips, &temp_output, 5, 96, stage).await?;

    ctx.check_cancelled()?;
    ctx.report_progress(98, "재인코딩 병합 파일을 저장하는 중...");
    let final_path =
        build_merged_output_path(output_dir, &clips[0].source_path, true, protected_sources);
    commit_output_file(&temp_output, &final_path)?;
    Ok(final_path)
}

fn build_part_path(output_dir: &Path, job_id: &str, index: usize, ext: &str) -> PathBuf {
    output_dir.join(format!(".videotool_export_{job_id}_{index:03}.part.{ext}"))
}

fn commit_output_file(temp_output: &Path, final_path: &Path) -> Result<(), JobError> {
    match fs::rename(temp_output, final_path) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(temp_output, final_path).map_err(|source| JobError::TempIo {
                path: final_path.to_path_buf(),
                source,
            })?;
            let _ = fs::remove_file(temp_output);
            Ok(())
        }
    }
}

/// 클립 구간을 재인코딩 없이 그대로 복사한다.
async fn copy_clip(
    ctx: &JobContext,
    ffmpeg_bin: &Path,
    clip: &ResolvedExportClip,
    output: &Path,
    start_pct: u8,
    end_pct: u8,
    stage: &str,
) -> Result<(), JobError> {
    let (seek_sec, until_sec) = clip.copy_range.ok_or_else(|| {
        JobError::Execution(format!(
            "키프레임에서 시작하지 않는 클립은 무손실로 저장할 수 없습니다: {}",
            clip.metadata.file_name
        ))
    })?;
    let args = build_lossless_cut_args(&clip.source_path, seek_sec, until_sec - seek_sec, output);
    run_ffmpeg_with_progress(
        ctx,
        ffmpeg_bin,
        &args,
        clip.duration_sec(),
        start_pct,
        end_pct,
        stage,
    )
    .await
}

async fn run_ffmpeg_with_progress(
    ctx: &JobContext,
    ffmpeg_bin: &Path,
    args: &[String],
    expected_duration_sec: f64,
    start_pct: u8,
    end_pct: u8,
    stage: &str,
) -> Result<(), JobError> {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(args);

    let span = f64::from(end_pct.saturating_sub(start_pct));
    let mut last_pct = start_pct;

    ctx.run_subprocess_with_stdout_lines(cmd, |line| {
        if expected_duration_sec > 0.0 {
            if let Some(out_sec) = parse_ffmpeg_progress_sec(line) {
                let ratio = (out_sec / expected_duration_sec).clamp(0.0, 1.0);
                let pct = (f64::from(start_pct) + ratio * span).round() as u8;
                let clamped = pct.min(end_pct);
                if clamped > last_pct {
                    last_pct = clamped;
                    ctx.report_progress(last_pct, stage);
                }
            }
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{AudioStreamInfo, PlaybackStrategy, ProxyPlan};
    use tempfile::TempDir;

    fn make_resolved_clip(
        path: &str,
        codec: &str,
        width: u32,
        height: u32,
        fps: f64,
        pix_fmt: Option<&str>,
        audio: Option<(&str, u32, u32)>,
        start_sec: f64,
        end_sec: f64,
    ) -> ResolvedExportClip {
        let p = PathBuf::from(path);
        let file_name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("clip.mp4")
            .to_string();
        ResolvedExportClip {
            source_path: p,
            metadata: MediaMetadata {
                id: "m1".to_string(),
                path: path.to_string(),
                file_name,
                file_size_bytes: 1024,
                container_format: "mov,mp4".to_string(),
                duration_sec: end_sec.max(10.0),
                width,
                height,
                fps,
                fps_rational: format!("{fps}/1"),
                video_codec: codec.to_string(),
                pixel_format: pix_fmt.map(str::to_string),
                bitrate_bps: None,
                has_audio: audio.is_some(),
                audio_streams: audio
                    .map(|(ac, sr, ch)| {
                        vec![AudioStreamInfo {
                            index: 1,
                            codec: ac.to_string(),
                            channels: Some(ch),
                            sample_rate_hz: Some(sr),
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
                stream_key: "m1".to_string(),
            },
            start_sec,
            end_sec,
            copy_range: Some((start_sec, end_sec)),
            decode_from_sec: start_sec,
        }
    }

    #[test]
    fn compatibility_passes_for_identical_stream_params() {
        let clips = vec![
            make_resolved_clip(
                "a.mp4",
                "h264",
                1920,
                1080,
                30.0,
                Some("yuv420p"),
                Some(("aac", 48000, 2)),
                0.0,
                5.0,
            ),
            make_resolved_clip(
                "b.mp4",
                "h264",
                1920,
                1080,
                30.01,
                Some("yuv420p"),
                Some(("aac", 48000, 2)),
                1.0,
                4.0,
            ),
        ];

        let report = check_stream_compatibility(&clips, ExportMode::Merge);
        assert!(report.compatible);
        assert!(report.mismatches.is_empty());
    }

    #[test]
    fn compatibility_detects_codec_resolution_fps_pixfmt_and_audio_mismatches() {
        let clips = vec![
            make_resolved_clip(
                "a.mp4",
                "h264",
                1920,
                1080,
                30.0,
                Some("yuv420p"),
                Some(("aac", 48000, 2)),
                0.0,
                5.0,
            ),
            make_resolved_clip(
                "b.mkv",
                "hevc",
                1280,
                720,
                60.0,
                Some("yuv420p10le"),
                Some(("opus", 44100, 1)),
                0.0,
                3.0,
            ),
        ];

        let report = check_stream_compatibility(&clips, ExportMode::Merge);
        assert!(!report.compatible);
        let fields: Vec<&str> = report.mismatches.iter().map(|m| m.field.as_str()).collect();
        assert!(fields.contains(&"비디오 코덱"));
        assert!(fields.contains(&"해상도"));
        assert!(fields.contains(&"프레임레이트(FPS)"));
        assert!(fields.contains(&"픽셀 포맷"));
        assert!(fields.contains(&"오디오 코덱"));
        assert!(fields.contains(&"오디오 샘플 레이트"));
        assert!(fields.contains(&"오디오 채널"));
    }

    #[test]
    fn compatibility_detects_audio_presence_mismatch() {
        let clips = vec![
            make_resolved_clip(
                "with_audio.mp4",
                "h264",
                1280,
                720,
                30.0,
                Some("yuv420p"),
                Some(("aac", 48000, 2)),
                0.0,
                2.0,
            ),
            make_resolved_clip(
                "silent.mp4",
                "h264",
                1280,
                720,
                30.0,
                Some("yuv420p"),
                None,
                0.0,
                2.0,
            ),
        ];

        let report = check_stream_compatibility(&clips, ExportMode::Merge);
        assert!(!report.compatible);
        assert_eq!(report.mismatches.len(), 1);
        assert_eq!(report.mismatches[0].field, "오디오 스트림 유무");
    }

    #[test]
    fn suggests_the_nearest_outer_keyframes_for_clips_starting_off_a_keyframe() {
        let clip = |start_sec: f64, end_sec: f64, copyable: bool| {
            let audio = Some(("aac", 48000, 2));
            let mut clip = make_resolved_clip(
                "a.mp4", "h264", 1920, 1080, 30.0, Some("yuv420p"), audio, start_sec, end_sec,
            );
            clip.metadata.keyframe_timestamps_sec = vec![0.0, 2.0, 4.0, 6.0, 8.0];
            if !copyable {
                clip.copy_range = None;
            }
            clip
        };
        let mut clips = vec![
            clip(2.0, 3.1, true),
            clip(3.1, 4.5, false),
            clip(3.1, 6.0, false),
            clip(8.5, 9.0, false),
        ];
        let ranges = |clips: &[ResolvedExportClip]| -> Vec<_> {
            check_stream_compatibility(clips, ExportMode::Merge)
                .mismatches
                .iter()
                .map(|item| (item.clip_index, item.keyframe_range))
                .collect()
        };
        assert_eq!(
            ranges(&clips),
            [(1, Some((2.0, 6.0))), (2, Some((2.0, 6.0))), (3, Some((8.0, 10.0)))]
        );

        // 형식 불일치와 키프레임을 읽지 못한 클립은 구간을 넓혀 해결할 수 없다.
        clips.truncate(2);
        clips[1].metadata.width = 1280;
        assert_eq!(ranges(&clips), [(1, Some((2.0, 6.0))), (1, None)]);
        clips[1].metadata.width = 1920;
        clips[1].metadata.keyframe_timestamps_sec.clear();
        assert_eq!(ranges(&clips), [(1, None)]);
    }

    #[test]
    fn builds_preset_01_output_filenames_and_avoids_collisions() {
        let temp = TempDir::new().expect("temp dir");
        let protected = HashSet::new();

        let intro_path = Path::new("clips").join("intro.mp4");

        let merged_lossless = build_merged_output_path(
            temp.path(),
            &intro_path,
            false,
            &protected,
        );
        assert_eq!(
            merged_lossless.file_name().and_then(|n| n.to_str()),
            Some("intro_merged.mp4")
        );

        let merged_reencode = build_merged_output_path(
            temp.path(),
            &intro_path,
            true,
            &protected,
        );
        assert_eq!(
            merged_reencode.file_name().and_then(|n| n.to_str()),
            Some("intro_merged.mkv")
        );

        fs::write(&merged_lossless, b"existing").expect("create existing");
        let merged_second = build_merged_output_path(
            temp.path(),
            &intro_path,
            false,
            &protected,
        );
        assert_eq!(
            merged_second.file_name().and_then(|n| n.to_str()),
            Some("intro_merged_1.mp4")
        );

    }

    #[test]
    fn individual_cut_filenames_follow_the_pattern_and_never_reuse_an_existing_name() {
        let temp = TempDir::new().expect("temp dir");
        let mut clip = make_resolved_clip(
            "clips/stream.ts", "h264", 640, 360, 30.0, None, None, 3_725.9, 3_790.0,
        );
        let name = |clip: &ResolvedExportClip, pattern: &str, reencode: bool| {
            build_individual_cut_output_path(temp.path(), clip, 3, pattern, reencode, &HashSet::new())
                .file_name()
                .and_then(|n| n.to_str())
                .expect("file name")
                .to_string()
        };

        let default_pattern = ExportConfig::default().file_name_pattern;
        assert_eq!(name(&clip, &default_pattern, false), "stream_cut_003.ts");
        assert_eq!(name(&clip, &default_pattern, true), "stream_cut_003.mkv");
        assert_eq!(
            name(&clip, "{순번} {시작}-{종료} {원본명}", true),
            "003 010205-010310 stream.mkv"
        );

        // 다른 폴더나 장치를 가리키는 이름도 저장 폴더 안의 일반 파일이 된다.
        for (pattern, expected) in [
            (r#"a<b>c:d"e/f\g|h?i*j"#, "a_b_c_d_e_f_g_h_i_j.mkv"),
            ("../{순번}", ".._003.mkv"),
            ("NUL", "_NUL.mkv"),
            ("com1.{순번}", "_com1.003.mkv"),
            ("comment", "comment.mkv"),
            (" 컷 {순번}. ", "컷 003.mkv"),
            ("..", "_.mkv"),
        ] {
            assert_eq!(name(&clip, pattern, true), expected, "{pattern}");
        }
        let long = name(&clip, &"가".repeat(400), true);
        fs::write(temp.path().join(&long), b"existing").expect("long name is usable");
        assert_ne!(name(&clip, &"가".repeat(400), true), long);

        fs::write(temp.path().join("고정.mkv"), b"existing").expect("write existing");
        assert_eq!(name(&clip, "고정", true), "고정_1.mkv");

        clip.source_path = PathBuf::from("clips/{순번}.mp4");
        assert_eq!(name(&clip, "{원본명}_{순번}", false), "{순번}_003.mp4");
    }

    #[test]
    fn encoder_args_reflect_the_selected_codec_encoder_and_quality() {
        use RateControl::{Bitrate, Quality};
        use VideoCodec::{Av1, H264};
        use VideoEncoder::{Amf, Nvenc, Qsv, Software};

        let clips = [make_resolved_clip(
            "a.mp4", "h264", 1280, 720, 30.0, None, None, 0.0, 2.0,
        )];
        for (codec, encoder, rate_control, expected) in [
            (H264, Software, Quality, "-c:v libx264 -preset fast -crf 18 -pix_fmt yuv420p"),
            (H264, Software, Bitrate, "-c:v libx264 -preset fast -b:v 25M -pix_fmt yuv420p"),
            (Av1, Software, Quality, "-c:v libsvtav1 -preset 8 -crf 40 -pix_fmt yuv420p"),
            (H264, Nvenc, Quality, "-c:v h264_nvenc -preset p5 -rc vbr -cq 18 -b:v 0"),
            (Av1, Nvenc, Quality, "-c:v av1_nvenc -preset p5 -rc vbr -cq 40 -b:v 0"),
            (Av1, Nvenc, Bitrate, "-c:v av1_nvenc -preset p5 -b:v 25M"),
            (H264, Amf, Quality, "-c:v h264_amf -preset balanced -rc cqp -qp_i 18 -qp_p 18 -qp_b 18"),
            (Av1, Amf, Quality, "-c:v av1_amf -preset balanced -rc cqp -qp_i 128 -qp_p 128"),
            (H264, Qsv, Quality, "-c:v h264_qsv -preset medium -global_quality:v 18 -pix_fmt nv12"),
            (Av1, Qsv, Bitrate, "-c:v av1_qsv -preset medium -b:v 25M -pix_fmt nv12"),
        ] {
            let options = ExportConfig {
                codec,
                rate_control,
                h264_quality: 18,
                av1_quality: 40,
                bitrate_mbps: 25,
                ..ExportConfig::default()
            };
            let args = build_reencode_merge_args(&clips, Path::new("o.mkv"), &options, encoder);
            assert!(args.join(" ").contains(expected), "{expected}: {args:?}");
        }
    }

    #[test]
    fn builds_lossless_and_reencode_preset_01_ffmpeg_args() {
        let cut_args = build_lossless_cut_args(
            Path::new("in.mp4"),
            1.5,
            3.25,
            Path::new("out.mp4"),
        );
        assert!(cut_args.windows(2).any(|w| w == ["-c", "copy"]));
        assert!(cut_args.windows(2).any(|w| w == ["-ss", "1.500000"]));
        assert!(cut_args.windows(2).any(|w| w == ["-t", "3.250000"]));

        let list = format_concat_demuxer_list(&[
            PathBuf::from(r"C:\tmp\a's.mp4"),
            PathBuf::from(r"C:\tmp\b.mp4"),
        ]);
        assert!(list.contains("file 'C:/tmp/a'\\''s.mp4'"));
        assert!(list.contains("file 'C:/tmp/b.mp4'"));

        let concat_args =
            build_lossless_concat_args(Path::new("list.txt"), Path::new("merged.mp4"));
        assert!(concat_args.windows(2).any(|w| w == ["-f", "concat"]));
        assert!(concat_args.windows(2).any(|w| w == ["-safe", "0"]));
        assert!(concat_args.windows(2).any(|w| w == ["-c", "copy"]));

        let clips = vec![
            make_resolved_clip(
                "a.mp4",
                "h264",
                1280,
                720,
                30.0,
                Some("yuv420p"),
                Some(("aac", 48000, 2)),
                0.5,
                2.5,
            ),
            make_resolved_clip(
                "b.mkv",
                "hevc",
                640,
                360,
                24.0,
                Some("yuv420p10le"),
                None,
                0.0,
                2.0,
            ),
        ];

        let reencode_args = build_reencode_merge_args(
            &clips,
            Path::new("merged.mkv"),
            &ExportConfig::default(),
            VideoEncoder::Software,
        );
        assert!(reencode_args.windows(2).any(|w| w == ["-c:v", "libx264"]));
        assert!(reencode_args.windows(2).any(|w| w == ["-crf", "21"]));
        assert!(reencode_args.windows(2).any(|w| w == ["-preset", "fast"]));
        assert!(reencode_args.windows(2).any(|w| w == ["-pix_fmt", "yuv420p"]));
        assert!(reencode_args.windows(2).any(|w| w == ["-c:a", "libopus"]));
        assert!(reencode_args.windows(2).any(|w| w == ["-b:a", "96k"]));
        assert!(reencode_args.windows(2).any(|w| w == ["-f", "matroska"]));
        assert!(!reencode_args.iter().any(|a| a == "-movflags"));
        let fc_idx = reencode_args
            .iter()
            .position(|a| a == "-filter_complex")
            .expect("filter_complex present");
        let fc = &reencode_args[fc_idx + 1];
        assert!(fc.contains("anullsrc=channel_layout=stereo:sample_rate=48000"));
        assert!(fc.contains("concat=n=2:v=1:a=1[vout][aout]"));
    }
}
