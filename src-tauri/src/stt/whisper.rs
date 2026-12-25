use crate::config::WhisperConfig;
use crate::jobs::{JobContext, JobError};
use crate::media::hide_console_window;
use crate::runtime::devices::GpuEnv;
use crate::stt::SttError;
use serde::Deserialize;
use std::fs;
use std::path::Path;
use tokio::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhisperRawSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhisperTranscript {
    pub detected_language: String,
    pub segments: Vec<WhisperRawSegment>,
}

#[derive(Debug)]
pub enum WhisperExecError {
    Cancelled,
    ProcessFailed {
        exit_code: Option<i32>,
        stderr: String,
    },
    OutputRead(String),
}

/// 내장 config.toml의 `[whisper]` 파라미터(PRESET-04)를 `whisper-cli` 명령 인자로 변환한다.
pub fn build_whisper_args(
    model_path: &Path,
    wav_path: &Path,
    output_prefix: &Path,
    config: &WhisperConfig,
    force_cpu: bool,
) -> Vec<String> {
    let mut args = vec![
        "-m".to_string(),
        model_path.to_string_lossy().into_owned(),
        "-f".to_string(),
        wav_path.to_string_lossy().into_owned(),
        "-l".to_string(),
        config.language.clone(),
        "-oj".to_string(),
        "-of".to_string(),
        output_prefix.to_string_lossy().into_owned(),
        "-pp".to_string(),
    ];

    if config.threads > 0 {
        args.push("-t".to_string());
        args.push(config.threads.to_string());
    }

    args.push("-bs".to_string());
    args.push(config.beam_size.to_string());

    args.push("-bo".to_string());
    args.push(config.best_of.to_string());

    args.push("-tp".to_string());
    args.push(format!("{:.2}", config.temperature));

    args.push("-nth".to_string());
    args.push(format!("{:.2}", config.no_speech_threshold));

    args.push("-et".to_string());
    args.push(format!("{:.2}", config.entropy_threshold));

    args.push("-lpt".to_string());
    args.push(format!("{:.2}", config.logprob_threshold));

    if !config.use_previous_context {
        args.push("-mc".to_string());
        args.push("0".to_string());
    }

    if force_cpu {
        args.push("-ng".to_string());
    }

    args
}

/// `whisper-cli -pp`의 stderr 출력에서 진행률(%)을 파싱한다.
pub fn parse_whisper_progress_line(line: &str) -> Option<u8> {
    let idx = line.find("progress")?;
    let tail = &line[idx..];
    let eq_idx = tail.find('=')?;
    let after_eq = tail[eq_idx + 1..].trim_start();
    let digits: String = after_eq.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u8>().ok().map(|v| v.min(100))
}

#[derive(Debug, Deserialize)]
struct WhisperJsonRoot {
    #[serde(default)]
    result: Option<WhisperJsonResultMeta>,
    #[serde(default)]
    transcription: Vec<WhisperJsonItem>,
}

