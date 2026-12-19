use super::{binary_names, FfmpegTools};
use crate::jobs::{JobContext, JobError};
use futures_util::StreamExt;
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const BTBN_LATEST_BASE_URL: &str =
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    TarXz,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegDownloadSource {
    pub asset_name: String,
    pub archive_url: String,
    pub checksums_url: String,
    pub archive_format: ArchiveFormat,
}

impl FfmpegDownloadSource {
    pub fn default_for_current_platform() -> Result<Self, String> {
        Self::for_platform(std::env::consts::OS, std::env::consts::ARCH)
    }

    pub fn for_platform(os: &str, arch: &str) -> Result<Self, String> {
        let (asset_name, archive_format) = match (os, arch) {
            ("windows", "x86_64") => ("ffmpeg-master-latest-win64-gpl.zip", ArchiveFormat::Zip),
            ("windows", "aarch64") => {
                ("ffmpeg-master-latest-winarm64-gpl.zip", ArchiveFormat::Zip)
            }
            ("linux", "x86_64") => (
                "ffmpeg-master-latest-linux64-gpl.tar.xz",
                ArchiveFormat::TarXz,
            ),
            ("linux", "aarch64") => (
                "ffmpeg-master-latest-linuxarm64-gpl.tar.xz",
                ArchiveFormat::TarXz,
            ),
            _ => {
                return Err(format!(
                    "현재 플랫폼({os}/{arch})의 FFmpeg 자동 다운로드를 지원하지 않습니다."
                ));
            }
        };

        Ok(Self {
            asset_name: asset_name.to_string(),
            archive_url: format!("{BTBN_LATEST_BASE_URL}/{asset_name}"),
            checksums_url: format!("{BTBN_LATEST_BASE_URL}/checksums.sha256"),
            archive_format,
        })
    }
}

/// `checksums.sha256` 본문에서 대상 아카이브의 64자리 SHA-256 해시를 추출한다.
pub fn parse_sha256_manifest(manifest_text: &str, asset_name: &str) -> Result<String, String> {
    for raw_line in manifest_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let Some(hash_raw) = parts.next() else {
            continue;
        };
        let Some(name_raw) = parts.next() else {
            continue;
        };

        let normalized_name = name_raw
            .trim()
            .trim_start_matches('*')
            .trim_start_matches("./");
        if normalized_name == asset_name {
            let hash = hash_raw.trim().to_ascii_lowercase();
            if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Ok(hash);
            }
            return Err(format!(
                "체크섬 파일의 SHA-256 형식이 올바르지 않습니다 ({asset_name})."
            ));
        }
    }

    Err(format!(
        "체크섬 매니페스트에서 대상 파일({asset_name})의 해시를 찾지 못했습니다."
    ))
}

