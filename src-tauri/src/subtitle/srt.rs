use crate::subtitle::{SubtitleError, SubtitleSegment};

/// 밀리초를 표준 SRT 타임코드(`HH:MM:SS,mmm`)로 변환한다.
pub fn format_srt_timestamp(ms: u64) -> String {
    let millis = ms % 1000;
    let total_secs = ms / 1000;
    let secs = total_secs % 60;
    let mins = (total_secs / 60) % 60;
    let hours = total_secs / 3600;
    format!("{hours:02}:{mins:02}:{secs:02},{millis:03}")
}

/// 표준 SRT 타임코드(`HH:MM:SS,mmm`, 입력 편의를 위해 `.` 밀리초 구분자도 허용)를 밀리초로 파싱한다.
pub fn parse_srt_timestamp(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    let (hms_part, ms_part) = trimmed
        .split_once(',')
        .or_else(|| trimmed.split_once('.'))
        .ok_or_else(|| format!("밀리초 구분자(,)가 누락되었습니다: '{trimmed}'"))?;

    if ms_part.len() != 3 || !ms_part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("밀리초는 3자리 숫자여야 합니다: '{trimmed}'"));
    }

    let mut parts = hms_part.split(':');
    let hours_str = parts
        .next()
        .ok_or_else(|| format!("시(HH) 항목이 누락되었습니다: '{trimmed}'"))?;
    let mins_str = parts
        .next()
        .ok_or_else(|| format!("분(MM) 항목이 누락되었습니다: '{trimmed}'"))?;
    let secs_str = parts
        .next()
        .ok_or_else(|| format!("초(SS) 항목이 누락되었습니다: '{trimmed}'"))?;
    if parts.next().is_some() {
        return Err(format!("타임코드 형식이 올바르지 않습니다: '{trimmed}'"));
    }

    if hours_str.len() < 2
        || mins_str.len() != 2
        || secs_str.len() != 2
        || !hours_str.bytes().all(|b| b.is_ascii_digit())
        || !mins_str.bytes().all(|b| b.is_ascii_digit())
        || !secs_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!("타임코드 자리수가 올바르지 않습니다: '{trimmed}'"));
    }

    let hours: u64 = hours_str
        .parse()
        .map_err(|_| format!("시(HH) 값이 범위를 벗어났습니다: '{trimmed}'"))?;
    let mins: u64 = mins_str
        .parse()
        .map_err(|_| format!("분(MM) 값이 올바르지 않습니다: '{trimmed}'"))?;
    let secs: u64 = secs_str
        .parse()
        .map_err(|_| format!("초(SS) 값이 올바르지 않습니다: '{trimmed}'"))?;
    let millis: u64 = ms_part
        .parse()
        .map_err(|_| format!("밀리초 값이 올바르지 않습니다: '{trimmed}'"))?;

    if mins >= 60 {
        return Err(format!("분(MM)은 00~59 범위여야 합니다: '{trimmed}'"));
    }
    if secs >= 60 {
        return Err(format!("초(SS)는 00~59 범위여야 합니다: '{trimmed}'"));
    }

    hours
        .checked_mul(3_600_000)
        .and_then(|h| h.checked_add(mins * 60_000))
        .and_then(|hm| hm.checked_add(secs * 1_000))
        .and_then(|hms| hms.checked_add(millis))
        .ok_or_else(|| format!("타임코드 값이 허용 범위를 초과했습니다: '{trimmed}'"))
}

fn parse_timing_line(line: &str) -> Result<(u64, u64), String> {
    let (start_raw, rest) = line
        .split_once("-->")
        .ok_or_else(|| format!("타임코드 화살표('-->')가 누락되었습니다: '{line}'"))?;
    let start_ms = parse_srt_timestamp(start_raw)?;
    // SRT 확장 위치 정보(예: `X1:0 ...`)가 뒤에 붙은 경우 첫 번째 토큰만 종료 타임코드로 취급한다.
    let end_token = rest
        .trim()
        .split_whitespace()
        .next()
        .ok_or_else(|| format!("종료 타임코드가 누락되었습니다: '{line}'"))?;
    let end_ms = parse_srt_timestamp(end_token)?;

    if end_ms <= start_ms {
        return Err(format!(
            "종료 타임코드({end_token})는 시작 타임코드({})보다 커야 합니다.",
            start_raw.trim()
        ));
    }

    Ok((start_ms, end_ms))
}

