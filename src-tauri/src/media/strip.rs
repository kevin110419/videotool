//! 타임라인의 썸네일 스트립과 오디오 파형을 만든다.

use super::{proxy, MediaMetadata, RegisteredMedia};
use crate::jobs::{JobContext, JobError, JobKind, JobRunner, JobStatus, NoopEventSink};
use crate::paths::write_atomic;
use serde::Serialize;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

const PEAKS_PER_SEC: u32 = 50;
const PCM_SAMPLE_RATE: u32 = 8_000;
const MIN_INTERVAL_SEC: f64 = 1.0;
const MAX_THUMBNAILS: f64 = 1_200.0;
const TILE_COLUMNS: u32 = 40;
const TILE_HEIGHT: u32 = 72;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineStrip {
    /// 썸네일을 모은 이미지를 `media` 프로토콜로 읽는 키
    pub thumbnails_key: String,
    pub interval_sec: f64,
    pub columns: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub peaks_per_sec: u32,
    /// 구간별 최대 음량(0~128). 오디오가 없으면 비어 있다.
    pub peaks: Vec<u8>,
}

/// 다른 작업을 막지 않도록 작업 실행기를 따로 둔다. 한 번에 한 영상만 처리하고, 새 요청이 오면 이전 생성을 멈춘다.
pub struct StripGenerator {
    runner: JobRunner,
    latest_request: AtomicU64,
}

impl StripGenerator {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self {
            runner: JobRunner::new(cache_dir),
            latest_request: AtomicU64::new(0),
        }
    }

    pub fn shutdown(&self) {
        self.latest_request.fetch_add(1, Ordering::SeqCst);
        self.runner.shutdown();
    }

    /// 캐시에 없으면 만들고, 썸네일 이미지의 경로와 함께 반환한다.
    pub async fn load(
        &self,
        ffmpeg_bin: &Path,
        cache_dir: &Path,
        media: &RegisteredMedia,
    ) -> Result<(PathBuf, TimelineStrip), JobError> {
        let request = self.latest_request.fetch_add(1, Ordering::SeqCst) + 1;
        let cache_key = proxy::source_cache_key(
            &media.source_path,
            media.metadata.file_size_bytes,
            media.modified_epoch_ms,
            "strip",
        );
        let image_path = cache_dir.join("strips").join(format!("{cache_key}.jpg"));
        // 파형을 마지막에 저장하므로 이 파일이 있으면 썸네일도 완성되어 있다.
        let peaks_path = image_path.with_extension("peaks");

        while !peaks_path.is_file() {
            if self.latest_request.load(Ordering::SeqCst) != request {
                return Err(JobError::Cancelled);
            }
            let ffmpeg_bin = ffmpeg_bin.to_path_buf();
            let (media, image, peaks) = (media.clone(), image_path.clone(), peaks_path.clone());
            let started = self.runner.start_job(
                "타임라인 썸네일·파형 생성",
                JobKind::General,
                Arc::new(NoopEventSink),
                move |ctx| {
                    Box::pin(async move { generate(&ctx, &ffmpeg_bin, &media, &image, &peaks).await })
                },
            );
            match started {
                Ok(handle) => match handle.join_handle.await {
                    Ok(done) if done.status == JobStatus::Completed => {}
                    Ok(done) if done.status == JobStatus::Cancelled => {
                        return Err(JobError::Cancelled)
                    }
                    Ok(done) => return Err(JobError::Execution(done.message.unwrap_or_default())),
                    Err(err) => return Err(JobError::Execution(err.to_string())),
                },
                Err(JobError::AlreadyRunning { .. }) => {
                    let _ = self.runner.cancel_active_job();
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(err) => return Err(err),
            }
        }

        let peaks = fs::read(&peaks_path).map_err(|source| temp_io(&peaks_path, source))?;
        let layout = StripLayout::new(&media.metadata);
        let strip = TimelineStrip {
            thumbnails_key: format!("thumbs-{}", media.metadata.id),
            interval_sec: layout.interval_sec,
            columns: TILE_COLUMNS,
            tile_width: layout.tile_width,
            tile_height: TILE_HEIGHT,
            peaks_per_sec: PEAKS_PER_SEC,
            peaks,
        };
        Ok((image_path, strip))
    }
}

#[derive(Debug, PartialEq)]
struct StripLayout {
    interval_sec: f64,
    rows: u32,
    tile_width: u32,
}

