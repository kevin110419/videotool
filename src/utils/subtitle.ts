import type { SubtitleContent, SubtitleSegment } from "../types/subtitle";

export function hasTranslation(segments: readonly SubtitleSegment[]): boolean {
  return segments.some((seg) => seg.translation !== undefined);
}

/** 번역문이 하나도 없으면 원문을 사용한다. */
export function availableContent(
  segments: readonly SubtitleSegment[],
  content: SubtitleContent,
): SubtitleContent {
  return hasTranslation(segments) ? content : "original";
}

/** 화면에 표시할 텍스트. 번역문이 없는 자막은 원문을 표시한다. */
export function subtitleText(
  { text, translation }: SubtitleSegment,
  content: SubtitleContent,
): string {
  if (content === "original" || !translation?.trim()) {
    return text;
  }
  return content === "both" && text.trim()
    ? `${translation}\n${text}`
    : translation;
}

/** 줄바꿈, 공백 순으로 비율에 가장 가까운 곳에서 나눈다. 둘 다 없으면 글자 사이에서 나눈다. */
export function splitText(text: string, ratio: number): [string, string] {
  const trimmed = text.trim();
  const target = trimmed.length * ratio;
  for (const pattern of [/\s*\n\s*/g, /\s+/g]) {
    const breaks = [...trimmed.matchAll(pattern)].map((match) => match.index);
    if (breaks.length > 0) {
      const at = breaks.reduce((best, index) =>
        Math.abs(index - target) < Math.abs(best - target) ? index : best,
      );
      return [trimmed.slice(0, at), trimmed.slice(at).trim()];
    }
  }

  const chars = Array.from(trimmed);
  if (chars.length < 2) {
    return [trimmed, trimmed];
  }
  const at = Math.min(
    chars.length - 1,
    Math.max(1, Math.round(chars.length * ratio)),
  );
  return [chars.slice(0, at).join(""), chars.slice(at).join("")];
}

/** 재생 위치가 자막 안이면 그 시각에서, 아니면 가운데에서 원문과 번역문을 함께 나눈다. */
export function splitSegment(
  segment: SubtitleSegment,
  nowMs: number,
  newId: string,
): SubtitleSegment[] {
  const { startMs, endMs, text, translation } = segment;
  if (endMs - startMs < 2) {
    return [segment];
  }
  const at =
    startMs < nowMs && nowMs < endMs
      ? nowMs
      : Math.round((startMs + endMs) / 2);
  const ratio = (at - startMs) / (endMs - startMs);
  const texts = splitText(text, ratio);
  const translations =
    translation === undefined ? undefined : splitText(translation, ratio);
  return [
    { ...segment, endMs: at, text: texts[0], translation: translations?.[0] },
    {
      id: newId,
      startMs: at,
      endMs,
      text: texts[1],
      translation: translations?.[1],
    },
  ];
}

export function mergeSegments(
  segments: readonly SubtitleSegment[],
): SubtitleSegment {
  const join = (texts: (string | undefined)[]) =>
    texts.filter((text) => text?.trim()).join("\n");
  return {
    id: segments[0].id,
    startMs: Math.min(...segments.map((seg) => seg.startMs)),
    endMs: Math.max(...segments.map((seg) => seg.endMs)),
    text: join(segments.map((seg) => seg.text)),
    translation: hasTranslation(segments)
      ? join(segments.map((seg) => seg.translation))
      : undefined,
  };
}

/** 입력한 글자를 그대로 찾는 정규식 */
export function searchPattern(query: string, matchCase: boolean): RegExp {
  return new RegExp(
    query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"),
    matchCase ? "g" : "gi",
  );
}
