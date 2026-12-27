use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use videotool_lib::config::ExportConfig;
use videotool_lib::jobs::{
    JobEventSink, JobKind, JobRunner, JobSnapshot, JobStatus, NoopEventSink,
};
use videotool_lib::media::downloader::{
    download_and_install_ffmpeg_with_job, FfmpegDownloadSource,
};
use videotool_lib::media::export::{
    check_stream_compatibility, resolve_export_clips, run_export_with_job, ExportCutClip,
    ExportMode, ResolvedExportClip,
};
use videotool_lib::media::{ffprobe, resolve_ffmpeg_tools, FfmpegTools, MediaRegistry};
use videotool_lib::paths::AppPaths;

struct RecordingSink {
    events: Mutex<Vec<JobSnapshot>>,
}

impl RecordingSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
        })
    }

    fn all(&self) -> Vec<JobSnapshot> {
        self.events.lock().expect("events").clone()
    }
}

impl JobEventSink for RecordingSink {
    fn emit(&self, snapshot: JobSnapshot) {
        self.events.lock().expect("events").push(snapshot);
    }
}

fn find_local_ffmpeg(fallback_dir: &Path) -> Option<FfmpegTools> {
    if let Ok(paths) = AppPaths::resolve_default() {
        if let Ok(tools) = resolve_ffmpeg_tools(&paths.runtimes_dir, None) {
            return Some(tools);
        }
    }
    resolve_ffmpeg_tools(fallback_dir, None).ok()
}

fn hash_file_fnv1a(path: &Path) -> (u64, u64) {
    let mut file = File::open(path).expect("open for hash");
    let mut buf = vec![0u8; 256 * 1024];
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut total_bytes: u64 = 0;
    loop {
        let n = file.read(&mut buf).expect("read chunk");
        if n == 0 {
            break;
        }
        total_bytes += n as u64;
        for &b in &buf[..n] {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    (total_bytes, hash)
}

fn generate_h264_aac_mp4(ffmpeg: &Path, out: &Path, size: &str, fps: u32, dur: u32, freq: u32) {
    let status = Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc2=size={size}:rate={fps}:duration={dur}"),
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency={freq}:sample_rate=48000:duration={dur}"),
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &fps.to_string(),
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-movflags",
            "+faststart",
        ])
        .arg(out)
        .status()
        .expect("generate sample mp4");
    assert!(status.success(), "sample mp4 generation failed");
}

