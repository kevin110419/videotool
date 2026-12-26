use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use videotool_lib::config::ExportConfig;
use videotool_lib::jobs::{JobError, JobKind, JobRunner, JobStatus, NoopEventSink};
use videotool_lib::media::export::{
    check_stream_compatibility, resolve_export_clips, run_export_with_job, EncodingMode,
    ExportCompletedEvent, ExportCutClip, ExportMode, RateControl, ResolvedExportClip, VideoCodec,
    VideoEncoder,
};
use videotool_lib::media::strip::StripGenerator;
use videotool_lib::media::{ffprobe, resolve_ffmpeg_tools, FfmpegTools, MediaRegistry};
use videotool_lib::paths::AppPaths;

fn find_local_ffmpeg() -> Option<FfmpegTools> {
    let paths = AppPaths::resolve_default().ok()?;
    resolve_ffmpeg_tools(&paths.runtimes_dir, None).ok()
}

/// 2초마다 소리가 켜지고 꺼지는 영상을 만든다. 키프레임은 1초 간격이다.
fn generate_video(ffmpeg: &Path, out: &Path, size: &str, dur: u32, with_audio: bool) {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=size={size}:rate=30:duration={dur}"));
    if with_audio {
        cmd.args(["-f", "lavfi", "-i"]).arg(format!(
            "aevalsrc='0.8*sin(2*PI*440*t)*lt(mod(t\\,4)\\,2)':s=48000:d={dur}"
        ));
    }
    let status = cmd
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"])
        .args(["-g", "30", "-c:a", "aac"])
        .arg(out)
        .status()
        .expect("generate video");
    assert!(status.success());
}

async fn register(tools: &FfmpegTools, registry: &MediaRegistry, path: &Path) -> String {
    let probed = ffprobe::probe_media_file(&tools.ffprobe, path)
        .await
        .expect("probe");
    registry
        .register_or_update(path.to_path_buf(), probed.modified_epoch_ms, probed.metadata)
        .id
}

/// 0~1초와 2~4초의 컷. 둘 다 키프레임에서 시작해 무손실로 저장할 수 있다.
async fn resolve_two_cuts(tools: &FfmpegTools, source: &Path) -> Vec<ResolvedExportClip> {
    let registry = MediaRegistry::new();
    let media_id = register(tools, &registry, source).await;
    let cuts = [(0.0, 1.0), (2.0, 4.0)].map(|(start_sec, end_sec)| ExportCutClip {
        media_id: media_id.clone(),
        start_sec,
        end_sec,
    });
    let clips = resolve_export_clips(&registry, &tools.ffmpeg, &cuts)
        .await
        .expect("resolve");
    assert!(check_stream_compatibility(&clips, ExportMode::Merge).compatible);
    clips
}

async fn run_export(
    tools: &FfmpegTools,
    clips: &[ResolvedExportClip],
    mode: ExportMode,
    out_dir: &Path,
    options: ExportConfig,
) -> ExportCompletedEvent {
    let runner = JobRunner::new(out_dir.join("cache"));
    let (ffmpeg, clips, out_dir) = (tools.ffmpeg.clone(), clips.to_vec(), out_dir.to_path_buf());
    let slot = Arc::new(Mutex::new(None));
    let slot_c = slot.clone();
    let reencode = options.mode == EncodingMode::ReencodeMkv;
    let handle = runner
        .start_job("저장", JobKind::General, Arc::new(NoopEventSink), move |ctx| {
            Box::pin(async move {
                let completed = run_export_with_job(
                    &ctx, &ffmpeg, &clips, mode, &out_dir, reencode, &options,
                )
                .await?;
                *slot_c.lock().unwrap() = Some(completed);
                Ok(())
            })
        })
        .expect("start export");
    let done = handle.join_handle.await.expect("join");
    assert_eq!(done.status, JobStatus::Completed, "{done:?}");
    let completed = slot.lock().unwrap().take();
    completed.expect("completed event")
}

fn precise(codec: VideoCodec, encoder: VideoEncoder) -> ExportConfig {
    ExportConfig {
        mode: EncodingMode::ReencodeMkv,
        codec,
        encoder,
        ..ExportConfig::default()
    }
}

