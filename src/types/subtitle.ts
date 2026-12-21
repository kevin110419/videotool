export type SubtitleFormat = "srt";

export interface SubtitleSegment {
  id: string;
  startMs: number;
  endMs: number;
  text: string;
}

export interface SubtitleDocument {
  format: SubtitleFormat;
  segments: SubtitleSegment[];
  sourcePath?: string;
}

export interface SubtitleExportResult {
  path: string;
  format: SubtitleFormat;
  encoding: "utf-8";
  segmentCount: number;
}