/// SRT 문자열을 파싱하여 자막 세그먼트 목록을 반환한다.
/// UTF-8 BOM 및 CRLF/CR 줄바꿈을 정규화하여 처리한다.
pub fn parse_srt(input: &str) -> Result<Vec<SubtitleSegment>, SubtitleError> {
    let stripped = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let normalized = stripped.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    let mut segments = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        while i < lines.len() && lines[i].trim().is_empty() {
            i += 1;
        }
        if i >= lines.len() {
            break;
        }

        let block_start = i;
        while i < lines.len() && !lines[i].trim().is_empty() {
            i += 1;
        }
        let block = &lines[block_start..i];

        let (timing_idx, timing_line) = if block[0].contains("-->") {
            (0usize, block[0])
        } else {
            let seq_trimmed = block[0].trim();
            if seq_trimmed.is_empty() || !seq_trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(SubtitleError::ParseError {
                    line: block_start + 1,
                    message: format!("자막 순번은 양의 정수여야 합니다: '{seq_trimmed}'"),
                });
            }
            if block.len() < 2 {
                return Err(SubtitleError::ParseError {
                    line: block_start + 1,
                    message: "타임코드 줄이 누락되었습니다.".to_string(),
                });
            }
            (1usize, block[1])
        };

        let (start_ms, end_ms) =
            parse_timing_line(timing_line).map_err(|message| SubtitleError::ParseError {
                line: block_start + timing_idx + 1,
                message,
            })?;

        let text_lines = &block[(timing_idx + 1)..];
        if text_lines.is_empty() {
            return Err(SubtitleError::ParseError {
                line: block_start + timing_idx + 1,
                message: "자막 텍스트가 비어 있습니다.".to_string(),
            });
        }

        let text = text_lines.join("\n");
        let seq = segments.len() + 1;
        segments.push(SubtitleSegment {
            id: format!("sub-{seq}"),
            start_ms,
            end_ms,
            text,
        });
    }

    if segments.is_empty() {
        return Err(SubtitleError::EmptySubtitles);
    }

    Ok(segments)
}

