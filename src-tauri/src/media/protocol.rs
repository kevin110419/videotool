use super::MediaRegistry;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use tauri::http::{header, Method, Response, StatusCode};

pub const MEDIA_PROTOCOL_NAME: &str = "media";

/// 단일 Range 응답당 최대 4 MiB로 제한하여 대용량(1GB+) 영상 탐색 시 메모리 급증을 방지한다.
pub const MAX_RANGE_CHUNK_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeParseError {
    Malformed,
    Unsatisfiable,
}

pub fn parse_http_range(header_value: &str, file_size: u64) -> Result<(u64, u64), RangeParseError> {
    if file_size == 0 {
        return Err(RangeParseError::Unsatisfiable);
    }

    let trimmed = header_value.trim();
    let spec = trimmed
        .strip_prefix("bytes=")
        .ok_or(RangeParseError::Malformed)?;

    // 멀티 레인지는 첫 번째 구간만 처리한다.
    let first = spec.split(',').next().unwrap_or("").trim();
    let (start_str, end_str) = first.split_once('-').ok_or(RangeParseError::Malformed)?;

    let (start, raw_end) = if start_str.is_empty() {
        let suffix_len = end_str
            .trim()
            .parse::<u64>()
            .map_err(|_| RangeParseError::Malformed)?;
        if suffix_len == 0 {
            return Err(RangeParseError::Unsatisfiable);
        }
        let start = file_size.saturating_sub(suffix_len);
        (start, file_size - 1)
    } else {
        let start = start_str
            .trim()
            .parse::<u64>()
            .map_err(|_| RangeParseError::Malformed)?;
        if start >= file_size {
            return Err(RangeParseError::Unsatisfiable);
        }

        let end = if end_str.trim().is_empty() {
            file_size - 1
        } else {
            let parsed_end = end_str
                .trim()
                .parse::<u64>()
                .map_err(|_| RangeParseError::Malformed)?;
            if parsed_end < start {
                return Err(RangeParseError::Unsatisfiable);
            }
            parsed_end.min(file_size - 1)
        };
        (start, end)
    };

    let capped_end = raw_end.min(start.saturating_add(MAX_RANGE_CHUNK_BYTES - 1));
    Ok((start, capped_end))
}

pub fn mime_type_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "ts" | "m2ts" | "mts" => "video/mp2t",
        "ogv" | "ogg" => "video/ogg",
        "avi" => "video/x-msvideo",
        "jpg" => "image/jpeg",
        _ => "application/octet-stream",
    }
}

/// 커스텀 `media` 프로토콜 요청을 원본 읽기 전용으로 처리하여 HTTP 200/206 응답을 생성한다.
pub fn serve_media_request(
    registry: &MediaRegistry,
    method: &Method,
    uri_path: &str,
    range_header: Option<&str>,
) -> Response<Vec<u8>> {
    if *method == Method::OPTIONS {
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
            .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "Range")
            .body(Vec::new())
            .expect("options response");
    }

    if *method != Method::GET && *method != Method::HEAD {
        return empty_response(StatusCode::METHOD_NOT_ALLOWED);
    }

    let stream_key = uri_path.trim_start_matches('/');
    if stream_key.is_empty() || stream_key.contains('/') {
        return empty_response(StatusCode::NOT_FOUND);
    }

    let Some(file_path) = registry.resolve_stream_path(stream_key) else {
        return empty_response(StatusCode::NOT_FOUND);
    };

    // 원본 동영상은 항상 읽기 전용으로만 연다.
    let mut file = match File::open(&file_path) {
        Ok(file) => file,
        Err(_) => return empty_response(StatusCode::NOT_FOUND),
    };

    let file_size = match file.metadata() {
        Ok(meta) => meta.len(),
        Err(_) => return empty_response(StatusCode::INTERNAL_SERVER_ERROR),
    };
    let mime = mime_type_for_path(&file_path);

    if *method == Method::HEAD {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::CONTENT_LENGTH, file_size.to_string())
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CACHE_CONTROL, "no-cache")
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(
                header::ACCESS_CONTROL_EXPOSE_HEADERS,
                "Content-Range, Content-Length, Accept-Ranges",
            )
            .body(Vec::new())
            .expect("head response");
    }

    let (status, start, end) = match range_header {
        Some(raw_range) => match parse_http_range(raw_range, file_size) {
            Ok((start, end)) => (StatusCode::PARTIAL_CONTENT, start, end),
            Err(RangeParseError::Unsatisfiable) => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{file_size}"))
                    .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                    .body(Vec::new())
                    .expect("416 response");
            }
            Err(RangeParseError::Malformed) => {
                return empty_response(StatusCode::BAD_REQUEST);
            }
        },
        None => {
            if file_size == 0 {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, mime)
                    .header(header::CONTENT_LENGTH, "0")
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                    .body(Vec::new())
                    .expect("empty 200 response");
            }
            // 이미지는 이어서 요청하지 않으므로 한 번에 모두 보낸다.
            if file_size <= MAX_RANGE_CHUNK_BYTES || mime.starts_with("image/") {
                (StatusCode::OK, 0, file_size - 1)
            } else {
                // Range 헤더 없는 대용량 파일 요청에서도 전체 파일 메모리 복사를 방지한다.
                (StatusCode::PARTIAL_CONTENT, 0, MAX_RANGE_CHUNK_BYTES - 1)
            }
        }
    };

    let read_len = (end - start + 1) as usize;
    if file.seek(SeekFrom::Start(start)).is_err() {
        return empty_response(StatusCode::INTERNAL_SERVER_ERROR);
    }

    let mut buffer = Vec::with_capacity(read_len);
    if file.take(read_len as u64).read_to_end(&mut buffer).is_err() {
        return empty_response(StatusCode::INTERNAL_SERVER_ERROR);
    }

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, buffer.len().to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "Content-Range, Content-Length, Accept-Ranges",
        );

    if status == StatusCode::PARTIAL_CONTENT {
        let actual_end = start + buffer.len().saturating_sub(1) as u64;
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{actual_end}/{file_size}"),
        );
    }

    builder.body(buffer).expect("media response")
}

