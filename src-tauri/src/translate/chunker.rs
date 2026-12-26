use crate::subtitle::SubtitleSegment;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::ops::Range;

/// 번역 대상 언어. `prompt_name`은 모델에 전달하는 이름이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetLanguage {
    pub code: &'static str,
    pub label: &'static str,
    pub prompt_name: &'static str,
}

const fn language(
    code: &'static str,
    label: &'static str,
    prompt_name: &'static str,
) -> TargetLanguage {
    TargetLanguage {
        code,
        label,
        prompt_name,
    }
}

/// PRESET-09 확정: 번역 대상 언어. 첫 항목이 기본값이다.
pub const TARGET_LANGUAGES: [TargetLanguage; 14] = [
    language("ko", "한국어 (ko)", "한국어 (ko)"),
    language("en", "영어 (en)", "English"),
    language("ja", "일본어 (ja)", "Japanese"),
    language("zh-Hans", "중국어 간체 (zh-Hans)", "Simplified Chinese"),
    language("zh-Hant", "중국어 번체 (zh-Hant)", "Traditional Chinese"),
    language("es", "스페인어 (es)", "Spanish"),
    language("fr", "프랑스어 (fr)", "French"),
    language("de", "독일어 (de)", "German"),
    language("ru", "러시아어 (ru)", "Russian"),
    language("pt", "포르투갈어 (pt)", "Portuguese"),
    language("it", "이탈리아어 (it)", "Italian"),
    language("vi", "베트남어 (vi)", "Vietnamese"),
    language("th", "태국어 (th)", "Thai"),
    language("id", "인도네시아어 (id)", "Indonesian"),
];

pub fn find_target_language(code: &str) -> Option<TargetLanguage> {
    TARGET_LANGUAGES.into_iter().find(|lang| lang.code == code)
}

/// PRESET-09 확정: 번역 스타일
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranslateStyle {
    #[default]
    Conversational,
    Formal,
    Literal,
}

impl TranslateStyle {
    pub const ALL: [Self; 3] = [Self::Conversational, Self::Formal, Self::Literal];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Conversational => "conversational",
            Self::Formal => "formal",
            Self::Literal => "literal",
        }
    }

    fn prompt(self) -> &'static str {
        match self {
            Self::Conversational => "Style: natural, conversational broadcast subtitles. Use concise spoken phrasing and idiomatic expressions. Keep the speaker's tone.",
            Self::Formal => "Style: formal and polite. Use complete sentences and a consistent formal register. Avoid slang.",
            Self::Literal => "Style: literal. Stay as close as possible to the source wording and structure while remaining grammatical. Do not add, omit, or adapt content.",
        }
    }
}

/// PRESET-06: 기본 청킹·Sliding Window 및 추론 설정 (코드 고정 프리셋)
pub const DEFAULT_CHUNK_SIZE: usize = 20;
pub const DEFAULT_CONTEXT_BEFORE: usize = 3;
pub const DEFAULT_CONTEXT_AFTER: usize = 2;
pub const DEFAULT_TEMPERATURE: f64 = 0.2;
pub const DEFAULT_N_CTX: u32 = 8192;