/// Phase 1 JobRunner 컨텍스트에서 FFmpeg/FFprobe를 스트리밍 다운로드·SHA-256 검증·추출·원자적 배치한다.
pub async fn download_and_install_ffmpeg_with_job(
    ctx: &JobContext,
    runtimes_dir: &Path,
    source: &FfmpegDownloadSource,
) -> Result<FfmpegTools, JobError> {
    ctx.check_cancelled()?;

    let client = Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .user_agent(concat!("videotool/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| JobError::Execution(format!("HTTP 클라이언트 초기화 실패: {err}")))?;

    // 1. SHA-256 체크섬 매니페스트 조회
    ctx.report_progress(2, "FFmpeg 체크섬 매니페스트를 확인하는 중...");
    let checksums_body = fetch_text_cancellable(&client, &source.checksums_url, ctx.cancel_token())
        .await?;
    let expected_sha256 =
        parse_sha256_manifest(&checksums_body, &source.asset_name).map_err(JobError::Execution)?;

    // 2. 아카이브 스트리밍 다운로드 + 동시 SHA-256 해시 계산
    ctx.check_cancelled()?;
    ctx.report_progress(5, "FFmpeg / FFprobe 아카이브 다운로드를 시작하는 중...");

    fs::create_dir_all(ctx.temp_dir()).map_err(|source_err| JobError::TempIo {
        path: ctx.temp_dir().to_path_buf(),
        source: source_err,
    })?;
    let archive_path = ctx.temp_dir().join(&source.asset_name);
    ctx.register_temp_path(archive_path.clone());

    let actual_sha256 =
        stream_download_and_hash(&client, &source.archive_url, &archive_path, ctx).await?;

    // 3. SHA-256 무결성 검증 (불일치 시 폐기)
    ctx.check_cancelled()?;
    ctx.report_progress(82, "SHA-256 체크섬 무결성을 검증하는 중...");
    if !actual_sha256.eq_ignore_ascii_case(&expected_sha256) {
        let _ = fs::remove_file(&archive_path);
        return Err(JobError::Execution(format!(
            "FFmpeg 아카이브 SHA-256 체크섬이 일치하지 않아 파일을 폐기했습니다 (기대: {}, 실제: {}).",
            &expected_sha256[..12],
            &actual_sha256[..12]
        )));
    }

    // 4. ffmpeg / ffprobe 바이너리만 선택 추출 후 임시 스테이징 배치
    ctx.report_progress(86, "FFmpeg / FFprobe 바이너리 압축을 해제하는 중...");
    let target_dir = runtimes_dir.join("ffmpeg");
    fs::create_dir_all(&target_dir).map_err(|source_err| JobError::TempIo {
        path: target_dir.clone(),
        source: source_err,
    })?;

    let staging_dir = target_dir.join(format!(".staging-{}", ctx.job_id()));
    fs::create_dir_all(&staging_dir).map_err(|source_err| JobError::TempIo {
        path: staging_dir.clone(),
        source: source_err,
    })?;
    ctx.register_temp_path(staging_dir.clone());

    let archive_for_extract = archive_path.clone();
    let staging_for_extract = staging_dir.clone();
    let format = source.archive_format;
    let cancel_for_extract = ctx.cancel_token().clone();

    let extracted = tokio::task::spawn_blocking(move || {
        extract_ffmpeg_binaries(
            &archive_for_extract,
            &staging_for_extract,
            format,
            &cancel_for_extract,
        )
    })
    .await
    .map_err(|err| JobError::Execution(format!("압축 해제 태스크 오류: {err}")))??;

    // 5. 원자적 최종 배치 (runtimes/ffmpeg/)
    ctx.check_cancelled()?;
    ctx.report_progress(96, "FFmpeg / FFprobe를 로컬 런타임 경로에 배치하는 중...");

    let (ffmpeg_name, ffprobe_name) = binary_names();
    let final_ffmpeg = target_dir.join(ffmpeg_name);
    let final_ffprobe = target_dir.join(ffprobe_name);

    replace_file_atomically(&extracted.ffmpeg, &final_ffmpeg)?;
    replace_file_atomically(&extracted.ffprobe, &final_ffprobe)?;

    Ok(FfmpegTools {
        ffmpeg: final_ffmpeg,
        ffprobe: final_ffprobe,
    })
}

async fn fetch_text_cancellable(
    client: &Client,
    url: &str,
    cancel: &CancellationToken,
) -> Result<String, JobError> {
    let response = tokio::select! {
        _ = cancel.cancelled() => return Err(JobError::Cancelled),
        res = client.get(url).send() => {
            res.map_err(|err| JobError::Execution(format!("원격 요청 실패 ({url}): {err}")))?
        }
    };

    if !response.status().is_success() {
        return Err(JobError::Execution(format!(
            "원격 서버가 오류 상태를 반환했습니다 ({}): {}",
            response.status(),
            url
        )));
    }

    tokio::select! {
        _ = cancel.cancelled() => Err(JobError::Cancelled),
        text = response.text() => {
            text.map_err(|err| JobError::Execution(format!("체크섬 응답 읽기 실패: {err}")))
        }
    }
}

async fn stream_download_and_hash(
    client: &Client,
    url: &str,
    dest_path: &Path,
    ctx: &JobContext,
) -> Result<String, JobError> {
    let response = tokio::select! {
        _ = ctx.cancel_token().cancelled() => return Err(JobError::Cancelled),
        res = client.get(url).send() => {
            res.map_err(|err| JobError::Execution(format!("FFmpeg 다운로드 요청 실패: {err}")))?
        }
    };

    if !response.status().is_success() {
        return Err(JobError::Execution(format!(
            "FFmpeg 아카이브 다운로드 실패 (HTTP {})",
            response.status()
        )));
    }

    let total_bytes = response.content_length();
    let mut file = File::create(dest_path).map_err(|source| JobError::TempIo {
        path: dest_path.to_path_buf(),
        source,
    })?;

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_percent: u8 = 5;
    let mut last_reported_bytes: u64 = 0;
    let mut stream = response.bytes_stream();

    loop {
        let next_chunk = tokio::select! {
            _ = ctx.cancel_token().cancelled() => return Err(JobError::Cancelled),
            chunk = stream.next() => chunk,
        };

        let Some(chunk_res) = next_chunk else {
            break;
        };
        let chunk = chunk_res
            .map_err(|err| JobError::Execution(format!("다운로드 스트림 오류: {err}")))?;

        hasher.update(&chunk);
        file.write_all(&chunk).map_err(|source| JobError::TempIo {
            path: dest_path.to_path_buf(),
            source,
        })?;

        downloaded += chunk.len() as u64;

        if let Some(total) = total_bytes.filter(|&t| t > 0) {
            let ratio = (downloaded as f64 / total as f64).clamp(0.0, 1.0);
            let pct = (5.0 + ratio * 75.0).round() as u8;
            if pct > last_percent || downloaded.saturating_sub(last_reported_bytes) >= 2 * 1024 * 1024 {
                last_percent = pct.min(80);
                last_reported_bytes = downloaded;
                ctx.report_progress(
                    last_percent,
                    format!(
                        "FFmpeg / FFprobe 다운로드 중... ({:.1} / {:.1} MB)",
                        downloaded as f64 / (1024.0 * 1024.0),
                        total as f64 / (1024.0 * 1024.0)
                    ),
                );
            }
        } else if downloaded.saturating_sub(last_reported_bytes) >= 2 * 1024 * 1024 {
            last_reported_bytes = downloaded;
            ctx.report_progress(
                last_percent.min(75),
                format!(
                    "FFmpeg / FFprobe 다운로드 중... ({:.1} MB)",
                    downloaded as f64 / (1024.0 * 1024.0)
                ),
            );
        }
    }

    file.flush().map_err(|source| JobError::TempIo {
        path: dest_path.to_path_buf(),
        source,
    })?;

    let digest = hasher.finalize();
    Ok(encode_hex_lower(&digest))
}

fn extract_ffmpeg_binaries(
    archive_path: &Path,
    staging_dir: &Path,
    format: ArchiveFormat,
    cancel: &CancellationToken,
) -> Result<FfmpegTools, JobError> {
    let (ffmpeg_name, ffprobe_name) = binary_names();
    let ffmpeg_dest = staging_dir.join(ffmpeg_name);
    let ffprobe_dest = staging_dir.join(ffprobe_name);

    let mut extracted_ffmpeg = false;
    let mut extracted_ffprobe = false;

    match format {
        ArchiveFormat::Zip => {
            let file = File::open(archive_path).map_err(|source| JobError::TempIo {
                path: archive_path.to_path_buf(),
                source,
            })?;
            let mut archive = zip::ZipArchive::new(file)
                .map_err(|err| JobError::Execution(format!("ZIP 아카이브 열기 실패: {err}")))?;

            for idx in 0..archive.len() {
                if cancel.is_cancelled() {
                    return Err(JobError::Cancelled);
                }
                let mut entry = archive.by_index(idx).map_err(|err| {
                    JobError::Execution(format!("ZIP 항목 읽기 실패: {err}"))
                })?;
                if entry.is_dir() {
                    continue;
                }

                let Some(entry_name) = entry
                    .enclosed_name()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                else {
                    continue;
                };

                if entry_name.eq_ignore_ascii_case(ffmpeg_name) {
                    copy_reader_cancellable(&mut entry, &ffmpeg_dest, cancel)?;
                    extracted_ffmpeg = true;
                } else if entry_name.eq_ignore_ascii_case(ffprobe_name) {
                    copy_reader_cancellable(&mut entry, &ffprobe_dest, cancel)?;
                    extracted_ffprobe = true;
                }

                if extracted_ffmpeg && extracted_ffprobe {
                    break;
                }
            }
        }
        ArchiveFormat::TarXz => {
            let file = File::open(archive_path).map_err(|source| JobError::TempIo {
                path: archive_path.to_path_buf(),
                source,
            })?;
            let mut reader = BufReader::new(file);
            let tar_temp = staging_dir.join("archive.tar");
            {
                let mut tar_out = File::create(&tar_temp).map_err(|source| JobError::TempIo {
                    path: tar_temp.clone(),
                    source,
                })?;
                lzma_rs::xz_decompress(&mut reader, &mut tar_out).map_err(|err| {
                    JobError::Execution(format!("tar.xz 압축 해제 실패: {err}"))
                })?;
            }

            let tar_file = File::open(&tar_temp).map_err(|source| JobError::TempIo {
                path: tar_temp.clone(),
                source,
            })?;
            let mut archive = tar::Archive::new(tar_file);
            let entries = archive
                .entries()
                .map_err(|err| JobError::Execution(format!("TAR 항목 열기 실패: {err}")))?;

            for entry_res in entries {
                if cancel.is_cancelled() {
                    return Err(JobError::Cancelled);
                }
                let mut entry = entry_res
                    .map_err(|err| JobError::Execution(format!("TAR 항목 읽기 실패: {err}")))?;
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                let Ok(path) = entry.path() else {
                    continue;
                };
                let Some(entry_name) = path.file_name().map(|n| n.to_string_lossy().into_owned())
                else {
                    continue;
                };

                if entry_name == ffmpeg_name {
                    copy_reader_cancellable(&mut entry, &ffmpeg_dest, cancel)?;
                    extracted_ffmpeg = true;
                } else if entry_name == ffprobe_name {
                    copy_reader_cancellable(&mut entry, &ffprobe_dest, cancel)?;
                    extracted_ffprobe = true;
                }

                if extracted_ffmpeg && extracted_ffprobe {
                    break;
                }
            }
            let _ = fs::remove_file(&tar_temp);
        }
    }

    if !extracted_ffmpeg || !extracted_ffprobe {
        return Err(JobError::Execution(
            "아카이브 내부에서 ffmpeg 또는 ffprobe 실행 파일을 찾지 못했습니다.".to_string(),
        ));
    }

    set_executable_permissions(&ffmpeg_dest)?;
    set_executable_permissions(&ffprobe_dest)?;

    Ok(FfmpegTools {
        ffmpeg: ffmpeg_dest,
        ffprobe: ffprobe_dest,
    })
}

fn copy_reader_cancellable<R: Read>(
    reader: &mut R,
    dest: &Path,
    cancel: &CancellationToken,
) -> Result<(), JobError> {
    let mut out = File::create(dest).map_err(|source| JobError::TempIo {
        path: dest.to_path_buf(),
        source,
    })?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(JobError::Cancelled);
        }
        let n = reader.read(&mut buf).map_err(|source| JobError::TempIo {
            path: dest.to_path_buf(),
            source,
        })?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|source| JobError::TempIo {
            path: dest.to_path_buf(),
            source,
        })?;
    }
    out.flush().map_err(|source| JobError::TempIo {
        path: dest.to_path_buf(),
        source,
    })?;
    Ok(())
}