#[tokio::test]
async fn precise_mode_reencodes_cuts_that_could_be_copied() {
    let Some(tools) = find_local_ffmpeg() else {
        return;
    };
    let temp = TempDir::new().expect("temp dir");
    let source = temp.path().join("talk.mp4");
    generate_video(&tools.ffmpeg, &source, "640x360", 5, true);
    let clips = resolve_two_cuts(&tools, &source).await;

    let bitrate = ExportConfig {
        rate_control: RateControl::Bitrate,
        bitrate_mbps: 2,
        file_name_pattern: "{순번}_{시작}_{종료}".to_string(),
        ..precise(VideoCodec::H264, VideoEncoder::Software)
    };
    let (cuts_dir, merge_dir) = (temp.path().join("cuts"), temp.path().join("merge"));
    let (cuts, merged) = tokio::join!(
        run_export(&tools, &clips, ExportMode::IndividualCuts, &cuts_dir, bitrate),
        run_export(
            &tools,
            &clips,
            ExportMode::Merge,
            &merge_dir,
            precise(VideoCodec::Av1, VideoEncoder::Software),
        ),
    );

    let names: Vec<_> = cuts
        .output_paths
        .iter()
        .map(|path| Path::new(path).file_name().unwrap().to_str().unwrap())
        .collect();
    assert_eq!(names, ["001_000000_000001.mkv", "002_000002_000004.mkv"]);
    assert_eq!(merged.fallback_notice, None);

    for (path, codec, duration) in [
        (&cuts.output_paths[0], "h264", 1.0),
        (&cuts.output_paths[1], "h264", 2.0),
        (&merged.output_paths[0], "av1", 3.0),
    ] {
        let saved = ffprobe::probe_media_file(&tools.ffprobe, Path::new(path))
            .await
            .expect("probe output")
            .metadata;
        assert!(saved.container_format.contains("matroska"));
        assert_eq!(saved.video_codec, codec);
        assert_eq!(saved.audio_streams[0].codec, "opus");
        assert!((saved.duration_sec - duration).abs() < 0.1, "{saved:?}");
    }
}

#[tokio::test]
async fn unusable_hardware_encoder_falls_back_to_software_with_a_reason() {
    let Some(tools) = find_local_ffmpeg() else {
        return;
    };
    let temp = TempDir::new().expect("temp dir");
    let source = temp.path().join("tiny.mp4");
    // NVENC와 AMF의 최소 해상도보다 작아 GPU가 있는 PC에서도 하드웨어 인코딩이 실패한다.
    generate_video(&tools.ffmpeg, &source, "64x64", 5, true);
    let clips = resolve_two_cuts(&tools, &source).await;

    for (encoder, label) in [
        (VideoEncoder::Nvenc, "NVIDIA NVENC"),
        (VideoEncoder::Amf, "AMD AMF"),
    ] {
        let saved = run_export(
            &tools,
            &clips,
            ExportMode::IndividualCuts,
            &temp.path().join(label),
            precise(VideoCodec::H264, encoder),
        )
        .await;
        let notice = saved.fallback_notice.expect("fallback notice");
        assert!(notice.contains(label) && notice.contains("소프트웨어"), "{notice}");
        assert!(notice.split("원인: ").nth(1).is_some_and(|cause| !cause.is_empty()), "{notice}");
        assert_eq!(saved.output_paths.len(), 2);
        for path in &saved.output_paths {
            let probed = ffprobe::probe_media_file(&tools.ffprobe, Path::new(path)).await;
            assert_eq!(probed.expect("probe output").metadata.video_codec, "h264");
        }
    }
}

#[tokio::test]
async fn files_created_while_exporting_are_not_overwritten() {
    let Some(tools) = find_local_ffmpeg() else {
        return;
    };
    let temp = TempDir::new().expect("temp dir");
    let source = temp.path().join("talk.mp4");
    generate_video(&tools.ffmpeg, &source, "1280x720", 5, false);
    let clips = resolve_two_cuts(&tools, &source).await;

    for (mode, name, renamed) in [
        (ExportMode::Merge, "talk_merged.mkv", "talk_merged_1.mkv"),
        (ExportMode::IndividualCuts, "talk_cut_001.mkv", "talk_cut_001_1.mkv"),
    ] {
        let out_dir = temp.path().join(name);
        let other_program = async {
            let is_part = |entry: fs::DirEntry| entry.file_name().to_string_lossy().contains(".part.");
            while !fs::read_dir(&out_dir).is_ok_and(|dir| dir.flatten().any(is_part)) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            fs::write(out_dir.join(name), b"other").expect("write other file");
        };
        let options = precise(VideoCodec::H264, VideoEncoder::Software);
        let (saved, ()) = tokio::join!(
            run_export(&tools, &clips, mode, &out_dir, options),
            other_program
        );
        assert!(saved.output_paths[0].ends_with(renamed), "{:?}", saved.output_paths);
        assert_eq!(fs::read(out_dir.join(name)).expect("other file"), b"other");
    }
}