#[tokio::test]
async fn real_single_cut_individual_and_multi_clip_lossless_merge_verified_by_ffprobe() {
    let temp = TempDir::new().expect("temp dir");
    let Some(tools) = find_local_ffmpeg(temp.path()) else {
        return;
    };

    let clip_a = temp.path().join("intro.mp4");
    let clip_b = temp.path().join("outro.mp4");
    generate_h264_aac_mp4(&tools.ffmpeg, &clip_a, "640x360", 30, 4, 440);
    generate_h264_aac_mp4(&tools.ffmpeg, &clip_b, "640x360", 30, 4, 660);

    let hash_a_before = hash_file_fnv1a(&clip_a);
    let hash_b_before = hash_file_fnv1a(&clip_b);

    let registry = MediaRegistry::new();
    let probed_a = ffprobe::probe_media_file(&tools.ffprobe, &clip_a)
        .await
        .expect("probe a");
    let probed_b = ffprobe::probe_media_file(&tools.ffprobe, &clip_b)
        .await
        .expect("probe b");
    let reg_a = registry.register_or_update(clip_a.clone(), probed_a.modified_epoch_ms, probed_a.metadata);
    let reg_b = registry.register_or_update(clip_b.clone(), probed_b.modified_epoch_ms, probed_b.metadata);

    let cut_clips = vec![
        ExportCutClip {
            media_id: reg_a.id.clone(),
            start_sec: 0.0,
            end_sec: 2.0,
        },
        ExportCutClip {
            media_id: reg_b.id.clone(),
            start_sec: 1.0,
            end_sec: 3.0,
        },
    ];

    let resolved = resolve_export_clips(&registry, &tools.ffmpeg, &cut_clips)
        .await
        .expect("resolve clips");
    let compat = check_stream_compatibility(&resolved, ExportMode::Merge);
    assert!(compat.compatible, "identical clips must be compatible");

    let cache_dir = temp.path().join("cache");
    let output_dir = temp.path().join("exports");
    let runner = JobRunner::new(cache_dir);

    // 1) 개별 컷 일괄 내보내기
    let sink_ind = RecordingSink::new();
    let ffmpeg_ind = tools.ffmpeg.clone();
    let resolved_ind = resolved.clone();
    let out_ind = output_dir.clone();
    let result_slot = Arc::new(Mutex::new(None));
    let slot_clone = result_slot.clone();

    let handle = runner
        .start_job("개별 컷 테스트", JobKind::General, sink_ind.clone(), move |ctx| {
            Box::pin(async move {
                let completed = run_export_with_job(
                    &ctx,
                    &ffmpeg_ind,
                    &resolved_ind,
                    ExportMode::IndividualCuts,
                    &out_ind,
                    false,
                    &ExportConfig::default(),
                )
                .await?;
                *slot_clone.lock().unwrap() = Some(completed);
                Ok(())
            })
        })
        .expect("start individual export");

    let final_snap = handle.join_handle.await.expect("join");
    assert_eq!(final_snap.status, JobStatus::Completed);
    assert!(sink_ind.all().iter().any(|e| e.progress >= 5 && e.progress < 100));

    let completed_ind = result_slot.lock().unwrap().clone().expect("completed event");
    assert_eq!(completed_ind.output_paths.len(), 2);
    assert!(completed_ind.output_paths[0].ends_with("intro_cut_001.mp4"));
    assert!(completed_ind.output_paths[1].ends_with("outro_cut_002.mp4"));

    for p in &completed_ind.output_paths {
        let probed = ffprobe::probe_media_file(&tools.ffprobe, Path::new(p))
            .await
            .expect("ffprobe cut output");
        assert_eq!(probed.metadata.width, 640);
        assert_eq!(probed.metadata.height, 360);
        assert_eq!(probed.metadata.video_codec, "h264");
        assert!(probed.metadata.has_audio);
        assert!(probed.metadata.duration_sec >= 1.5);
    }

    // 2) 복수 파일/컷 무손실 병합 내보내기
    let sink_merge = RecordingSink::new();
    let ffmpeg_merge = tools.ffmpeg.clone();
    let resolved_merge = resolved.clone();
    let out_merge = output_dir.clone();
    let merge_slot = Arc::new(Mutex::new(None));
    let merge_slot_clone = merge_slot.clone();

    let handle = runner
        .start_job("무손실 병합 테스트", JobKind::General, sink_merge.clone(), move |ctx| {
            Box::pin(async move {
                let completed = run_export_with_job(
                    &ctx,
                    &ffmpeg_merge,
                    &resolved_merge,
                    ExportMode::Merge,
                    &out_merge,
                    false,
                    &ExportConfig::default(),
                )
                .await?;
                *merge_slot_clone.lock().unwrap() = Some(completed);
                Ok(())
            })
        })
        .expect("start merge export");

    let final_snap = handle.join_handle.await.expect("join");
    assert_eq!(final_snap.status, JobStatus::Completed);
    let completed_merge = merge_slot.lock().unwrap().clone().expect("merge completed");
    assert!(!completed_merge.used_reencode);
    assert_eq!(completed_merge.output_paths.len(), 1);
    assert!(completed_merge.output_paths[0].ends_with("intro_merged.mp4"));

    let probed_merged = ffprobe::probe_media_file(&tools.ffprobe, Path::new(&completed_merge.output_paths[0]))
        .await
        .expect("ffprobe merged output");
    assert_eq!(probed_merged.metadata.width, 640);
    assert_eq!(probed_merged.metadata.height, 360);
    assert_eq!(probed_merged.metadata.video_codec, "h264");
    assert!(probed_merged.metadata.has_audio);
    assert!(probed_merged.metadata.duration_sec >= 3.5);

    // 원본 비파괴 확인
    assert_eq!(hash_file_fnv1a(&clip_a), hash_a_before);
    assert_eq!(hash_file_fnv1a(&clip_b), hash_b_before);
    println!(
        "Phase 3 lossless export verified: individual=2, merged_duration={:.2}s",
        probed_merged.metadata.duration_sec
    );
}