/// 자막 세그먼트 목록을 검증하고 SRT(LF 줄바꿈)로 직렬화한다. BOM은 파일로 저장할 때 붙인다.
pub fn serialize_srt(segments: &[SubtitleSegment]) -> Result<String, SubtitleError> {
    if segments.is_empty() {
        return Err(SubtitleError::EmptySubtitles);
    }

    let mut out = String::new();

    for (idx, seg) in segments.iter().enumerate() {
        let one_based = idx + 1;
        if seg.end_ms <= seg.start_ms {
            return Err(SubtitleError::ValidationError {
                index: one_based,
                message: "종료 타임코드는 시작 타임코드보다 커야 합니다.".to_string(),
            });
        }

        let normalized_text = seg.text.replace("\r\n", "\n").replace('\r', "\n");
        if normalized_text.trim().is_empty() {
            return Err(SubtitleError::ValidationError {
                index: one_based,
                message: "자막 텍스트가 비어 있습니다.".to_string(),
            });
        }

        if normalized_text.split('\n').any(|line| line.trim().is_empty()) {
            return Err(SubtitleError::ValidationError {
                index: one_based,
                message: "SRT 규격상 단일 자막 내부에 빈 줄을 포함할 수 없습니다.".to_string(),
            });
        }

        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&one_based.to_string());
        out.push('\n');
        out.push_str(&format_srt_timestamp(seg.start_ms));
        out.push_str(" --> ");
        out.push_str(&format_srt_timestamp(seg.end_ms));
        out.push('\n');
        out.push_str(&normalized_text);
        out.push('\n');
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subtitle::{export_srt_file, import_srt_file};
    use tempfile::TempDir;

    #[test]
    fn formats_and_parses_boundary_timestamps() {
        assert_eq!(format_srt_timestamp(0), "00:00:00,000");
        assert_eq!(parse_srt_timestamp("00:00:00,000").unwrap(), 0);

        let one_ms = 1;
        assert_eq!(format_srt_timestamp(one_ms), "00:00:00,001");
        assert_eq!(parse_srt_timestamp("00:00:00,001").unwrap(), one_ms);

        // 99:59:59,999 경계값
        let max_two_digit_hour = (99 * 3600 + 59 * 60 + 59) * 1000 + 999;
        assert_eq!(format_srt_timestamp(max_two_digit_hour), "99:59:59,999");
        assert_eq!(
            parse_srt_timestamp("99:59:59,999").unwrap(),
            max_two_digit_hour
        );

        // 100시간 이상 장시간 영상 타임코드 지원
        let over_100h = (120 * 3600 + 5 * 60 + 9) * 1000 + 42;
        assert_eq!(format_srt_timestamp(over_100h), "120:05:09,042");
        assert_eq!(parse_srt_timestamp("120:05:09,042").unwrap(), over_100h);

        // 잘못된 분/초/밀리초 거부
        assert!(parse_srt_timestamp("00:60:00,000").is_err());
        assert!(parse_srt_timestamp("00:00:60,000").is_err());
        assert!(parse_srt_timestamp("00:00:00,99").is_err());
        assert!(parse_srt_timestamp("0:00:00,000").is_err());
    }

    #[test]
    fn parses_multiline_utf8_multilingual_bom_and_crlf_srt() {
        let input = "\u{FEFF}1\r\n00:00:00,000 --> 00:00:02,500\r\n안녕하세요, 첫 번째 자막입니다.\r\n두 번째 줄 텍스트\r\n\r\n2\r\n00:00:03,000 --> 00:00:05,750\r\nHello world! 日本語テスト · 中文测试 · 🎬\r\n\r\n3\r\n01:02:03,456 --> 01:02:05,000 X1:100 X2:200\r\nLine A\r\nLine B\r\nLine C\r\n";
        let parsed = parse_srt(input).expect("parse valid srt");

        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].start_ms, 0);
        assert_eq!(parsed[0].end_ms, 2_500);
        assert_eq!(
            parsed[0].text,
            "안녕하세요, 첫 번째 자막입니다.\n두 번째 줄 텍스트"
        );
        assert_eq!(parsed[1].start_ms, 3_000);
        assert_eq!(parsed[1].end_ms, 5_750);
        assert_eq!(parsed[1].text, "Hello world! 日本語テスト · 中文测试 · 🎬");
        assert_eq!(parsed[2].start_ms, 3_723_456);
        assert_eq!(parsed[2].end_ms, 3_725_000);
        assert_eq!(parsed[2].text, "Line A\nLine B\nLine C");
    }

    #[test]
    fn rejects_invalid_srt_ranges_and_malformed_blocks() {
        // 종료 <= 시작
        assert!(parse_srt("1\n00:00:05,000 --> 00:00:05,000\nSame\n").is_err());
        assert!(parse_srt("1\n00:00:05,000 --> 00:00:04,999\nInverted\n").is_err());
        // 텍스트 누락
        assert!(parse_srt("1\n00:00:01,000 --> 00:00:02,000\n").is_err());
        // 빈 파일
        assert!(parse_srt("   \n\r\n").is_err());
        // 잘못된 순번
        assert!(parse_srt("abc\n00:00:01,000 --> 00:00:02,000\nText\n").is_err());
    }

    #[test]
    fn serialize_and_file_round_trip_preserves_data_without_bom() {
        let segments = vec![
            SubtitleSegment {
                id: "sub-1".to_string(),
                start_ms: 0,
                end_ms: 1_234,
                text: "첫째 줄\n둘째 줄 (한국어)".to_string(),
            },
            SubtitleSegment {
                id: "sub-2".to_string(),
                start_ms: 1_234,
                end_ms: 3_600_999,
                text: "English & 日本語 & Español & 😀".to_string(),
            },
        ];

        let dir = TempDir::new().expect("temp dir");
        let export_path = dir.path().join("exported"); // 확장자 미포함 시 .srt 자동 부여
        let result = export_srt_file(&export_path, &segments, false).expect("export srt");

        assert!(result.path.ends_with(".srt"));
        assert_eq!(result.encoding, "utf-8");
        assert_eq!(result.segment_count, 2);

        let raw_bytes = std::fs::read(&result.path).expect("read exported bytes");
        assert!(
            !raw_bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
            "UTF-8 BOM이 없어야 합니다."
        );
        let raw_text = String::from_utf8(raw_bytes).expect("valid utf-8");
        assert!(raw_text.contains("00:00:00,000 --> 00:00:01,234\n첫째 줄\n둘째 줄 (한국어)\n"));

        let reimported =
            import_srt_file(std::path::Path::new(&result.path)).expect("reimport exported srt");
        assert_eq!(reimported.segments, segments);
    }

    #[test]
    fn serialize_rejects_blank_line_inside_segment_and_invalid_range() {
        let blank_line_seg = vec![SubtitleSegment {
            id: "sub-1".to_string(),
            start_ms: 0,
            end_ms: 1_000,
            text: "첫 줄\n\n둘째 줄".to_string(),
        }];
        assert!(serialize_srt(&blank_line_seg).is_err());

        let invalid_range_seg = vec![SubtitleSegment {
            id: "sub-1".to_string(),
            start_ms: 2_000,
            end_ms: 1_000,
            text: "잘못된 범위".to_string(),
        }];
        assert!(serialize_srt(&invalid_range_seg).is_err());
    }

    #[test]
    fn import_rejects_non_srt_extension_and_invalid_utf8() {
        let dir = TempDir::new().expect("temp dir");

        let vtt_path = dir.path().join("sample.vtt");
        std::fs::write(&vtt_path, "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHi\n").unwrap();
        assert!(matches!(
            import_srt_file(&vtt_path),
            Err(SubtitleError::UnsupportedFormat(_))
        ));

        let bad_utf8_path = dir.path().join("broken.srt");
        std::fs::write(&bad_utf8_path, [0xFF, 0xFE, 0x00, 0x41]).unwrap();
        assert!(matches!(
            import_srt_file(&bad_utf8_path),
            Err(SubtitleError::InvalidUtf8(_))
        ));
    }
}