#[derive(Debug, Deserialize)]
struct WhisperJsonResultMeta {
    #[serde(default)]
    language: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WhisperJsonItem {
    #[serde(default)]
    offsets: Option<WhisperJsonOffsets>,
    #[serde(default)]
    timestamps: Option<WhisperJsonTimestamps>,
    #[serde(default)]
    text: String,
}

#[derive(Debug, Deserialize)]
struct WhisperJsonOffsets {
    from: i64,
    to: i64,
}

#[derive(Debug, Deserialize)]
struct WhisperJsonTimestamps {
    from: String,
    to: String,
}

pub fn parse_whisper_json(raw: &str) -> Result<WhisperTranscript, SttError> {
    let parsed: WhisperJsonRoot = serde_json::from_str(raw)
        .map_err(|err| SttError::WhisperParse(format!("JSON 파싱 실패: {err}")))?;

    let detected_language = parsed
        .result
        .and_then(|r| r.language)
        .map(|lang| lang.trim().to_ascii_lowercase())
        .filter(|lang| !lang.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    let mut segments = Vec::new();
    for item in parsed.transcription {
        let cleaned = normalize_whisper_text(&item.text);
        if cleaned.is_empty() {
            continue;
        }

        let bounds = if let Some(offsets) = item.offsets {
            Some((
                u64::try_from(offsets.from.max(0)).unwrap_or(0),
                u64::try_from(offsets.to.max(0)).unwrap_or(0),
            ))
        } else if let Some(ts) = item.timestamps {
            match (
                parse_whisper_timestamp_ms(&ts.from),
                parse_whisper_timestamp_ms(&ts.to),
            ) {
                (Some(from), Some(to)) => Some((from, to)),
                _ => None,
            }
        } else {
            None
        };

        if let Some((start_ms, raw_end_ms)) = bounds {
            let end_ms = if raw_end_ms > start_ms {
                raw_end_ms
            } else {
                start_ms.saturating_add(100)
            };
            segments.push(WhisperRawSegment {
                start_ms,
                end_ms,
                text: cleaned,
            });
        }
    }

    Ok(WhisperTranscript {
        detected_language,
        segments,
    })
}

fn normalize_whisper_text(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !is_blank_audio_marker(line))
        .collect();
    lines.join("\n")
}

fn is_blank_audio_marker(line: &str) -> bool {
    matches!(
        line.to_ascii_uppercase().as_str(),
        "[BLANK_AUDIO]" | "(BLANK AUDIO)" | "[SILENCE]" | "[NO_SPEECH]"
    )
}

fn parse_whisper_timestamp_ms(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    let normalized = trimmed.replace('.', ",");
    let (hms, ms_str) = normalized.split_once(',')?;
    let mut parts = hms.split(':');
    let hours: u64 = parts.next()?.parse().ok()?;
    let minutes: u64 = parts.next()?.parse().ok()?;
    let seconds: u64 = parts.next()?.parse().ok()?;
    let millis: u64 = ms_str.parse().ok()?;
    Some(hours * 3_600_000 + minutes * 60_000 + seconds * 1_000 + millis)
}

pub fn format_language_label(code: &str) -> String {
    let normalized = code.trim().to_ascii_lowercase();
    let display = match normalized.as_str() {
        "ko" => "한국어",
        "en" => "영어",
        "ja" => "일본어",
        "zh" => "중국어",
        "es" => "스페인어",
        "fr" => "프랑스어",
        "de" => "독일어",
        "ru" => "러시아어",
        "pt" => "포르투갈어",
        "it" => "이탈리아어",
        "vi" => "베트남어",
        "th" => "태국어",
        "id" => "인도네시아어",
        "unknown" | "" => return "감지되지 않음".to_string(),
        _ => return normalized,
    };
    format!("{display} ({normalized})")
}

/// `whisper-cli` 사이드카를 실행하고 실시간 진행률을 보고한 뒤 JSON 출력을 파싱한다.
pub async fn execute_whisper_cli(
    ctx: &JobContext,
    whisper_cli_path: &Path,
    model_path: &Path,
    wav_path: &Path,
    output_prefix: &Path,
    config: &WhisperConfig,
    force_cpu: bool,
    gpu_env: Option<GpuEnv>,
    progress_start: u8,
    progress_end: u8,
) -> Result<WhisperTranscript, WhisperExecError> {
    if ctx.is_cancelled() {
        return Err(WhisperExecError::Cancelled);
    }

    let args = build_whisper_args(model_path, wav_path, output_prefix, config, force_cpu);
    let mut cmd = Command::new(whisper_cli_path);
    hide_console_window(&mut cmd);
    if let Some(bin_dir) = whisper_cli_path.parent() {
        cmd.current_dir(bin_dir);
    }
    cmd.args(&args);
    cmd.envs(gpu_env);

    let span = u16::from(progress_end.saturating_sub(progress_start));
    let mut last_reported = progress_start;

    let capture = ctx
        .run_subprocess_with_stderr_lines(cmd, |line| {
            if let Some(pct) = parse_whisper_progress_line(line) {
                let mapped = progress_start
                    .saturating_add(((u16::from(pct) * span) / 100) as u8)
                    .min(progress_end);
                if mapped > last_reported {
                    last_reported = mapped;
                    ctx.report_progress(mapped, format!("Whisper 음성 인식 중... ({pct}%)"));
                }
            }
        })
        .await
        .map_err(|err| match err {
            JobError::Cancelled => WhisperExecError::Cancelled,
            other => WhisperExecError::ProcessFailed {
                exit_code: None,
                stderr: other.to_string(),
            },
        })?;

    if !capture.success {
        return Err(WhisperExecError::ProcessFailed {
            exit_code: capture.exit_code,
            stderr: capture.stderr,
        });
    }

    let json_path = format!("{}.json", output_prefix.to_string_lossy());
    let json_raw = fs::read_to_string(&json_path).map_err(|err| {
        WhisperExecError::OutputRead(format!("Whisper JSON 출력 읽기 실패 ({json_path}): {err}"))
    })?;

    parse_whisper_json(&json_raw).map_err(|err| WhisperExecError::OutputRead(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn builds_cli_args_from_preset_04_whisper_config() {
        let cfg = WhisperConfig {
            threads: 6,
            beam_size: 4,
            best_of: 3,
            temperature: 0.25,
            no_speech_threshold: 0.55,
            entropy_threshold: 2.8,
            logprob_threshold: -0.75,
            use_previous_context: false,
            language: "ko".to_string(),
            ..WhisperConfig::default()
        };
        let args = build_whisper_args(
            &PathBuf::from("models/ggml-large-v3-turbo-q8_0.bin"),
            &PathBuf::from("tmp/vad.wav"),
            &PathBuf::from("tmp/out"),
            &cfg,
            false,
        );

        assert!(args.windows(2).any(|w| w == ["-l", "ko"]));
        assert!(args.windows(2).any(|w| w == ["-lpt", "-0.75"]));
        assert!(args.windows(2).any(|w| w == ["-mc", "0"]));
        assert!(args.contains(&"-oj".to_string()));
        assert!(args.contains(&"-pp".to_string()));
        assert!(args.windows(2).any(|w| w == ["-t", "6"]));
        assert!(args.windows(2).any(|w| w == ["-bs", "4"]));
        assert!(args.windows(2).any(|w| w == ["-bo", "3"]));
        assert!(args.windows(2).any(|w| w == ["-tp", "0.25"]));
        assert!(args.windows(2).any(|w| w == ["-nth", "0.55"]));
        assert!(args.windows(2).any(|w| w == ["-et", "2.80"]));
        assert!(!args.contains(&"-ng".to_string()));

        // threads=0일 때는 -t 인자를 생략하고 force_cpu=true일 때 -ng를 추가한다.
        let default_args = build_whisper_args(
            &PathBuf::from("m.bin"),
            &PathBuf::from("a.wav"),
            &PathBuf::from("o"),
            &WhisperConfig::default(),
            true,
        );
        assert!(!default_args.contains(&"-t".to_string()));
        assert!(!default_args.contains(&"-mc".to_string()));
        assert!(default_args.windows(2).any(|w| w == ["-l", "auto"]));
        assert!(default_args.contains(&"-ng".to_string()));
    }

    #[test]
    fn parses_progress_lines_and_multilingual_whisper_json() {
        assert_eq!(
            parse_whisper_progress_line("whisper_print_progress_callback: progress =  75%"),
            Some(75)
        );
        assert_eq!(parse_whisper_progress_line("progress = 100%"), Some(100));
        assert_eq!(parse_whisper_progress_line("unrelated log line"), None);

        let sample_json = r#"{
            "result": { "language": "ko" },
            "transcription": [
                {
                    "timestamps": { "from": "00:00:00,000", "to": "00:00:02,350" },
                    "offsets": { "from": 0, "to": 2350 },
                    "text": " 안녕하세요, 테스트입니다. "
                },
                {
                    "offsets": { "from": 2350, "to": 3000 },
                    "text": " [BLANK_AUDIO] "
                },
                {
                    "timestamps": { "from": "00:00:03,100", "to": "00:00:05,500" },
                    "text": "Hello world"
                }
            ]
        }"#;

        let transcript = parse_whisper_json(sample_json).expect("parse whisper json");
        assert_eq!(transcript.detected_language, "ko");
        assert_eq!(format_language_label(&transcript.detected_language), "한국어 (ko)");
        assert_eq!(transcript.segments.len(), 2);
        assert_eq!(transcript.segments[0].start_ms, 0);
        assert_eq!(transcript.segments[0].end_ms, 2350);
        assert_eq!(transcript.segments[0].text, "안녕하세요, 테스트입니다.");
        assert_eq!(transcript.segments[1].start_ms, 3100);
        assert_eq!(transcript.segments[1].end_ms, 5500);
        assert_eq!(transcript.segments[1].text, "Hello world");
    }
}