#[tokio::test]
async fn real_incompatible_streams_detected_and_reencoded_with_preset_01_mkv() {
    let temp = TempDir::new().expect("temp dir");
    let Some(tools) = find_local_ffmpeg(temp.path()) else {
        return;
    };

    let src_a = temp.path().join("first.mp4");
    let src_b = temp.path().join("second.mkv");
    generate_h264_aac_mp4(&tools.ffmpeg, &src_a, "640x360", 30, 2, 440);

    // 이종 해상도(320x240), 이종 FPS(24), 이종 코덱(mpeg4), 무음 MKV
    let status = Command::new(&tools.ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=24:duration=2",
            "-c:v",
            "mpeg4",
            "-q:v",
            "5",
        ])
        .arg(&src_b)
        .status()
        .expect("generate incompatible mkv");
    assert!(status.success(), "incompatible mkv generation failed");

    let registry = MediaRegistry::new();
    let probed_a = ffprobe::probe_media_file(&tools.ffprobe, &src_a)
        .await
        .expect("probe a");
    let probed_b = ffprobe::probe_media_file(&tools.ffprobe, &src_b)
        .await
        .expect("probe b");
    let reg_a = registry.register_or_update(src_a.clone(), probed_a.modified_epoch_ms, probed_a.metadata);
    let reg_b = registry.register_or_update(src_b.clone(), probed_b.modified_epoch_ms, probed_b.metadata);

    let resolved = resolve_export_clips(
        &registry,
        &tools.ffmpeg,
        &[
            ExportCutClip {
                media_id: reg_a.id,
                start_sec: 0.0,
                end_sec: 2.0,
            },
            ExportCutClip {
                media_id: reg_b.id,
                start_sec: 0.0,
                end_sec: 2.0,
            },
        ],
    )
    .await
    .expect("resolve");

    let report = check_stream_compatibility(&resolved, ExportMode::Merge);
    assert!(!report.compatible);
    assert!(report.mismatches.iter().any(|m| m.field == "비디오 코덱"));
    assert!(report.mismatches.iter().any(|m| m.field == "해상도"));
    assert!(report.mismatches.iter().any(|m| m.field == "오디오 스트림 유무"));

    // PRESET-01 정밀 재인코딩 전환 실행
    let output_dir = temp.path().join("exports_reencode");
    let runner = JobRunner::new(temp.path().join("cache"));
    let ffmpeg = tools.ffmpeg.clone();
    let out_dir_clone = output_dir.clone();
    let result_slot = Arc::new(Mutex::new(None));
    let slot_clone = result_slot.clone();

    let handle = runner
        .start_job("정밀 재인코딩 병합", JobKind::General, Arc::new(NoopEventSink), move |ctx| {
            Box::pin(async move {
                let completed = run_export_with_job(
                    &ctx,
                    &ffmpeg,
                    &resolved,
                    ExportMode::Merge,
                    &out_dir_clone,
                    true,
                    &ExportConfig::default(),
                )
                .await?;
                *slot_clone.lock().unwrap() = Some(completed);
                Ok(())
            })
        })
        .expect("start reencode merge");

    let final_snap = handle.join_handle.await.expect("join");
    assert_eq!(final_snap.status, JobStatus::Completed, "snapshot: {final_snap:?}");

    let completed = result_slot.lock().unwrap().clone().expect("completed");
    assert!(completed.used_reencode);
    assert_eq!(completed.output_paths.len(), 1);
    assert!(completed.output_paths[0].ends_with("first_merged.mkv"));

    let probed_out = ffprobe::probe_media_file(&tools.ffprobe, Path::new(&completed.output_paths[0]))
        .await
        .expect("ffprobe reencoded mkv");
    assert!(probed_out.metadata.container_format.contains("matroska"));
    assert_eq!(probed_out.metadata.video_codec, "h264");
    assert_eq!(probed_out.metadata.pixel_format.as_deref(), Some("yuv420p"));
    assert_eq!(probed_out.metadata.width, 640);
    assert_eq!(probed_out.metadata.height, 360);
    assert!(probed_out.metadata.has_audio);
    assert_eq!(probed_out.metadata.audio_streams[0].codec, "opus");
    assert!(probed_out.metadata.duration_sec >= 3.5);
    println!(
        "Phase 3 PRESET-01 reencode verified: {}x{} {} / {} ({:.2}s)",
        probed_out.metadata.width,
        probed_out.metadata.height,
        probed_out.metadata.video_codec,
        probed_out.metadata.audio_streams[0].codec,
        probed_out.metadata.duration_sec
    );
}

