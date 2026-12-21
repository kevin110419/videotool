import type { BackendKind, FallbackEvent } from "./runtime";
import type { SubtitleSegment } from "./subtitle";

export type TranslateInputSource = "external_file" | "stt_subtitles";

export interface TranslateRunResult {
  source: TranslateInputSource;
  sourcePath?: string;
  targetLanguage: string;
  targetLanguageLabel: string;
  segments: SubtitleSegment[];
  originalCount: number;
  chunkCount: number;
  splitRetryCount: number;
  usedBackend: BackendKind;
  fellBackToCpu: boolean;
  fallbackEvent?: FallbackEvent;
  modelId: string;
}
