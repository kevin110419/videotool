export type SubtitleFormat = "srt";

/** 표시하거나 저장할 내용: 원문, 번역문, 번역문 아래에 원문 */
export type SubtitleContent = "original" | "translation" | "both";

export interface SubtitleSegment {
  id: string;
  startMs: number;
  endMs: number;
  /** 원문 */
  text: string;
  /** 번역하지 않은 자막에는 없다. */
  translation?: string;
}

export interface SubtitleDocument {
  format: SubtitleFormat;
  segments: SubtitleSegment[];
  sourcePath?: string;
}

export interface SubtitleExportOptions {
  utf8Bom: boolean;
  content: SubtitleContent;
}

export interface SubtitleExportResult {
  path: string;
  format: SubtitleFormat;
  encoding: "utf-8" | "utf-8-bom";
  segmentCount: number;
}