/// 프레임 번호를 밝고 어두운 막대 10개(2진수)로 그려, 재인코딩한 뒤에도 어떤 원본 프레임인지 읽을 수 있게 한다.
const FRAME_NUMBER_BARS: &str =
    "geq=lum='if(gt(mod(floor(N/pow(2,floor(X/32))),2),0.5),220,30)':cb=128:cr=128";

/// 30fps, 12초, 키프레임 60프레임 간격, B-프레임이 있는 H.264 + AAC 원본을 만든다.
fn generate_numbered_video(ffmpeg: &Path, out: &Path, extra_filter: &str) {
    let status = Command::new(ffmpeg)
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!(
            "color=black:size=320x64:rate=30:duration=12,{FRAME_NUMBER_BARS}{extra_filter}"
        ))
        .args(["-f", "lavfi", "-i", "sine=sample_rate=48000:duration=12"])
        .args(["-c:v", "libx264", "-g", "60", "-sc_threshold", "0", "-bf", "2"])
        .args(["-pix_fmt", "yuv420p", "-c:a", "aac"])
        .arg(out)
        .status()
        .expect("generate numbered video");
    assert!(status.success(), "numbered video generation failed");
}

fn read_frame_numbers(ffmpeg: &Path, path: &Path) -> Vec<u32> {
    let output = Command::new(ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-vf", "scale=10:1:flags=area,format=gray"])
        .args(["-fps_mode", "passthrough", "-f", "rawvideo", "-"])
        .output()
        .expect("read frame numbers");
    output
        .stdout
        .chunks(10)
        .map(|bars| {
            bars.iter()
                .enumerate()
                .map(|(bit, luma)| u32::from(*luma > 125) << bit)
                .sum()
        })
        .collect()
}

/// 파일 시작부터 첫 비디오 프레임까지의 시간(초). TS에서는 0이 아니다.
fn first_frame_offset_sec(ffprobe: &Path, path: &Path) -> f64 {
    let output = Command::new(ffprobe)
        .args(["-v", "error", "-select_streams", "v:0", "-of", "csv=p=0"])
        .args(["-show_entries", "stream=start_time:format=start_time"])
        .arg(path)
        .output()
        .expect("read start times");
    let times: Vec<f64> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect();
    // FFprobe 버전에 따라 TS의 스트림 시작 시각이 두 번 출력되며, 파일 시작 시각은 항상 마지막이다.
    times[0] - times[times.len() - 1]
}

async fn run_export(
    tools: &FfmpegTools,
    clips: &[ResolvedExportClip],
    mode: ExportMode,
    use_reencode: bool,
    dir: &Path,
) -> (JobStatus, Vec<String>) {
    let runner = JobRunner::new(dir.join("cache"));
    let (ffmpeg, clips, out_dir) = (tools.ffmpeg.clone(), clips.to_vec(), dir.join("out"));
    let outputs = Arc::new(Mutex::new(Vec::new()));
    let outputs_slot = outputs.clone();
    let handle = runner
        .start_job("컷 저장", JobKind::General, Arc::new(NoopEventSink), move |ctx| {
            Box::pin(async move {
                let options = ExportConfig::default();
                let completed = run_export_with_job(
                    &ctx, &ffmpeg, &clips, mode, &out_dir, use_reencode, &options,
                )
                .await?;
                *outputs_slot.lock().unwrap() = completed.output_paths;
                Ok(())
            })
        })
        .expect("start export");
    let status = handle.join_handle.await.expect("join export").status;
    let outputs = outputs.lock().unwrap().clone();
    (status, outputs)
}

#[tokio::test]
async fn saved_cuts_never_contain_deleted_frames() {
    let temp = TempDir::new().expect("temp dir");
    let Some(tools) = find_local_ffmpeg(temp.path()) else {
        return;
    };
    let mp4 = temp.path().join("talk.mp4");
    generate_numbered_video(&tools.ffmpeg, &mp4, "");

    // 컨테이너마다 FFmpeg가 탐색하는 위치가 다르다.
    for ext in ["mp4", "mkv", "ts"] {
        let dir = temp.path().join(ext);
        fs::create_dir_all(&dir).expect("container dir");
        let source = dir.join(format!("talk.{ext}"));
        let status = Command::new(&tools.ffmpeg)
            .args(["-v", "error", "-i"])
            .arg(&mp4)
            .args(["-c", "copy"])
            .arg(&source)
            .status()
            .expect("remux");
        assert!(status.success());

        let registry = MediaRegistry::new();
        let mut probed = ffprobe::probe_media_file(&tools.ffprobe, &source)
            .await
            .expect("probe");
        probed.metadata.keyframe_timestamps_sec =
            ffprobe::probe_keyframes(&tools.ffprobe, &source)
                .await
                .expect("keyframes");
        let media_id = registry
            .register_or_update(source.clone(), probed.modified_epoch_ms, probed.metadata)
            .id;
        let offset = first_frame_offset_sec(&tools.ffprobe, &source);
        // 재생 헤드가 프레임 중간에 있어도 그 프레임부터 잘라야 한다.
        let clip = |from: u32, to: u32| ExportCutClip {
            media_id: media_id.clone(),
            start_sec: if from == 0 { 0.0 } else { offset + (f64::from(from) + 0.5) / 30.0 },
            end_sec: offset + (f64::from(to) + 0.5) / 30.0,
        };
        let frames = |path: &str| read_frame_numbers(&tools.ffmpeg, Path::new(path));

        // 1) 두 클립 모두 키프레임(0, 120)에서 시작: 무손실로 저장하고, 끝에서만 최대 2프레임이 빠질 수 있다.
        let on_keyframes = resolve_export_clips(
            &registry,
            &tools.ffmpeg,
            &[clip(0, 100), clip(120, 201)],
        )
        .await
        .expect("resolve keyframe cuts");
        for mode in [ExportMode::Merge, ExportMode::IndividualCuts] {
            assert!(check_stream_compatibility(&on_keyframes, mode).compatible, "{ext}");
        }
        let (status, outputs) =
            run_export(&tools, &on_keyframes, ExportMode::Merge, false, &dir.join("1")).await;
        assert_eq!(status, JobStatus::Completed, "{ext}");
        let merged = frames(&outputs[0]);
        let second_start = merged.iter().position(|n| *n == 120).expect("second clip");
        assert!((98..=100).contains(&second_start), "{ext}: {merged:?}");
        assert!(merged[..second_start].iter().copied().eq(0..second_start as u32), "{ext}");
        let second_len = (merged.len() - second_start) as u32;
        assert!((79..=81).contains(&second_len), "{ext}: {merged:?}");
        assert!(merged[second_start..].iter().copied().eq(120..120 + second_len), "{ext}");

        // 2) 두 번째 클립이 키프레임 사이에서 시작: 재인코딩을 안내하고, 허용하지 않으면 저장하지 않는다.
        let off_keyframe =
            resolve_export_clips(&registry, &tools.ffmpeg, &[clip(0, 100), clip(150, 210)])
                .await
                .expect("resolve mid-GOP cut");
        for mode in [ExportMode::Merge, ExportMode::IndividualCuts] {
            let report = check_stream_compatibility(&off_keyframe, mode);
            assert_eq!(report.mismatches.len(), 1, "{ext}: {report:?}");
            assert_eq!(report.mismatches[0].field, "시작 지점");
            assert_eq!(report.mismatches[0].clip_index, 1);
            assert!(report.mismatches[0].expected.starts_with("이전 키프레임 00:00:04.0"));
        }
        let (status, outputs) =
            run_export(&tools, &off_keyframe, ExportMode::Merge, false, &dir.join("2")).await;
        assert_eq!(status, JobStatus::Failed, "{ext}");
        assert!(outputs.is_empty());

        // 3) 재인코딩 병합은 프레임이 정확히 일치한다.
        let (status, outputs) =
            run_export(&tools, &off_keyframe, ExportMode::Merge, true, &dir.join("3")).await;
        assert_eq!(status, JobStatus::Completed, "{ext}");
        let mut merged = frames(&outputs[0]);
        // TS는 소리가 영상보다 먼저 시작하므로 첫 프레임이 한 번 더 들어갈 수 있다.
        merged.dedup();
        assert_eq!(merged, (0..100).chain(150..210).collect::<Vec<_>>(), "{ext}");

        // 4) 개별 컷은 필요한 클립만 재인코딩한다.
        let (status, outputs) =
            run_export(&tools, &off_keyframe, ExportMode::IndividualCuts, true, &dir.join("4"))
                .await;
        assert_eq!(status, JobStatus::Completed, "{ext}");
        assert!(outputs[0].ends_with(&format!("talk_cut_001.{ext}")), "{outputs:?}");
        assert!(outputs[1].ends_with("talk_cut_002.mkv"), "{outputs:?}");
        assert_eq!(frames(&outputs[1]), (150..210).collect::<Vec<_>>(), "{ext}");

        // 5) 단순 저장은 키프레임에서 시작하지 않는 클립을 바깥쪽 키프레임(120, 240)까지 넓혀 무손실로 저장한다.
        let report = check_stream_compatibility(&off_keyframe, ExportMode::Merge);
        let (start_sec, end_sec) = report.mismatches[0].keyframe_range.expect("keyframe range");
        let widened = ExportCutClip { media_id: media_id.clone(), start_sec, end_sec };
        let expanded = resolve_export_clips(&registry, &tools.ffmpeg, &[clip(0, 100), widened])
            .await
            .expect("resolve expanded cuts");
        let report = check_stream_compatibility(&expanded, ExportMode::Merge);
        assert!(report.compatible, "{ext}: {report:?}");
        let (status, outputs) =
            run_export(&tools, &expanded, ExportMode::IndividualCuts, false, &dir.join("5")).await;
        assert_eq!(status, JobStatus::Completed, "{ext}");
        let second = frames(&outputs[1]);
        assert!((118..=120).contains(&second.len()), "{ext}: {second:?}");
        assert!(second.iter().copied().eq(120..120 + second.len() as u32), "{ext}: {second:?}");
    }
}

#[tokio::test]
async fn reencoded_cut_inside_a_long_frame_keeps_the_picture_on_time() {
    let temp = TempDir::new().expect("temp dir");
    let Some(tools) = find_local_ffmpeg(temp.path()) else {
        return;
    };
    // 99번 프레임이 1.4초 동안 멈춰 있는 가변 프레임레이트 원본
    let source = temp.path().join("screen.mp4");
    generate_numbered_video(&tools.ffmpeg, &source, ",select='not(between(n,100,139))'");

    let registry = MediaRegistry::new();
    let probed = ffprobe::probe_media_file(&tools.ffprobe, &source)
        .await
        .expect("probe");
    let fps = probed.metadata.fps;
    let media_id = registry
        .register_or_update(source.clone(), probed.modified_epoch_ms, probed.metadata)
        .id;
    let clips = resolve_export_clips(
        &registry,
        &tools.ffmpeg,
        &[ExportCutClip {
            media_id,
            start_sec: 4.0,
            end_sec: 6.0,
        }],
    )
    .await
    .expect("resolve");
    let (status, outputs) =
        run_export(&tools, &clips, ExportMode::Merge, true, temp.path()).await;
    assert_eq!(status, JobStatus::Completed);

    // 141번 프레임(원본 4.7초)은 결과의 0.7초에 있어야 하고, 6초(180번) 이후의 프레임은 없어야 한다.
    let saved = read_frame_numbers(&tools.ffmpeg, Path::new(&outputs[0]));
    let index = saved.iter().position(|n| *n == 141).expect("frame 141");
    assert!((index as f64 / fps - 0.7).abs() < 0.05, "{fps} fps: {saved:?}");
    assert!(saved.iter().all(|n| (140..180).contains(n)), "{saved:?}");
}

#[tokio::test]
async fn cancel_export_terminates_ffmpeg_and_cleans_partial_temp_files() {
    let temp = TempDir::new().expect("temp dir");
    let Some(tools) = find_local_ffmpeg(temp.path()) else {
        return;
    };

    // 중도 취소가 안정적으로 포착되도록 충분히 긴 1080p 소스를 생성해 재인코딩 병합 중 취소한다.
    let src = temp.path().join("long_cancel.mp4");
    generate_h264_aac_mp4(&tools.ffmpeg, &src, "1280x720", 30, 12, 440);

    let registry = MediaRegistry::new();
    let probed = ffprobe::probe_media_file(&tools.ffprobe, &src)
        .await
        .expect("probe");
    let reg = registry.register_or_update(src.clone(), probed.modified_epoch_ms, probed.metadata);

    let resolved = resolve_export_clips(
        &registry,
        &tools.ffmpeg,
        &[
            ExportCutClip {
                media_id: reg.id.clone(),
                start_sec: 0.0,
                end_sec: 12.0,
            },
            ExportCutClip {
                media_id: reg.id,
                start_sec: 0.0,
                end_sec: 12.0,
            },
        ],
    )
    .await
    .expect("resolve");

    let cache_dir = temp.path().join("cache");
    let output_dir = temp.path().join("exports_cancel");
    let runner = JobRunner::new(cache_dir.clone());
    let ffmpeg = tools.ffmpeg.clone();
    let out_dir_clone = output_dir.clone();

    let handle = runner
        .start_job("취소 테스트", JobKind::General, Arc::new(NoopEventSink), move |ctx| {
            Box::pin(async move {
                let _ = run_export_with_job(
                    &ctx,
                    &ffmpeg,
                    &resolved,
                    ExportMode::Merge,
                    &out_dir_clone,
                    true,
                    &ExportConfig::default(),
                )
                .await?;
                Ok(())
            })
        })
        .expect("start cancelable export");

    let job_id = handle.initial_snapshot.job_id.clone();

    // FFmpeg가 .part 임시 파일을 생성하고 인코딩을 시작한 뒤 즉시 취소 요청
    for _ in 0..40 {
        let has_part = fs::read_dir(&output_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".part."));
        if has_part {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let _ = runner.cancel_active_job();
    let final_snap = handle.join_handle.await.expect("join");
    assert_eq!(final_snap.status, JobStatus::Cancelled);

    // 출력 폴더에 .part 임시 파일과 최종 파일이 남지 않아야 한다.
    if output_dir.exists() {
        let remaining: Vec<String> = fs::read_dir(&output_dir)
            .expect("read output dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            remaining.is_empty(),
            "취소 후 불완전 임시 파일이 남아있습니다: {remaining:?}"
        );
    }

    // 작업 전용 임시 디렉터리도 정리되어야 한다.
    assert!(!cache_dir.join("jobs").join(&job_id).exists());
    println!("Phase 3 cancel cleanup verified: job_id={job_id}");
}

#[tokio::test]
#[ignore = "Installs FFmpeg/FFprobe into OS app runtimes directory for real binary Exit Gate tests"]
async fn install_local_ffmpeg_runtime_for_exit_gate() {
    let paths = AppPaths::resolve_default().expect("resolve app paths");
    paths.ensure_dirs().expect("ensure dirs");
    if resolve_ffmpeg_tools(&paths.runtimes_dir, None).is_ok() {
        return;
    }
    let source = FfmpegDownloadSource::default_for_current_platform().expect("platform source");
    let runner = JobRunner::new(paths.cache_dir.clone());
    let paths_c = paths.clone();
    let handle = runner
        .start_job(
            "Exit Gate FFmpeg 준비",
            JobKind::General,
            Arc::new(NoopEventSink),
            move |ctx| {
                Box::pin(async move {
                    download_and_install_ffmpeg_with_job(&ctx, &paths_c, &source).await?;
                    Ok(())
                })
            },
        )
        .expect("start download");
    let final_snap = handle.join_handle.await.expect("join");
    assert_eq!(final_snap.status, JobStatus::Completed, "{final_snap:?}");
    let resolved = resolve_ffmpeg_tools(&paths.runtimes_dir, None).expect("resolved ffmpeg");
    println!("FFmpeg installed at: {}", resolved.ffmpeg.display());
}