const MAX_SINGLE_ITEM_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedSubtitleItem {
    pub id: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationChunk {
    pub start_index: usize,
    pub end_index: usize,
    pub context_before: Vec<IndexedSubtitleItem>,
    pub items: Vec<IndexedSubtitleItem>,
    pub context_after: Vec<IndexedSubtitleItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkTranslationStats {
    pub initial_chunk_count: usize,
    pub split_retry_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkCallError {
    /// JSON 파싱 오류, 세그먼트 누락/중복/개수 불일치, 빈 텍스트 등 — 청크 분할 재시도 대상
    Validation(String),
    /// llama-server 비정상 종료·GPU OOM·연결 단절 등 — 파이프라인 레벨 CPU 폴백 대상
    BackendFailure {
        exit_code: Option<i32>,
        stderr: String,
    },
    /// 사용자 취소 요청
    Cancelled,
}

/// 원본 세그먼트 배열에서 `[start_index..end_index)` 구간과 전후 Sliding Window 문맥을 구성한다.
pub fn build_windowed_chunk(
    segments: &[SubtitleSegment],
    start_index: usize,
    end_index: usize,
    context_before: usize,
    context_after: usize,
) -> TranslationChunk {
    let clamped_start = start_index.min(segments.len());
    let clamped_end = end_index.min(segments.len()).max(clamped_start);

    let before_start = clamped_start.saturating_sub(context_before);
    let after_end = clamped_end.saturating_add(context_after).min(segments.len());

    let to_item = |(idx, seg): (usize, &SubtitleSegment)| IndexedSubtitleItem {
        id: idx + 1,
        text: seg.text.clone(),
    };

    TranslationChunk {
        start_index: clamped_start,
        end_index: clamped_end,
        context_before: segments[before_start..clamped_start]
            .iter()
            .enumerate()
            .map(|(offset, seg)| to_item((before_start + offset, seg)))
            .collect(),
        items: segments[clamped_start..clamped_end]
            .iter()
            .enumerate()
            .map(|(offset, seg)| to_item((clamped_start + offset, seg)))
            .collect(),
        context_after: segments[clamped_end..after_end]
            .iter()
            .enumerate()
            .map(|(offset, seg)| to_item((clamped_end + offset, seg)))
            .collect(),
    }
}

/// 전체 자막을 `chunk_size` 단위 Sliding Window 청크 목록으로 분할한다.
pub fn build_translation_chunks(
    segments: &[SubtitleSegment],
    chunk_size: usize,
    context_before: usize,
    context_after: usize,
) -> Vec<TranslationChunk> {
    if segments.is_empty() {
        return Vec::new();
    }
    let step = chunk_size.max(1);
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < segments.len() {
        let end = (start + step).min(segments.len());
        chunks.push(build_windowed_chunk(
            segments,
            start,
            end,
            context_before,
            context_after,
        ));
        start = end;
    }
    chunks
}

/// PRESET-06 확정 시스템 프롬프트의 규칙 뒤에 줄 길이(0이면 제한 없음)와 PRESET-09 스타일 문구를 붙인다.
pub fn build_system_prompt(
    target_language_label: &str,
    style: TranslateStyle,
    max_line_chars: u32,
) -> String {
    let mut prompt = format!(
        "You are a professional subtitle translator.\n\
Translate every subtitle item in `items` into natural {target_language_label} suitable for video subtitles.\n\
Rules:\n\
1. `context_before` and `context_after` are read-only surrounding context. NEVER include them in the output.\n\
2. Return ONLY a valid JSON object matching the required schema: {{\"translations\": [{{\"id\": <integer>, \"text\": \"<translated text>\"}}]}}.\n\
3. Preserve EVERY `id` from `items` with the exact same count and order. NEVER omit, merge, split, duplicate, or invent IDs.\n\
4. Keep line breaks meaningful and never leave any `text` empty or containing blank lines."
    );
    if max_line_chars > 0 {
        prompt.push_str(&format!(
            "\n5. Keep each line of `text` within about {max_line_chars} characters. Break longer text into multiple lines at natural phrase boundaries. NEVER drop content to fit."
        ));
    }
    prompt.push('\n');
    prompt.push_str(style.prompt());
    prompt
}

/// PRESET-06 확정 유저 프롬프트(JSON 페이로드) 생성기.
pub fn build_user_prompt(chunk: &TranslationChunk, target_language_label: &str) -> String {
    let payload = json!({
        "target_language": target_language_label,
        "context_before": chunk.context_before,
        "items": chunk.items,
        "context_after": chunk.context_after,
    });
    serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string())
}

/// `llama-server`의 `response_format` (`json_schema`) 제약 디코딩용 JSON Schema를 생성한다.
pub fn build_translation_json_schema(expected_count: usize) -> Value {
    json!({
        "type": "object",
        "properties": {
            "translations": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "integer" },
                        "text": { "type": "string" }
                    },
                    "required": ["id", "text"],
                    "additionalProperties": false
                },
                "minItems": expected_count,
                "maxItems": expected_count
            }
        },
        "required": ["translations"],
        "additionalProperties": false
    })
}

#[derive(Debug, Deserialize)]
struct TranslationBatchResponse {
    translations: Vec<TranslationBatchEntry>,
}

