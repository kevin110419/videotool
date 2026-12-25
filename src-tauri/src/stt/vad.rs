use crate::config::VadConfig;
use crate::stt::audio::STT_SAMPLE_RATE;
use crate::stt::SttError;
use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;
use std::sync::OnceLock;
use tokio_util::sync::CancellationToken;

/// Silero VAD v5/v6 (16kHz) 표준 프레임 크기: 512 샘플 = 32ms
pub const VAD_FRAME_SAMPLES: usize = 512;
pub const VAD_FRAME_MS: u64 = 32;
/// Silero VAD v5/v6 (16kHz) 컨텍스트 윈도우: 직전 64 샘플
const VAD_CONTEXT_SAMPLES: usize = 64;
const VAD_STATE_LEN: usize = 2 * 1 * 128;
/// 분리된 발화 구간 사이에 삽입하는 짧은 무음 구분자(320ms = 5120 샘플)
pub const COMPACTED_GAP_MS: u64 = 320;
const COMPACTED_GAP_SAMPLES: usize = (STT_SAMPLE_RATE as usize * COMPACTED_GAP_MS as usize) / 1000;

static ORT_ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeechWindow {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactedSpan {
    pub compacted_start_ms: u64,
    pub compacted_end_ms: u64,
    pub original_start_ms: u64,
    pub original_end_ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct CompactedTimeMap {
    pub spans: Vec<CompactedSpan>,
}

impl CompactedTimeMap {
    /// 압축된 VAD 오디오 상의 단일 타임스탬프(ms)를 원본 오디오 타임스탬프(ms)로 역매핑한다.
    pub fn map_timestamp(&self, compacted_ms: u64, is_end: bool) -> u64 {
        if self.spans.is_empty() {
            return compacted_ms;
        }

        for (idx, span) in self.spans.iter().enumerate() {
            if compacted_ms < span.compacted_start_ms {
                if is_end && idx > 0 {
                    return self.spans[idx - 1].original_end_ms;
                }
                return span.original_start_ms;
            }
            if compacted_ms <= span.compacted_end_ms {
                let offset = compacted_ms.saturating_sub(span.compacted_start_ms);
                return span
                    .original_start_ms
                    .saturating_add(offset)
                    .min(span.original_end_ms);
            }
        }

        self.spans.last().map(|s| s.original_end_ms).unwrap_or(compacted_ms)
    }

    /// 압축된 오디오 상의 구간 `[start_ms, end_ms]`를 원본 오디오 구간으로 역매핑한다.
    pub fn map_range(&self, compacted_start_ms: u64, compacted_end_ms: u64) -> (u64, u64) {
        let orig_start = self.map_timestamp(compacted_start_ms, false);
        let raw_end = self.map_timestamp(compacted_end_ms, true);
        let orig_end = if raw_end > orig_start {
            raw_end
        } else {
            orig_start.saturating_add(compacted_end_ms.saturating_sub(compacted_start_ms).max(100))
        };
        (orig_start, orig_end)
    }

    pub fn total_speech_ms(&self) -> u64 {
        self.spans
            .iter()
            .map(|s| s.original_end_ms.saturating_sub(s.original_start_ms))
            .sum()
    }
}

/// ONNX Runtime 동적 라이브러리를 프로세스당 1회 초기화하고 공유 환경을 반환한다.
pub fn ensure_ort_environment(ort_dylib_path: &Path) -> Result<Environment, SttError> {
    if !ort_dylib_path.is_file() {
        return Err(SttError::Vad(format!(
            "ONNX Runtime 동적 라이브러리를 찾을 수 없습니다: {}",
            ort_dylib_path.display()
        )));
    }

    let init_res = ORT_ENV.get_or_init(|| {
        ort::init_from(ort_dylib_path)
            .map_err(|err| format!("ONNX Runtime 동적 로드 실패: {err}"))?
            .with_name("videotool-silero-vad")
            .build()
            .map_err(|err| format!("ONNX Runtime 환경 생성 실패: {err}"))
    });

    init_res
        .as_ref()
        .cloned()
        .map_err(|msg| SttError::Vad(msg.clone()))
}

/// ONNX Runtime(CPU) 기반 Silero VAD 추론을 실행해 32ms 프레임별 발화 확률(0.0~1.0)을 반환한다.
pub fn score_frames_with_silero_vad<F>(
    ort_dylib_path: &Path,
    vad_model_path: &Path,
    samples: &[f32],
    cancel_token: &CancellationToken,
    mut on_progress: F,
) -> Result<Vec<f32>, SttError>
where
    F: FnMut(usize, usize),
{
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    if !vad_model_path.is_file() {
        return Err(SttError::Vad(format!(
            "Silero VAD ONNX 모델 파일을 찾을 수 없습니다: {}",
            vad_model_path.display()
        )));
    }

    let env = ensure_ort_environment(ort_dylib_path)?;

    let mut session = Session::builder(&env)
        .map_err(|err| SttError::Vad(format!("ONNX 세션 빌더 초기화 실패: {err}")))?
        .with_intra_threads(1)
        .map_err(|err| SttError::Vad(format!("ONNX 스레드 설정 실패: {err}")))?
        .commit_from_file(vad_model_path)
        .map_err(|err| SttError::Vad(format!("Silero VAD 모델 로드 실패: {err}")))?;

    let total_frames = samples.len().div_ceil(VAD_FRAME_SAMPLES);
    let mut probs = Vec::with_capacity(total_frames);
    let mut state = vec![0.0f32; VAD_STATE_LEN];
    let mut context = [0.0f32; VAD_CONTEXT_SAMPLES];
    let mut input_buf = vec![0.0f32; VAD_CONTEXT_SAMPLES + VAD_FRAME_SAMPLES];

    let report_stride = (total_frames / 20).max(1);

    for frame_idx in 0..total_frames {
        if frame_idx % 64 == 0 && cancel_token.is_cancelled() {
            return Err(SttError::Cancelled);
        }

        let start = frame_idx * VAD_FRAME_SAMPLES;
        let end = (start + VAD_FRAME_SAMPLES).min(samples.len());
        let chunk_len = end - start;

        input_buf[..VAD_CONTEXT_SAMPLES].copy_from_slice(&context);
        input_buf[VAD_CONTEXT_SAMPLES..VAD_CONTEXT_SAMPLES + chunk_len]
            .copy_from_slice(&samples[start..end]);
        if chunk_len < VAD_FRAME_SAMPLES {
            input_buf[VAD_CONTEXT_SAMPLES + chunk_len..].fill(0.0);
        }

        let input_tensor = Tensor::from_array((
            [1usize, VAD_CONTEXT_SAMPLES + VAD_FRAME_SAMPLES],
            input_buf.clone(),
        ))
        .map_err(|err| SttError::Vad(format!("VAD 입력 텐서 생성 실패: {err}")))?;
        let state_tensor = Tensor::from_array(([2usize, 1usize, 128usize], state.clone()))
            .map_err(|err| SttError::Vad(format!("VAD 상태 텐서 생성 실패: {err}")))?;
        let sr_tensor = Tensor::from_array(([1usize], vec![i64::from(STT_SAMPLE_RATE)]))
            .map_err(|err| SttError::Vad(format!("VAD 샘플레이트 텐서 생성 실패: {err}")))?;

        let outputs = session
            .run(ort::inputs![
                "input" => input_tensor,
                "state" => state_tensor,
                "sr" => sr_tensor
            ])
            .map_err(|err| SttError::Vad(format!("Silero VAD 추론 실행 실패: {err}")))?;

        let (_, out_slice) = outputs["output"]
            .try_extract_tensor::<f32>()
            .map_err(|err| SttError::Vad(format!("VAD 확률 출력 추출 실패: {err}")))?;
        let prob = out_slice.first().copied().unwrap_or(0.0).clamp(0.0, 1.0);
        probs.push(prob);

        let (_, next_state_slice) = outputs["stateN"]
            .try_extract_tensor::<f32>()
            .map_err(|err| SttError::Vad(format!("VAD 상태 출력 추출 실패: {err}")))?;
        if next_state_slice.len() == VAD_STATE_LEN {
            state.copy_from_slice(next_state_slice);
        }

        context.copy_from_slice(
            &input_buf[VAD_CONTEXT_SAMPLES + VAD_FRAME_SAMPLES - VAD_CONTEXT_SAMPLES..],
        );

        if frame_idx % report_stride == 0 || frame_idx + 1 == total_frames {
            on_progress(frame_idx + 1, total_frames);
        }
    }

    Ok(probs)
}

/// 프레임별 발화 확률 배열에 `VadConfig`(PRESET-04) 파라미터를 적용해 정제된 발화 구간 목록을 생성한다.
pub fn detect_speech_windows(
    frame_probs: &[f32],
    total_audio_ms: u64,
    config: &VadConfig,
) -> Vec<SpeechWindow> {
    if frame_probs.is_empty() || total_audio_ms == 0 {
        return Vec::new();
    }

    let threshold = config.threshold as f32;
    let neg_threshold = (threshold - 0.15).max(0.01);
    let min_speech_frames = (u64::from(config.min_speech_ms) / VAD_FRAME_MS).max(1) as usize;
    let min_silence_frames = (u64::from(config.min_silence_ms) / VAD_FRAME_MS).max(1) as usize;
    let max_speech_ms = ((config.max_speech_s * 1000.0).round() as u64).max(VAD_FRAME_MS);
    let speech_pad_ms = u64::from(config.speech_pad_ms);

    let mut raw_windows: Vec<SpeechWindow> = Vec::new();
    let mut triggered = false;
    let mut speech_start_frame: usize = 0;
    let mut silence_start_frame: Option<usize> = None;

    for (idx, &prob) in frame_probs.iter().enumerate() {
        if prob >= threshold {
            silence_start_frame = None;
            if !triggered {
                triggered = true;
                speech_start_frame = idx;
            }
        } else if triggered && prob < neg_threshold {
            let sil_start = *silence_start_frame.get_or_insert(idx);
            if idx.saturating_sub(sil_start) + 1 >= min_silence_frames {
                let speech_end_frame = sil_start;
                if speech_end_frame.saturating_sub(speech_start_frame) >= min_speech_frames {
                    raw_windows.push(SpeechWindow {
                        start_ms: (speech_start_frame as u64) * VAD_FRAME_MS,
                        end_ms: ((speech_end_frame as u64) * VAD_FRAME_MS).min(total_audio_ms),
                    });
                }
                triggered = false;
                silence_start_frame = None;
            }
        }
    }

    if triggered {
        let speech_end_frame = silence_start_frame.unwrap_or(frame_probs.len());
        if speech_end_frame.saturating_sub(speech_start_frame) >= min_speech_frames {
            raw_windows.push(SpeechWindow {
                start_ms: (speech_start_frame as u64) * VAD_FRAME_MS,
                end_ms: ((speech_end_frame as u64) * VAD_FRAME_MS).min(total_audio_ms),
            });
        }
    }

    if raw_windows.is_empty() {
        return Vec::new();
    }

    // 전후 패딩(speech_pad_ms) 적용 및 겹치는 구간 병합
    let mut padded_merged: Vec<SpeechWindow> = Vec::with_capacity(raw_windows.len());
    for win in raw_windows {
        let start_ms = win.start_ms.saturating_sub(speech_pad_ms);
        let end_ms = win.end_ms.saturating_add(speech_pad_ms).min(total_audio_ms);
        if end_ms <= start_ms {
            continue;
        }
        if let Some(last) = padded_merged.last_mut() {
            if start_ms <= last.end_ms {
                last.end_ms = last.end_ms.max(end_ms);
                continue;
            }
        }
        padded_merged.push(SpeechWindow { start_ms, end_ms });
    }

    // max_speech_s를 초과하는 장시간 발화는 최대 길이 이하로 분할(인접 경계 유지)
    let mut bounded: Vec<SpeechWindow> = Vec::with_capacity(padded_merged.len());
    for win in padded_merged {
        let mut cursor = win.start_ms;
        while cursor < win.end_ms {
            let chunk_end = cursor.saturating_add(max_speech_ms).min(win.end_ms);
            bounded.push(SpeechWindow {
                start_ms: cursor,
                end_ms: chunk_end,
            });
            cursor = chunk_end;
        }
    }

    bounded
}

/// VAD 발화 구간만 추출해 무음이 제거된 압축 16kHz PCM 오디오와 역매핑 테이블을 생성한다.
pub fn build_compacted_audio(
    samples: &[f32],
    windows: &[SpeechWindow],
) -> (Vec<f32>, CompactedTimeMap) {
    if samples.is_empty() || windows.is_empty() {
        return (Vec::new(), CompactedTimeMap::default());
    }

    let mut compacted = Vec::new();
    let mut spans = Vec::with_capacity(windows.len());

    for (idx, win) in windows.iter().enumerate() {
        // 비인접 발화 구간 사이에만 짧은 무음 구분자를 넣어 문장 경계를 보존한다.
        if idx > 0 && win.start_ms > windows[idx - 1].end_ms {
            compacted.resize(compacted.len() + COMPACTED_GAP_SAMPLES, 0.0);
        }

        let start_sample = ms_to_sample(win.start_ms).min(samples.len());
        let end_sample = ms_to_sample(win.end_ms).min(samples.len());
        if end_sample <= start_sample {
            continue;
        }

        let compacted_start_ms = sample_to_ms(compacted.len());
        compacted.extend_from_slice(&samples[start_sample..end_sample]);
        let compacted_end_ms = sample_to_ms(compacted.len());

        spans.push(CompactedSpan {
            compacted_start_ms,
            compacted_end_ms,
            original_start_ms: win.start_ms,
            original_end_ms: win.end_ms,
        });
    }

    (compacted, CompactedTimeMap { spans })
}

fn ms_to_sample(ms: u64) -> usize {
    ((ms.saturating_mul(u64::from(STT_SAMPLE_RATE))) / 1000) as usize
}

fn sample_to_ms(samples: usize) -> u64 {
    ((samples as u64).saturating_mul(1000)) / u64::from(STT_SAMPLE_RATE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_silence_and_maps_compacted_timestamps_back_to_original_audio() {
        // 총 10초(313프레임): 0~3.2s 무음, 3.2~4.8s 발화 A, 4.8~7.36s 무음, 7.36~8.96s 발화 B, 나머지 무음
        let mut probs = vec![0.02f32; 313];
        for p in &mut probs[100..150] {
            *p = 0.92;
        }
        for p in &mut probs[230..280] {
            *p = 0.88;
        }

        let cfg = VadConfig {
            threshold: 0.5,
            min_speech_ms: 250,
            min_silence_ms: 500,
            speech_pad_ms: 160,
            max_speech_s: 30.0,
            ..VadConfig::default()
        };
        let total_ms = 10_000u64;
        let windows = detect_speech_windows(&probs, total_ms, &cfg);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0], SpeechWindow { start_ms: 3040, end_ms: 4960 });
        assert_eq!(windows[1], SpeechWindow { start_ms: 7200, end_ms: 9120 });

        let samples = vec![0.1f32; (STT_SAMPLE_RATE as usize) * 10];
        let (compacted, map) = build_compacted_audio(&samples, &windows);
        assert_eq!(map.spans.len(), 2);
        assert!(compacted.len() < samples.len(), "무음 구간이 제거되어 오디오가 축소되어야 함");

        // 첫 번째 발화 구간 내부 500ms -> 원본 3040 + 500 = 3540ms
        let (s1, e1) = map.map_range(200, 1200);
        assert_eq!((s1, e1), (3240, 4240));

        // 두 번째 발화 구간 내부 매핑 확인
        let second = map.spans[1];
        let (s2, e2) = map.map_range(second.compacted_start_ms + 100, second.compacted_end_ms - 100);
        assert_eq!((s2, e2), (7300, 9020));
    }

    #[test]
    fn suppresses_short_noise_bursts_and_splits_long_speech_by_max_speech_s() {
        // 128ms(4프레임) 짧은 노이즈는 min_speech_ms=250으로 제거되어야 한다.
        let mut noisy = vec![0.01f32; 100];
        for p in &mut noisy[20..24] {
            *p = 0.95;
        }
        let windows = detect_speech_windows(&noisy, 3200, &VadConfig::default());
        assert!(windows.is_empty(), "최소 발화 길이 미만 노이즈는 제거되어야 함");

        // 25초 연속 발화에 max_speech_s = 10.0 적용 시 3개 인접 윈도우로 분할
        let long_speech = vec![0.9f32; 782];
        let cfg = VadConfig {
            max_speech_s: 10.0,
            speech_pad_ms: 0,
            ..VadConfig::default()
        };
        let split = detect_speech_windows(&long_speech, 25_000, &cfg);
        assert_eq!(split.len(), 3);
        assert_eq!(split[0], SpeechWindow { start_ms: 0, end_ms: 10_000 });
        assert_eq!(split[1], SpeechWindow { start_ms: 10_000, end_ms: 20_000 });
        assert_eq!(split[2], SpeechWindow { start_ms: 20_000, end_ms: 25_000 });
    }
}