impl StripLayout {
    fn new(metadata: &MediaMetadata) -> Self {
        let interval_sec = (metadata.duration_sec / MAX_THUMBNAILS).max(MIN_INTERVAL_SEC);
        let count = (metadata.duration_sec / interval_sec).ceil() as u32;
        let width = TILE_HEIGHT * metadata.width.max(1) / metadata.height.max(1);
        Self {
            interval_sec,
            rows: count / TILE_COLUMNS + 1,
            tile_width: (width & !1).clamp(16, 256),
        }
    }
}

fn build_strip_args(
    source: &Path,
    metadata: &MediaMetadata,
    image: &Path,
    pcm: &Path,
) -> Vec<String> {
    let StripLayout {
        interval_sec,
        rows,
        tile_width: width,
    } = StripLayout::new(metadata);
    let video_filter = format!(
        // 마지막 키프레임 뒤의 칸은 마지막 그림으로 채운다.
        "fps=1/{interval_sec:.6}:start_time=0,tpad=stop=-1:stop_mode=clone,\
         scale={width}:{TILE_HEIGHT}:force_original_aspect_ratio=decrease,\
         pad={width}:{TILE_HEIGHT}:(ow-iw)/2:(oh-ih)/2,tile={TILE_COLUMNS}x{rows}"
    );

    // 재생과 다른 작업에 CPU를 남기도록 스레드 수를 제한하고 키프레임만 디코딩한다.
    let mut args: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]
        .into_iter()
        .chain(["-threads", "2", "-skip_frame", "nokey", "-i"])
        .map(str::to_string)
        .collect();
    args.push(source.to_string_lossy().into_owned());
    args.extend(["-map", "0:v:0", "-vf", &video_filter].map(str::to_string));
    args.extend(["-frames:v", "1", "-q:v", "5", "-update", "1"].map(str::to_string));
    args.push(image.to_string_lossy().into_owned());

    if metadata.has_audio {
        let audio_filter = format!("aresample={PCM_SAMPLE_RATE}:async=1:first_pts=0");
        args.extend(["-map", "0:a:0", "-af", &audio_filter].map(str::to_string));
        args.extend(["-ac", "1", "-f", "s8"].map(str::to_string));
        args.push(pcm.to_string_lossy().into_owned());
    }
    args
}

async fn generate(
    ctx: &JobContext,
    ffmpeg_bin: &Path,
    media: &RegisteredMedia,
    image_path: &Path,
    peaks_path: &Path,
) -> Result<(), JobError> {
    let strips_dir = image_path.parent().unwrap_or(Path::new("."));
    for dir in [ctx.temp_dir(), strips_dir] {
        fs::create_dir_all(dir).map_err(|source| temp_io(dir, source))?;
    }
    let temp_image = ctx.temp_dir().join("thumbnails.jpg");
    let pcm = ctx.temp_dir().join("audio.s8");

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(build_strip_args(
        &media.source_path,
        &media.metadata,
        &temp_image,
        &pcm,
    ));
    ctx.run_subprocess_with_stdout_lines(cmd, |_| {}).await?;

    let peaks = if media.metadata.has_audio {
        read_peaks(&pcm).map_err(|source| temp_io(&pcm, source))?
    } else {
        Vec::new()
    };
    fs::rename(&temp_image, image_path).map_err(|source| temp_io(image_path, source))?;
    write_atomic(peaks_path, &peaks).map_err(|source| temp_io(peaks_path, source))
}

fn read_peaks(pcm: &Path) -> io::Result<Vec<u8>> {
    let samples_per_peak = u64::from(PCM_SAMPLE_RATE / PEAKS_PER_SEC);
    let mut reader = BufReader::with_capacity(1 << 20, File::open(pcm)?);
    let mut peaks = Vec::new();
    let mut block = Vec::new();
    loop {
        block.clear();
        if reader.by_ref().take(samples_per_peak).read_to_end(&mut block)? == 0 {
            return Ok(peaks);
        }
        let peak = block.iter().map(|&b| (b as i8).unsigned_abs()).max();
        peaks.push(peak.unwrap_or(0));
    }
}

fn temp_io(path: &Path, source: io::Error) -> JobError {
    JobError::TempIo {
        path: path.to_path_buf(),
        source,
    }
}
