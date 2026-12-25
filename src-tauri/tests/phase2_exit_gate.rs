use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;
use tauri::http::{header, Method, StatusCode};
use tempfile::TempDir;
use videotool_lib::jobs::{JobKind, JobRunner, JobStatus, NoopEventSink};
use videotool_lib::media::downloader::{
    download_and_install_ffmpeg_with_job, FfmpegDownloadSource,
};
use videotool_lib::media::protocol::{serve_media_request, MAX_RANGE_CHUNK_BYTES};
use videotool_lib::media::{
    ffprobe, proxy, resolve_ffmpeg_tools, MediaRegistry, PlaybackStrategy, ProxyPlan,
};
use videotool_lib::paths::AppPaths;

fn hash_file_fnv1a(path: &Path) -> (u64, u64) {
    let mut file = File::open(path).expect("open for hash");
    let mut buf = vec![0u8; 1024 * 1024];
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

#[tokio::test]
async fn real_mp4_mkv_probe_keyframes_proxy_range_and_source_integrity() {
    let temp = TempDir::new().expect("temp dir");
    let Ok(tools) = resolve_ffmpeg_tools(temp.path(), None) else {
        // CI 등 FFmpeg 미설치 환경에서는 단위 테스트에 의존하고 실바이너리 통합 테스트를 건너뛴다.
        return;
    };

    let mp4_path = temp.path().join("sample.mp4");
    let mkv_path = temp.path().join("sample_hevc.mkv");

    // 1) H.264/AAC MP4 (1280x720, 30fps, 4s) 생성
    let status = Command::new(&tools.ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=30:duration=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "30",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-movflags",
            "+faststart",
        ])
        .arg(&mp4_path)
        .status()
        .expect("generate mp4");
    assert!(status.success(), "sample mp4 generation failed");

    // 2) HEVC/AC3 MKV (1280x720, 24fps, 3s) 생성 — WebView 미지원 코덱 프록시 폴백 검증
    let status = Command::new(&tools.ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=24:duration=3",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=523:sample_rate=48000:duration=3",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "log-level=error",
            "-c:a",
            "ac3",
            "-b:a",
            "192k",
        ])
        .arg(&mkv_path)
        .status()
        .expect("generate mkv");
    assert!(status.success(), "sample hevc mkv generation failed");

    let mp4_mtime_before = fs::metadata(&mp4_path).unwrap().modified().unwrap();
    let mp4_hash_before = hash_file_fnv1a(&mp4_path);
    let mkv_mtime_before = fs::metadata(&mkv_path).unwrap().modified().unwrap();
    let mkv_hash_before = hash_file_fnv1a(&mkv_path);

    // 3) MP4 메타데이터 및 키프레임 파싱 검증
    let probed_mp4 = ffprobe::probe_media_file(&tools.ffprobe, &mp4_path)
        .await
        .expect("probe mp4");
    assert_eq!(probed_mp4.metadata.width, 1280);
    assert_eq!(probed_mp4.metadata.height, 720);
    assert!((probed_mp4.metadata.fps - 30.0).abs() < 0.1);
    assert_eq!(probed_mp4.metadata.video_codec, "h264");
    assert!((probed_mp4.metadata.duration_sec - 4.0).abs() < 0.2);
    assert!(probed_mp4.metadata.has_audio);
    assert_eq!(probed_mp4.metadata.playback_strategy, PlaybackStrategy::Direct);

    let mp4_keyframes = ffprobe::probe_keyframes(&tools.ffprobe, &mp4_path)
        .await
        .expect("probe mp4 keyframes");
    assert!(
        mp4_keyframes.len() >= 4,
        "expected >= 4 keyframes for 4s@30fps gop30, got {:?}",
        mp4_keyframes
    );
    assert!(mp4_keyframes[0] <= 0.1);

    // 4) HEVC/AC3 MKV 메타데이터 및 프록시 생성 검증
    let probed_mkv = ffprobe::probe_media_file(&tools.ffprobe, &mkv_path)
        .await
        .expect("probe mkv");
    assert_eq!(probed_mkv.metadata.width, 1280);
    assert_eq!(probed_mkv.metadata.height, 720);
    assert!((probed_mkv.metadata.fps - 24.0).abs() < 0.1);
    assert_eq!(probed_mkv.metadata.video_codec, "hevc");
    assert!((probed_mkv.metadata.duration_sec - 3.0).abs() < 0.25);
    assert!(probed_mkv.metadata.has_audio);
    assert_eq!(
        probed_mkv.metadata.playback_strategy,
        PlaybackStrategy::NeedsProxy
    );
    assert_eq!(probed_mkv.metadata.proxy_plan, ProxyPlan::TranscodeH264);

    let registry = MediaRegistry::new();
    let reg_mp4 = registry.register_or_update(
        mp4_path.clone(),
        probed_mp4.modified_epoch_ms,
        probed_mp4.metadata,
    );
    let reg_mkv = registry.register_or_update(
        mkv_path.clone(),
        probed_mkv.modified_epoch_ms,
        probed_mkv.metadata,
    );

    let cache_dir = temp.path().join("cache");
    let runner = JobRunner::new(cache_dir.clone());
    let final_proxy_path = proxy::compute_proxy_cache_path(
        &cache_dir,
        &mkv_path,
        reg_mkv.file_size_bytes,
        probed_mkv.modified_epoch_ms,
        ProxyPlan::TranscodeH264,
    );
    let ffmpeg_for_job = tools.ffmpeg.clone();
    let mkv_for_job = mkv_path.clone();
    let proxy_target = final_proxy_path.clone();
    let dur = reg_mkv.duration_sec;

    let handle = runner
        .start_job(
            "프록시 통합 검증",
            JobKind::General,
            Arc::new(NoopEventSink),
            move |ctx| {
                Box::pin(async move {
                    proxy::generate_proxy_with_job(
                        &ctx,
                        &ffmpeg_for_job,
                        &mkv_for_job,
                        &proxy_target,
                        dur,
                        ProxyPlan::TranscodeH264,
                    )
                    .await?;
                    Ok(())
                })
            },
        )
        .expect("start proxy job");

    let job_result = handle.join_handle.await.expect("join proxy job");
    assert_eq!(job_result.status, JobStatus::Completed);
    assert!(final_proxy_path.is_file());

    // 생성된 프록시가 실제로 WebView 직접 재생 가능한 H.264/AAC MP4인지 검증
    let probed_proxy = ffprobe::probe_media_file(&tools.ffprobe, &final_proxy_path)
        .await
        .expect("probe generated proxy");
    assert_eq!(probed_proxy.metadata.video_codec, "h264");
    assert_eq!(probed_proxy.metadata.pixel_format.as_deref(), Some("yuv420p"));
    assert_eq!(probed_proxy.metadata.audio_streams[0].codec, "aac");
    assert_eq!(
        probed_proxy.metadata.playback_strategy,
        PlaybackStrategy::Direct
    );

    let updated_mkv = registry
        .set_proxy(
            &reg_mkv.id,
            final_proxy_path,
            ProxyPlan::TranscodeH264,
            "프록시 준비 완료".to_string(),
        )
        .expect("attach proxy");

    // 5) 커스텀 HTTP Range 스트리밍 검증 (원본 MP4 + 프록시 MP4)
    for key in [&reg_mp4.stream_key, &updated_mkv.stream_key] {
        let head = serve_media_request(&registry, &Method::HEAD, &format!("/{key}"), None);
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(head.headers().get(header::ACCEPT_RANGES).unwrap(), "bytes");

        let partial = serve_media_request(
            &registry,
            &Method::GET,
            &format!("/{key}"),
            Some("bytes=0-4095"),
        );
        assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(partial.body().len(), 4096);
    }

    // 6) 원본 파일 수정 시각 및 해시 무결성 검증
    assert_eq!(
        mp4_mtime_before,
        fs::metadata(&mp4_path).unwrap().modified().unwrap()
    );
    assert_eq!(mp4_hash_before, hash_file_fnv1a(&mp4_path));
    assert_eq!(
        mkv_mtime_before,
        fs::metadata(&mkv_path).unwrap().modified().unwrap()
    );
    assert_eq!(mkv_hash_before, hash_file_fnv1a(&mkv_path));
}