fn empty_response(status: StatusCode) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Vec::new())
        .expect("empty response")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{MediaMetadata, PlaybackStrategy, ProxyPlan};
    use std::fs;
    use tempfile::TempDir;

    fn register_temp_file(registry: &MediaRegistry, dir: &Path, name: &str, data: &[u8]) -> String {
        let path = dir.join(name);
        fs::write(&path, data).expect("write sample");
        let meta = MediaMetadata {
            id: String::new(),
            path: path.to_string_lossy().into_owned(),
            file_name: name.to_string(),
            file_size_bytes: data.len() as u64,
            container_format: "mp4".to_string(),
            duration_sec: 1.0,
            width: 1280,
            height: 720,
            fps: 30.0,
            fps_rational: "30/1".to_string(),
            video_codec: "h264".to_string(),
            pixel_format: Some("yuv420p".to_string()),
            bitrate_bps: None,
            has_audio: false,
            audio_streams: Vec::new(),
            keyframe_timestamps_sec: Vec::new(),
            keyframes_loaded: false,
            playback_strategy: PlaybackStrategy::Direct,
            proxy_plan: ProxyPlan::None,
            playback_notice: None,
            stream_key: String::new(),
        };
        registry.register_or_update(path, 0, meta).stream_key
    }

    #[test]
    fn parses_open_ended_bounded_suffix_and_invalid_ranges() {
        let two_gb = 2 * 1024 * 1024 * 1024u64;
        assert_eq!(
            parse_http_range("bytes=0-", two_gb),
            Ok((0, MAX_RANGE_CHUNK_BYTES - 1))
        );
        assert_eq!(
            parse_http_range("bytes=100-199", 1000),
            Ok((100, 199))
        );
        assert_eq!(
            parse_http_range("bytes=-50", 1000),
            Ok((950, 999))
        );
        assert_eq!(
            parse_http_range("bytes=1000-1050", 1000),
            Err(RangeParseError::Unsatisfiable)
        );
        assert_eq!(
            parse_http_range("items=0-10", 1000),
            Err(RangeParseError::Malformed)
        );
    }

    #[test]
    fn serves_partial_range_head_and_416_without_modifying_source_file() {
        let temp = TempDir::new().expect("temp dir");
        let registry = MediaRegistry::new();
        let payload: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
        let key = register_temp_file(&registry, temp.path(), "clip.mp4", &payload);
        let source_path = temp.path().join("clip.mp4");
        let mtime_before = fs::metadata(&source_path).expect("meta").modified().expect("mtime");

        let range_res = serve_media_request(
            &registry,
            &Method::GET,
            &format!("/{key}"),
            Some("bytes=100-199"),
        );
        assert_eq!(range_res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            range_res.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 100-199/1024"
        );
        assert_eq!(range_res.body().as_slice(), &payload[100..=199]);

        let head_res = serve_media_request(&registry, &Method::HEAD, &format!("/{key}"), None);
        assert_eq!(head_res.status(), StatusCode::OK);
        assert_eq!(head_res.headers().get(header::CONTENT_LENGTH).unwrap(), "1024");
        assert!(head_res.body().is_empty());

        let oob_res = serve_media_request(
            &registry,
            &Method::GET,
            &format!("/{key}"),
            Some("bytes=5000-6000"),
        );
        assert_eq!(oob_res.status(), StatusCode::RANGE_NOT_SATISFIABLE);

        let mtime_after = fs::metadata(&source_path).expect("meta").modified().expect("mtime");
        assert_eq!(mtime_before, mtime_after);
        assert_eq!(fs::read(&source_path).expect("read"), payload);
    }

    #[test]
    fn caps_chunk_size_for_files_larger_than_max_range_chunk() {
        let temp = TempDir::new().expect("temp dir");
        let registry = MediaRegistry::new();
        let size = (MAX_RANGE_CHUNK_BYTES as usize) + 128 * 1024;
        let payload = vec![0xABu8; size];
        let key = register_temp_file(&registry, temp.path(), "large.mkv", &payload);

        let res = serve_media_request(&registry, &Method::GET, &format!("/{key}"), Some("bytes=0-"));
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.body().len() as u64, MAX_RANGE_CHUNK_BYTES);
        assert_eq!(
            res.headers().get(header::CONTENT_TYPE).unwrap(),
            "video/x-matroska"
        );
    }
}