fn replace_file_atomically(src: &Path, dst: &Path) -> Result<(), JobError> {
    let meta = fs::metadata(src).map_err(|source| JobError::TempIo {
        path: src.to_path_buf(),
        source,
    })?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(JobError::Execution(format!(
            "추출된 바이너리가 비어 있습니다: {}",
            src.display()
        )));
    }

    if dst.exists() {
        let _ = fs::remove_file(dst);
    }

    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            // 다른 볼륨 이동 등 rename 실패 시 복사 후 원본 제거 폴백
            fs::copy(src, dst).map_err(|_| JobError::TempIo {
                path: dst.to_path_buf(),
                source: rename_err,
            })?;
            let _ = fs::remove_file(src);
            Ok(())
        }
    }
}

#[cfg(unix)]
fn set_executable_permissions(path: &Path) -> Result<(), JobError> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)
        .map_err(|source| JobError::TempIo {
            path: path.to_path_buf(),
            source,
        })?
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).map_err(|source| JobError::TempIo {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(not(unix))]
fn set_executable_permissions(_path: &Path) -> Result<(), JobError> {
    Ok(())
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobKind, JobRunner, JobStatus, NoopEventSink};
    use crate::media::resolve_ffmpeg_tools_in_dirs;
    use std::sync::Arc;
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use zip::write::SimpleFileOptions;

    fn build_mock_ffmpeg_zip() -> Vec<u8> {
        let (ffmpeg_name, ffprobe_name) = binary_names();
        let cursor = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default();

        writer
            .start_file(format!("ffmpeg-test/bin/{ffmpeg_name}"), opts)
            .expect("start ffmpeg entry");
        writer.write_all(b"MOCK_FFMPEG_BINARY_PAYLOAD").expect("write ffmpeg");

        writer
            .start_file(format!("ffmpeg-test/bin/{ffprobe_name}"), opts)
            .expect("start ffprobe entry");
        writer
            .write_all(b"MOCK_FFPROBE_BINARY_PAYLOAD")
            .expect("write ffprobe");

        writer
            .start_file("ffmpeg-test/bin/ffplay.exe", opts)
            .expect("start ffplay entry");
        writer.write_all(b"SHOULD_NOT_BE_EXTRACTED").expect("write ffplay");

        writer.finish().expect("finish zip").into_inner()
    }

    async fn spawn_mock_http_server(
        archive_bytes: Vec<u8>,
        checksums_text: String,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let archive = archive_bytes.clone();
                let checksums = checksums_text.clone();
                tokio::spawn(async move {
                    let mut req_buf = [0u8; 2048];
                    let Ok(n) = socket.read(&mut req_buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&req_buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");

                    let (status, body): (&str, Vec<u8>) = if path == "/checksums.sha256" {
                        ("200 OK", checksums.into_bytes())
                    } else if path == "/ffmpeg-mock.zip" {
                        ("200 OK", archive)
                    } else {
                        ("404 Not Found", b"not found".to_vec())
                    };

                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });

        format!("http://{addr}")
    }

    #[test]
    fn parses_valid_sha256_manifest_formats_and_rejects_missing() {
        let manifest = "\
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  other.zip\n\
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef *ffmpeg-master-latest-win64-gpl.zip\n";

        let found = parse_sha256_manifest(manifest, "ffmpeg-master-latest-win64-gpl.zip")
            .expect("parse hash");
        assert_eq!(
            found,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        );
        assert!(parse_sha256_manifest(manifest, "missing.zip").is_err());
    }

    #[tokio::test]
    async fn downloads_verifies_sha256_extracts_selectively_and_installs_atomically() {
        let temp = TempDir::new().expect("temp dir");
        let runtimes_dir = temp.path().join("runtimes");
        let cache_dir = temp.path().join("cache");

        let zip_bytes = build_mock_ffmpeg_zip();
        let expected_hash = encode_hex_lower(&Sha256::digest(&zip_bytes));
        let checksums = format!("{expected_hash}  ffmpeg-mock.zip\n");

        let base_url = spawn_mock_http_server(zip_bytes, checksums).await;
        let source = FfmpegDownloadSource {
            asset_name: "ffmpeg-mock.zip".to_string(),
            archive_url: format!("{base_url}/ffmpeg-mock.zip"),
            checksums_url: format!("{base_url}/checksums.sha256"),
            archive_format: ArchiveFormat::Zip,
        };

        let runner = JobRunner::new(cache_dir.clone());
        let rt_clone = runtimes_dir.clone();
        let src_clone = source.clone();

        let handle = runner
            .start_job(
                "FFmpeg 온디맨드 테스트",
                JobKind::General,
                Arc::new(NoopEventSink),
                move |ctx| {
                    Box::pin(async move {
                        download_and_install_ffmpeg_with_job(&ctx, &rt_clone, &src_clone).await?;
                        Ok(())
                    })
                },
            )
            .expect("start download job");

        let final_state = handle.join_handle.await.expect("join");
        assert_eq!(final_state.status, JobStatus::Completed);

        let ffmpeg_dir = runtimes_dir.join("ffmpeg");
        let resolved =
            resolve_ffmpeg_tools_in_dirs(&[ffmpeg_dir.clone()]).expect("resolve installed");
        assert_eq!(
            fs::read(&resolved.ffmpeg).expect("read ffmpeg"),
            b"MOCK_FFMPEG_BINARY_PAYLOAD"
        );
        assert_eq!(
            fs::read(&resolved.ffprobe).expect("read ffprobe"),
            b"MOCK_FFPROBE_BINARY_PAYLOAD"
        );
        // ffplay 및 임시 스테이징/압축 파일은 잔존하지 않아야 한다.
        assert!(!ffmpeg_dir.join("ffplay.exe").exists());
        assert!(!cache_dir.join("jobs").join(&final_state.job_id).exists());
    }

    #[tokio::test]
    async fn rejects_and_cleans_up_on_sha256_mismatch() {
        let temp = TempDir::new().expect("temp dir");
        let runtimes_dir = temp.path().join("runtimes");
        let cache_dir = temp.path().join("cache");

        let zip_bytes = build_mock_ffmpeg_zip();
        let bad_checksums =
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff  ffmpeg-mock.zip\n"
                .to_string();

        let base_url = spawn_mock_http_server(zip_bytes, bad_checksums).await;
        let source = FfmpegDownloadSource {
            asset_name: "ffmpeg-mock.zip".to_string(),
            archive_url: format!("{base_url}/ffmpeg-mock.zip"),
            checksums_url: format!("{base_url}/checksums.sha256"),
            archive_format: ArchiveFormat::Zip,
        };

        let runner = JobRunner::new(cache_dir.clone());
        let rt_clone = runtimes_dir.clone();

        let handle = runner
            .start_job(
                "FFmpeg 체크섬 불일치 테스트",
                JobKind::General,
                Arc::new(NoopEventSink),
                move |ctx| {
                    Box::pin(async move {
                        download_and_install_ffmpeg_with_job(&ctx, &rt_clone, &source).await?;
                        Ok(())
                    })
                },
            )
            .expect("start mismatch job");

        let final_state = handle.join_handle.await.expect("join");
        assert_eq!(final_state.status, JobStatus::Failed);
        assert!(final_state
            .message
            .as_deref()
            .unwrap_or("")
            .contains("SHA-256"));
        assert!(resolve_ffmpeg_tools_in_dirs(&[runtimes_dir.join("ffmpeg")]).is_err());
        assert!(!cache_dir.join("jobs").join(&final_state.job_id).exists());
    }

    #[tokio::test]
    async fn cancels_in_flight_download_and_cleans_up_temp_files() {
        let temp = TempDir::new().expect("temp dir");
        let runtimes_dir = temp.path().join("runtimes");
        let cache_dir = temp.path().join("cache");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let started = Arc::new(tokio::sync::Notify::new());
        let started_tx = started.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let notify = started_tx.clone();
                tokio::spawn(async move {
                    let mut req_buf = [0u8; 2048];
                    let Ok(n) = socket.read(&mut req_buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&req_buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");

                    if path == "/checksums.sha256" {
                        let body = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  slow.zip\n";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = socket.write_all(hdr.as_bytes()).await;
                        let _ = socket.write_all(body).await;
                    } else {
                        let hdr = "HTTP/1.1 200 OK\r\nContent-Length: 10485760\r\nConnection: close\r\n\r\n";
                        let _ = socket.write_all(hdr.as_bytes()).await;
                        let _ = socket.write_all(&[0u8; 4096]).await;
                        notify.notify_one();
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                });
            }
        });

        let source = FfmpegDownloadSource {
            asset_name: "slow.zip".to_string(),
            archive_url: format!("http://{addr}/slow.zip"),
            checksums_url: format!("http://{addr}/checksums.sha256"),
            archive_format: ArchiveFormat::Zip,
        };

        let runner = JobRunner::new(cache_dir.clone());
        let rt_clone = runtimes_dir.clone();

        let handle = runner
            .start_job(
                "FFmpeg 취소 테스트",
                JobKind::General,
                Arc::new(NoopEventSink),
                move |ctx| {
                    Box::pin(async move {
                        download_and_install_ffmpeg_with_job(&ctx, &rt_clone, &source).await?;
                        Ok(())
                    })
                },
            )
            .expect("start slow job");

        started.notified().await;
        runner.cancel_active_job().expect("cancel download");

        let final_state = handle.join_handle.await.expect("join cancelled");
        assert_eq!(final_state.status, JobStatus::Cancelled);
        assert!(resolve_ffmpeg_tools_in_dirs(&[runtimes_dir.join("ffmpeg")]).is_err());
        assert!(!cache_dir.join("jobs").join(&final_state.job_id).exists());
    }
}