/// 1GB+ 대용량 파일 로드·메타데이터 파싱·무작위 Range 탐색 성능 및 청크 메모리 상한 검증.
/// 실행: `VIDEOTOOL_FFMPEG_DIR=<dir> cargo test --test phase2_exit_gate -- --ignored --nocapture`
#[tokio::test]
#[ignore = "Generates a temporary >1GB video file for Phase 2 Exit Gate verification"]
async fn large_file_over_1gb_probe_and_range_seek_memory_bounded() {
    let temp = TempDir::new().expect("temp dir");
    let tools = resolve_ffmpeg_tools(temp.path(), None)
        .expect("VIDEOTOOL_FFMPEG_DIR 또는 PATH에 ffmpeg/ffprobe가 필요합니다");

    // 1) 고비트레이트 2초 베이스 클립 생성 후 stream_loop 무손실 복사로 1.05GB+ 유효 MP4 고속 생성
    let base_path = temp.path().join("base.mp4");
    let huge_path = temp.path().join("large_1gb.mp4");

    let status = Command::new(&tools.ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "mandelbrot=size=1280x720:rate=30",
            "-t",
            "3",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "0",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "30",
        ])
        .arg(&base_path)
        .status()
        .expect("generate base clip");
    assert!(status.success(), "base clip generation failed");

    let base_size = fs::metadata(&base_path).unwrap().len();
    assert!(base_size > 0);
    let target_bytes: u64 = 1_100 * 1024 * 1024; // ~1.07 GiB
    let loops = (target_bytes / base_size).max(1) + 1;

    let status = Command::new(&tools.ffmpeg)
        .args([
            "-y",
            "-stream_loop",
            &loops.to_string(),
            "-i",
        ])
        .arg(&base_path)
        .args(["-c", "copy", "-movflags", "+faststart"])
        .arg(&huge_path)
        .status()
        .expect("generate 1GB+ mp4");
    assert!(status.success(), "1GB+ mp4 generation failed");

    let huge_meta = fs::metadata(&huge_path).unwrap();
    let huge_size = huge_meta.len();
    let mtime_before = huge_meta.modified().unwrap();
    assert!(
        huge_size >= 1_073_741_824,
        "expected >= 1 GiB test file, got {} bytes",
        huge_size
    );

    // 2) 대용량 파일 FFprobe 메타데이터 응답 시간 검증
    let probe_start = Instant::now();
    let probed = ffprobe::probe_media_file(&tools.ffprobe, &huge_path)
        .await
        .expect("probe 1GB+ file");
    let probe_elapsed = probe_start.elapsed();
    assert_eq!(probed.metadata.file_size_bytes, huge_size);
    assert_eq!(probed.metadata.width, 1280);
    assert_eq!(probed.metadata.height, 720);
    assert!(
        probe_elapsed.as_secs_f64() < 5.0,
        "metadata probe took too long on 1GB+ file: {:?}",
        probe_elapsed
    );

    let registry = MediaRegistry::new();
    let reg = registry.register_or_update(
        huge_path.clone(),
        probed.modified_epoch_ms,
        probed.metadata,
    );

    // 3) 시작/중간/끝 포함 12회 Range 탐색 시 메모리(응답 크기 <= 4 MiB) 및 속도 검증
    let offsets = [
        0u64,
        huge_size / 8,
        huge_size / 4,
        huge_size / 2,
        (huge_size * 3) / 4,
        huge_size.saturating_sub(MAX_RANGE_CHUNK_BYTES),
        huge_size.saturating_sub(65_536),
    ];

    let seek_start = Instant::now();
    for offset in offsets {
        let range_hdr = format!("bytes={offset}-");
        let res = serve_media_request(
            &registry,
            &Method::GET,
            &format!("/{}", reg.stream_key),
            Some(&range_hdr),
        );
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert!(
            (res.body().len() as u64) <= MAX_RANGE_CHUNK_BYTES,
            "chunk exceeded 4 MiB cap: {}",
            res.body().len()
        );
        assert!(!res.body().is_empty());
    }
    let seek_elapsed = seek_start.elapsed();
    assert!(
        seek_elapsed.as_secs_f64() < 3.0,
        "range seeks on 1GB+ file took too long: {:?}",
        seek_elapsed
    );

    // 4) 원본 무결성 확인
    let huge_meta_after = fs::metadata(&huge_path).unwrap();
    assert_eq!(huge_meta_after.len(), huge_size);
    assert_eq!(huge_meta_after.modified().unwrap(), mtime_before);

    println!(
        "1GB+ Exit Gate verified: size={:.2} GiB, probe={:?}, 7x Range seeks={:?}",
        huge_size as f64 / (1024.0 * 1024.0 * 1024.0),
        probe_elapsed,
        seek_elapsed
    );
}