#[derive(Debug, Deserialize)]
struct TranslationBatchEntry {
    id: usize,
    text: String,
}

/// LLM 응답 문자열을 파싱하고 예상 ID·개수·비어 있지 않은 텍스트 정합성을 엄격히 검증한다.
pub fn parse_and_validate_chunk_response(
    raw_content: &str,
    expected_ids: &[usize],
) -> Result<Vec<(usize, String)>, String> {
    let cleaned_json = extract_json_payload(raw_content);
    let parsed: TranslationBatchResponse = serde_json::from_str(cleaned_json)
        .map_err(|err| format!("번역 JSON 파싱 실패: {err}"))?;

    if parsed.translations.len() != expected_ids.len() {
        return Err(format!(
            "번역 세그먼트 개수 불일치: 예상 {}개, 실제 {}개",
            expected_ids.len(),
            parsed.translations.len()
        ));
    }

    let expected_set: HashSet<usize> = expected_ids.iter().copied().collect();
    let mut mapped: HashMap<usize, String> = HashMap::with_capacity(expected_ids.len());

    for entry in parsed.translations {
        if !expected_set.contains(&entry.id) {
            return Err(format!("예상하지 않은 세그먼트 ID({})가 포함되었습니다.", entry.id));
        }
        if mapped.contains_key(&entry.id) {
            return Err(format!("중복된 세그먼트 ID({})가 반환되었습니다.", entry.id));
        }
        let normalized_text = normalize_translated_text(&entry.text);
        if normalized_text.is_empty() {
            return Err(format!("세그먼트 ID({})의 번역 텍스트가 비어 있습니다.", entry.id));
        }
        mapped.insert(entry.id, normalized_text);
    }

    let mut ordered = Vec::with_capacity(expected_ids.len());
    for &id in expected_ids {
        let Some(text) = mapped.remove(&id) else {
            return Err(format!("세그먼트 ID({id})가 응답에서 누락되었습니다."));
        };
        ordered.push((id, text));
    }

    Ok(ordered)
}

fn extract_json_payload(raw: &str) -> &str {
    let mut s = raw.trim();

    // Qwen 계열이 간혹 thinking 블록을 출력한 경우 안전하게 제거한다.
    if let Some(end_idx) = s.find("</think>") {
        s = s[end_idx + "</think>".len()..].trim();
    }

    if let Some(rest) = s.strip_prefix("```") {
        let rest = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest);
        let rest = rest.trim_start_matches(['\r', '\n']);
        if let Some(end_fence) = rest.rfind("```") {
            s = rest[..end_fence].trim();
        }
    }

    s
}

fn normalize_translated_text(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    // SRT 규격 위반(세그먼트 내부 빈 줄)을 방지하기 위해 빈 줄은 제거한다.
    let lines: Vec<&str> = normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n")
}

/// 원본 자막과 번역 결과의 세그먼트 수·ID·시작/종료 타임코드가 100% 일치하는지 최종 검증한다.
pub fn verify_translation_alignment(
    originals: &[SubtitleSegment],
    translated: &[SubtitleSegment],
) -> Result<(), String> {
    if originals.len() != translated.len() {
        return Err(format!(
            "최종 자막 세그먼트 개수 불일치: 원본 {}개, 번역 {}개",
            originals.len(),
            translated.len()
        ));
    }

    for (idx, (orig, tr)) in originals.iter().zip(translated.iter()).enumerate() {
        if orig.id != tr.id {
            return Err(format!(
                "세그먼트 #{}: ID 불일치 (원본={}, 번역={})",
                idx + 1,
                orig.id,
                tr.id
            ));
        }
        if orig.start_ms != tr.start_ms || orig.end_ms != tr.end_ms {
            return Err(format!(
                "세그먼트 #{}: 타임코드 불일치 (원본={}..{}, 번역={}..{})",
                idx + 1,
                orig.start_ms,
                orig.end_ms,
                tr.start_ms,
                tr.end_ms
            ));
        }
        if tr.text.trim().is_empty() {
            return Err(format!("세그먼트 #{}: 번역 텍스트가 비어 있습니다.", idx + 1));
        }
    }

    Ok(())
}