#[tokio::test]
async fn timeline_strip_matches_the_source_and_never_blocks_other_jobs() {
    let Some(tools) = find_local_ffmpeg() else {
        return;
    };
    let temp = TempDir::new().expect("temp dir");
    let cache_dir = temp.path().join("cache");
    let registry = MediaRegistry::new();
    let mut media = Vec::new();
    for (name, size, dur, audio) in [
        ("long.mp4", "1280x720", 90, true),
        ("portrait.mp4", "360x640", 8, true),
        ("silent.mp4", "640x360", 8, false),
    ] {
        let path = temp.path().join(name);
        generate_video(&tools.ffmpeg, &path, size, dur, audio);
        let id = register(&tools, &registry, &path).await;
        media.push(registry.get(&id).expect("registered"));
    }
    let [long, portrait, silent] = &media[..] else {
        unreachable!()
    };
    let strips = StripGenerator::new(cache_dir.clone());
    let load = |media| strips.load(&tools.ffmpeg, &cache_dir, media);

    // 다른 영상을 요청하면 이전 생성은 취소되고, 작업 실행기는 계속 비어 있다.
    let main_runner = JobRunner::new(cache_dir.clone());
    let (cancelled, loaded, other_job) = tokio::join!(
        load(long),
        async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            load(portrait).await
        },
        async {
            tokio::time::sleep(Duration::from_millis(60)).await;
            let sink = Arc::new(NoopEventSink);
            let job = main_runner.start_job("다른 작업", JobKind::General, sink, |_| {
                Box::pin(async { Ok(()) })
            });
            job.expect("main runner is free").join_handle.await.expect("join")
        }
    );
    assert!(matches!(cancelled, Err(JobError::Cancelled)), "{cancelled:?}");
    assert_eq!(other_job.status, JobStatus::Completed);

    let (image, strip) = loaded.expect("portrait strip");
    assert_eq!((strip.interval_sec, strip.tile_width, strip.tile_height), (1.0, 40, 72));
    assert_eq!(image_size(&tools, &image).await, (40 * strip.columns, 72));
    let peaks_per_sec = strip.peaks_per_sec as usize;
    assert!(strip.peaks.len().abs_diff(8 * peaks_per_sec) <= 3, "{}", strip.peaks.len());
    for (sec, peak) in strip.peaks.iter().step_by(peaks_per_sec / 2).enumerate() {
        let position = sec as f64 / 2.0;
        // 소리가 바뀌는 경계는 AAC 인코딩으로 번지므로 건너뛴다.
        if position % 2.0 != 0.0 {
            assert_eq!(*peak > 60, position % 4.0 < 2.0, "{position}초: {peak}");
        }
    }

    // 만든 결과는 원본 없이도 다시 읽을 수 있다.
    let modified = fs::metadata(&image).unwrap().modified().unwrap();
    assert_eq!(load(portrait).await.expect("cached").1, strip);
    assert_eq!(fs::metadata(&image).unwrap().modified().unwrap(), modified);

    let (_, silent_strip) = load(silent).await.expect("silent strip");
    assert!(silent_strip.peaks.is_empty());

    let (image, long_strip) = load(long).await.expect("long strip after cancel");
    assert_eq!(image_size(&tools, &image).await, (128 * long_strip.columns, 72 * 3));
    let leftovers: Vec<PathBuf> = fs::read_dir(cache_dir.join("jobs"))
        .map(|dir| dir.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    strips.shutdown();
}

async fn image_size(tools: &FfmpegTools, image: &Path) -> (u32, u32) {
    let probed = ffprobe::probe_media_file(&tools.ffprobe, image)
        .await
        .expect("probe image");
    (probed.metadata.width, probed.metadata.height)
}