/// 실제 BtbN/FFmpeg-Builds 릴리즈에서 온디맨드 다운로드·SHA-256 검증·압축 해제·실행 검증.
#[tokio::test]
#[ignore = "Downloads real FFmpeg/FFprobe archive from GitHub Releases for end-to-end verification"]
async fn live_ondemand_ffmpeg_download_verify_and_execute() {
    let temp = TempDir::new().expect("temp dir");
    let paths = AppPaths::from_root(temp.path().to_path_buf());
    let (runtimes_dir, cache_dir) = (paths.runtimes_dir.clone(), paths.cache_dir.clone());
    let source = FfmpegDownloadSource::default_for_current_platform().expect("platform source");

    let runner = JobRunner::new(paths.cache_dir.clone());
    let src_clone = source.clone();

    let handle = runner
        .start_job(
            "실제 FFmpeg 온디맨드 검증",
            JobKind::General,
            Arc::new(NoopEventSink),
            move |ctx| {
                Box::pin(async move {
                    download_and_install_ffmpeg_with_job(&ctx, &paths, &src_clone).await?;
                    Ok(())
                })
            },
        )
        .expect("start live download");

    let final_state = handle.join_handle.await.expect("join live download");
    assert_eq!(
        final_state.status,
        JobStatus::Completed,
        "live download failed: {:?}",
        final_state.message
    );

    let resolved = resolve_ffmpeg_tools(&runtimes_dir, None).expect("resolve downloaded tools");
    assert!(resolved.ffmpeg.starts_with(runtimes_dir.join("ffmpeg")));
    assert!(resolved.ffprobe.starts_with(runtimes_dir.join("ffmpeg")));

    let ver = Command::new(&resolved.ffprobe)
        .arg("-version")
        .output()
        .expect("run downloaded ffprobe");
    assert!(ver.status.success());
    let stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(stdout.contains("ffprobe version"));
    assert!(!cache_dir.join("jobs").join(&final_state.job_id).exists());
    println!(
        "Live FFmpeg on-demand verified: {}",
        stdout.lines().next().unwrap_or("")
    );
}