/// `target` 범위의 자막을 Sliding Window 청크 단위로 번역하며, 파싱·ID 매핑 실패 청크만 이분 분할 재시도하여 복구한다.
/// 범위 밖의 자막은 문맥으로만 쓰고 결과에 포함하지 않는다.
pub async fn translate_all_chunks_with_split_retry<F, Fut, P>(
    originals: &[SubtitleSegment],
    target: Range<usize>,
    chunk_size: usize,
    context_before: usize,
    context_after: usize,
    mut translate_chunk: F,
    mut on_segment_progress: P,
) -> Result<(Vec<SubtitleSegment>, ChunkTranslationStats), ChunkCallError>
where
    F: FnMut(TranslationChunk) -> Fut,
    Fut: Future<Output = Result<String, ChunkCallError>>,
    P: FnMut(usize, usize),
{
    let targets = &originals[target.clone()];
    if targets.is_empty() {
        return Ok((
            Vec::new(),
            ChunkTranslationStats {
                initial_chunk_count: 0,
                split_retry_count: 0,
            },
        ));
    }

    let initial_chunks =
        build_translation_chunks(targets, chunk_size, context_before, context_after);
    let initial_chunk_count = initial_chunks.len();
    let mut translated_texts: Vec<Option<String>> = vec![None; originals.len()];
    let mut completed_count: usize = 0;
    let mut split_retry_count: usize = 0;

    // 재귀 대신 명시적 스택(LIFO)으로 이분 분할을 처리해 async FnMut borrow와 스택 안전성을 유지한다.
    let mut pending_ranges: Vec<(usize, usize)> = initial_chunks
        .into_iter()
        .rev()
        .map(|chunk| (target.start + chunk.start_index, target.start + chunk.end_index))
        .collect();

    while let Some((start, end)) = pending_ranges.pop() {
        let chunk = build_windowed_chunk(originals, start, end, context_before, context_after);
        let expected_ids: Vec<usize> = chunk.items.iter().map(|item| item.id).collect();
        let item_count = expected_ids.len();

        let outcome = if item_count == 1 {
            let mut last_err = String::new();
            let mut success = None;
            for attempt in 0..MAX_SINGLE_ITEM_ATTEMPTS {
                match translate_chunk(chunk.clone()).await {
                    Ok(raw) => match parse_and_validate_chunk_response(&raw, &expected_ids) {
                        Ok(pairs) => {
                            success = Some(pairs);
                            break;
                        }
                        Err(err) => {
                            last_err = err;
                            if attempt + 1 < MAX_SINGLE_ITEM_ATTEMPTS {
                                split_retry_count += 1;
                            }
                        }
                    },
                    Err(ChunkCallError::Validation(err)) => {
                        last_err = err;
                        if attempt + 1 < MAX_SINGLE_ITEM_ATTEMPTS {
                            split_retry_count += 1;
                        }
                    }
                    Err(other) => return Err(other),
                }
            }
            match success {
                Some(pairs) => Ok(pairs),
                None => Err(ChunkCallError::Validation(format!(
                    "단일 세그먼트(#{}) 번역 재시도 실패: {last_err}",
                    start + 1
                ))),
            }
        } else {
            match translate_chunk(chunk).await {
                Ok(raw) => match parse_and_validate_chunk_response(&raw, &expected_ids) {
                    Ok(pairs) => Ok(pairs),
                    Err(_) => {
                        // 실패 청크만 이분 분할하여 재시도한다.
                        let mid = start + item_count / 2;
                        split_retry_count += 1;
                        pending_ranges.push((mid, end));
                        pending_ranges.push((start, mid));
                        continue;
                    }
                },
                Err(ChunkCallError::Validation(_)) => {
                    let mid = start + item_count / 2;
                    split_retry_count += 1;
                    pending_ranges.push((mid, end));
                    pending_ranges.push((start, mid));
                    continue;
                }
                Err(other) => return Err(other),
            }
        };

        let pairs = outcome?;
        for (one_based_id, text) in pairs {
            let idx = one_based_id - 1;
            translated_texts[idx] = Some(text);
        }
        completed_count += item_count;
        on_segment_progress(completed_count, targets.len());
    }

    let translated_segments: Vec<SubtitleSegment> = originals
        .iter()
        .enumerate()
        .skip(target.start)
        .take(targets.len())
        .map(|(idx, orig)| {
            let text = translated_texts[idx]
                .clone()
                .unwrap_or_else(|| orig.text.clone());
            SubtitleSegment {
                id: orig.id.clone(),
                start_ms: orig.start_ms,
                end_ms: orig.end_ms,
                text,
            }
        })
        .collect();

    verify_translation_alignment(targets, &translated_segments)
        .map_err(ChunkCallError::Validation)?;

    Ok((
        translated_segments,
        ChunkTranslationStats {
            initial_chunk_count,
            split_retry_count,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn sample_segments(count: usize) -> Vec<SubtitleSegment> {
        (0..count)
            .map(|i| SubtitleSegment {
                id: format!("seg-{}", i + 1),
                start_ms: (i as u64) * 2_000,
                end_ms: (i as u64) * 2_000 + 1_500,
                text: format!("Original line {}", i + 1),
            })
            .collect()
    }

    #[test]
    fn builds_sliding_window_chunks_with_exact_before_and_after_context() {
        let segs = sample_segments(45);
        let chunks = build_translation_chunks(
            &segs,
            DEFAULT_CHUNK_SIZE,
            DEFAULT_CONTEXT_BEFORE,
            DEFAULT_CONTEXT_AFTER,
        );
        assert_eq!(chunks.len(), 3);

        // 첫 청크: 1..=20, 이전 문맥 0개, 이후 문맥 2개(21, 22)
        assert_eq!(chunks[0].items.len(), 20);
        assert!(chunks[0].context_before.is_empty());
        assert_eq!(
            chunks[0].context_after.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![21, 22]
        );

        // 중간 청크: 21..=40, 이전 문맥 3개(18, 19, 20), 이후 문맥 2개(41, 42)
        assert_eq!(chunks[1].items.len(), 20);
        assert_eq!(
            chunks[1].context_before.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![18, 19, 20]
        );
        assert_eq!(
            chunks[1].context_after.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![41, 42]
        );

        // 마지막 청크: 41..=45, 이전 문맥 3개(38, 39, 40), 이후 문맥 0개
        assert_eq!(chunks[2].items.len(), 5);
        assert_eq!(
            chunks[2].context_before.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![38, 39, 40]
        );
        assert!(chunks[2].context_after.is_empty());
    }

    #[test]
    fn validates_strict_id_and_count_and_strips_think_and_fences() {
        let raw = "<think>reasoning</think>\n```json\n{\"translations\":[{\"id\":2,\"text\":\"둘째\\n\\n줄\"},{\"id\":1,\"text\":\" 첫째 \"}]}\n```";
        let parsed = parse_and_validate_chunk_response(raw, &[1, 2]).expect("valid parse");
        assert_eq!(
            parsed,
            vec![(1, "첫째".to_string()), (2, "둘째\n줄".to_string())]
        );

        // 세그먼트 누락 거부
        let missing = r#"{"translations":[{"id":1,"text":"하나"}]}"#;
        assert!(parse_and_validate_chunk_response(missing, &[1, 2]).is_err());

        // 중복 ID 거부
        let duplicate = r#"{"translations":[{"id":1,"text":"하나"},{"id":1,"text":"중복"}]}"#;
        assert!(parse_and_validate_chunk_response(duplicate, &[1, 2]).is_err());

        // 빈 텍스트 거부
        let empty_text = r#"{"translations":[{"id":1,"text":"   "},{"id":2,"text":"둘"}]}"#;
        assert!(parse_and_validate_chunk_response(empty_text, &[1, 2]).is_err());
    }

    #[tokio::test]
    async fn splits_and_recovers_only_failed_chunks_while_preserving_100_percent_timestamps() {
        let segs = sample_segments(10);
        let calls: Arc<Mutex<Vec<Vec<usize>>>> = Arc::new(Mutex::new(Vec::new()));
        let calls_ref = calls.clone();

        // 청크 크기 6 -> [1..=6], [7..=10].
        // 첫 청크(크기 6)는 JSON 파싱 오류 주입, 분할된 [1..=3]은 세그먼트 누락 주입 -> [1..=1], [2..=3]에서 복구!
        let (translated, stats) = translate_all_chunks_with_split_retry(
            &segs,
            0..segs.len(),
            6,
            2,
            2,
            move |chunk| {
                let ids: Vec<usize> = chunk.items.iter().map(|i| i.id).collect();
                calls_ref.lock().expect("calls lock").push(ids.clone());
                async move {
                    if ids == vec![1, 2, 3, 4, 5, 6] {
                        return Ok("{ broken json".to_string());
                    }
                    if ids == vec![1, 2, 3] {
                        // ID 3 누락 주입
                        return Ok(
                            r#"{"translations":[{"id":1,"text":"번역 1"},{"id":2,"text":"번역 2"}]}"#
                                .to_string(),
                        );
                    }
                    let items: Vec<Value> = ids
                        .iter()
                        .map(|&id| json!({ "id": id, "text": format!("한국어 번역 {id}") }))
                        .collect();
                    Ok(json!({ "translations": items }).to_string())
                }
            },
            |_, _| {},
        )
        .await
        .expect("split retry should recover");

        assert_eq!(stats.initial_chunk_count, 2);
        assert_eq!(stats.split_retry_count, 2);
        verify_translation_alignment(&segs, &translated).expect("100% alignment");

        for (i, seg) in translated.iter().enumerate() {
            assert_eq!(seg.id, format!("seg-{}", i + 1));
            assert_eq!(seg.start_ms, (i as u64) * 2_000);
            assert_eq!(seg.end_ms, (i as u64) * 2_000 + 1_500);
            assert_eq!(seg.text, format!("한국어 번역 {}", i + 1));
        }

        // 두 번째 청크 [7..=10]은 실패하지 않았으므로 분할 없이 단 1회만 호출되어야 한다.
        let recorded = calls.lock().expect("calls lock").clone();
        assert!(recorded.contains(&vec![7, 8, 9, 10]));
        assert!(!recorded.contains(&vec![7, 8]));
    }

    #[tokio::test]
    async fn translates_only_the_selected_range_and_uses_its_neighbors_as_context() {
        let segs = sample_segments(10);
        let chunks = Mutex::new(Vec::new());

        let (translated, _) = translate_all_chunks_with_split_retry(
            &segs,
            4..7,
            2,
            3,
            2,
            |chunk| {
                let translations: Vec<Value> = chunk
                    .items
                    .iter()
                    .map(|item| json!({ "id": item.id, "text": format!("번역 {}", item.id) }))
                    .collect();
                chunks.lock().expect("chunks lock").push(chunk);
                async move { Ok(json!({ "translations": translations }).to_string()) }
            },
            |done, total| assert!(done <= total && total == 3),
        )
        .await
        .expect("translate range");

        verify_translation_alignment(&segs[4..7], &translated).expect("aligned with the range");
        let texts: Vec<&str> = translated.iter().map(|seg| seg.text.as_str()).collect();
        assert_eq!(texts, ["번역 5", "번역 6", "번역 7"]);

        let ids = |items: &[IndexedSubtitleItem]| items.iter().map(|i| i.id).collect::<Vec<_>>();
        let chunks = chunks.into_inner().expect("chunks");
        assert_eq!(chunks.len(), 2);
        assert_eq!(ids(&chunks[0].context_before), [2, 3, 4]);
        assert_eq!(ids(&chunks[0].items), [5, 6]);
        assert_eq!(ids(&chunks[1].items), [7]);
        assert_eq!(ids(&chunks[1].context_after), [8, 9]);
    }

    #[test]
    fn system_prompt_carries_language_style_and_line_length() {
        for lang in TARGET_LANGUAGES {
            for style in TranslateStyle::ALL {
                let prompt = build_system_prompt(lang.prompt_name, style, 0);
                assert!(prompt.contains(&format!("into natural {} suitable", lang.prompt_name)));
                assert!(prompt.ends_with(style.prompt()));
                assert!(!prompt.contains("within about"));
            }
        }
        assert!(
            build_system_prompt("English", TranslateStyle::Formal, 42)
                .contains("within about 42 characters")
        );
    }
}
