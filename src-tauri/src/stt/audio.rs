use crate::jobs::{JobContext, JobError};
use crate::media::hide_console_window;
use crate::stt::SttError;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use tokio::process::Command;

pub const STT_SAMPLE_RATE: u32 = 16_000;

/// FFmpeg로 입력 동영상/오디오에서 16kHz mono PCM s16le WAV를 추출한다.
/// 원본 파일은 읽기 전용(-i)으로만 참조하며 출력 WAV는 작업 임시 디렉터리에 생성한다.
pub async fn extract_audio_16k_mono_wav(
    ctx: &JobContext,
    ffmpeg_path: &Path,
    input_media: &Path,
    output_wav: &Path,
) -> Result<(), SttError> {
    ctx.check_cancelled().map_err(|_| SttError::Cancelled)?;

    if let Some(parent) = output_wav.parent() {
        fs::create_dir_all(parent).map_err(|source| SttError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let mut cmd = Command::new(ffmpeg_path);
    hide_console_window(&mut cmd);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-y",
        "-i",
    ])
    .arg(input_media)
    .args([
        "-vn",
        "-ac",
        "1",
        "-ar",
        "16000",
        "-c:a",
        "pcm_s16le",
    ])
    .arg(output_wav);

    let output = ctx
        .run_subprocess_with_stderr_lines(cmd, |_| {})
        .await
        .map_err(|err| match err {
            JobError::Cancelled => SttError::Cancelled,
            other => SttError::AudioExtract(other.to_string()),
        })?;

    if !output.success {
        let lower = output.stderr.to_ascii_lowercase();
        if lower.contains("does not contain any stream")
            || lower.contains("output file does not contain any stream")
        {
            return Err(SttError::NoAudioStream(
                input_media.to_string_lossy().into_owned(),
            ));
        }
        let detail = if output.stderr.is_empty() {
            format!("FFmpeg 종료 코드: {:?}", output.exit_code)
        } else {
            output.stderr
        };
        return Err(SttError::AudioExtract(detail));
    }

    if !output_wav.is_file() {
        return Err(SttError::AudioExtract(
            "추출된 16kHz WAV 파일을 찾을 수 없습니다.".to_string(),
        ));
    }

    Ok(())
}

/// 16kHz mono PCM s16le WAV 파일을 읽어 [-1.0, 1.0] 범위 f32 샘플 벡터로 반환한다.
pub fn read_wav_pcm_f32(path: &Path) -> Result<Vec<f32>, SttError> {
    let bytes = fs::read(path).map_err(|source| SttError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_wav_pcm_f32(&bytes)
}

pub fn parse_wav_pcm_f32(bytes: &[u8]) -> Result<Vec<f32>, SttError> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(SttError::AudioExtract(
            "유효한 RIFF/WAVE 파일 형식이 아닙니다.".to_string(),
        ));
    }

    let mut pos = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;

        let available = bytes.len().saturating_sub(pos);
        let actual_size = chunk_size.min(available);
        let chunk_data = &bytes[pos..pos + actual_size];

        if chunk_id == b"fmt " && chunk_data.len() >= 16 {
            audio_format = Some(u16::from_le_bytes([chunk_data[0], chunk_data[1]]));
            channels = Some(u16::from_le_bytes([chunk_data[2], chunk_data[3]]));
            sample_rate = Some(u32::from_le_bytes([
                chunk_data[4],
                chunk_data[5],
                chunk_data[6],
                chunk_data[7],
            ]));
            bits_per_sample = Some(u16::from_le_bytes([chunk_data[14], chunk_data[15]]));
        } else if chunk_id == b"data" {
            data_slice = Some(chunk_data);
            break;
        }

        // RIFF 청크는 짝수 바이트 경계로 정렬된다.
        let padded = chunk_size.saturating_add(chunk_size & 1);
        pos = pos.saturating_add(padded);
    }

    if audio_format != Some(1) || channels != Some(1) || bits_per_sample != Some(16) {
        return Err(SttError::AudioExtract(format!(
            "지원하지 않는 WAV 포맷입니다 (format={audio_format:?}, channels={channels:?}, bits={bits_per_sample:?})."
        )));
    }
    if sample_rate != Some(STT_SAMPLE_RATE) {
        return Err(SttError::AudioExtract(format!(
            "WAV 샘플레이트가 16kHz가 아닙니다: {sample_rate:?}"
        )));
    }

    let data = data_slice.ok_or_else(|| {
        SttError::AudioExtract("WAV 파일에 data 청크가 없습니다.".to_string())
    })?;

    let sample_count = data.len() / 2;
    let mut samples = Vec::with_capacity(sample_count);
    for pair in data.chunks_exact(2) {
        let raw = i16::from_le_bytes([pair[0], pair[1]]);
        samples.push(f32::from(raw) / 32_768.0);
    }
    Ok(samples)
}

/// f32 샘플([-1.0, 1.0])을 mono PCM s16le WAV 파일로 기록한다.
pub fn write_wav_pcm_f32(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), SttError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| SttError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let data_bytes = u32::try_from(samples.len().saturating_mul(2)).map_err(|_| {
        SttError::AudioExtract("WAV 데이터 크기가 4GB RIFF 한도를 초과했습니다.".to_string())
    })?;
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sample_rate.saturating_mul(2);

    let file = File::create(path).map_err(|source| SttError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut writer = BufWriter::new(file);

    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&riff_size.to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    header[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    header[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&2u16.to_le_bytes()); // block align
    header[34..36].copy_from_slice(&16u16.to_le_bytes()); // bits per sample
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());

    writer.write_all(&header).map_err(|source| SttError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    for &sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        let pcm = (clamped * 32_767.0).round() as i16;
        writer
            .write_all(&pcm.to_le_bytes())
            .map_err(|source| SttError::Io {
                path: path.to_path_buf(),
                source,
            })?;
    }

    writer.flush().map_err(|source| SttError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn wav_pcm_f32_round_trips_and_skips_list_metadata_chunks() {
        let temp = TempDir::new().expect("temp dir");
        let wav_path = temp.path().join("sample.wav");
        let input = vec![0.0f32, 0.25, -0.5, 0.75, -1.0];

        write_wav_pcm_f32(&wav_path, &input, STT_SAMPLE_RATE).expect("write wav");
        let loaded = read_wav_pcm_f32(&wav_path).expect("read wav");
        assert_eq!(loaded.len(), input.len());
        for (a, b) in input.iter().zip(loaded.iter()) {
            assert!((a - b).abs() < 0.001, "sample mismatch: {a} vs {b}");
        }

        // FFmpeg가 삽입하는 LIST 메타데이터 청크가 fmt와 data 사이에 있어도 정상 파싱한다.
        let raw = fs::read(&wav_path).expect("read raw wav");
        let mut with_list = Vec::new();
        with_list.extend_from_slice(&raw[0..36]);
        with_list.extend_from_slice(b"LIST");
        with_list.extend_from_slice(&4u32.to_le_bytes());
        with_list.extend_from_slice(b"INFO");
        with_list.extend_from_slice(&raw[36..]);
        let new_riff_size = (with_list.len() - 8) as u32;
        with_list[4..8].copy_from_slice(&new_riff_size.to_le_bytes());

        let parsed = parse_wav_pcm_f32(&with_list).expect("parse wav with LIST chunk");
        assert_eq!(parsed.len(), input.len());
    }
}
