import type { BackendKind, FallbackEvent } from "./runtime";
import type { SubtitleSegment } from "./subtitle";

export interface SttRunResult {
  mediaPath: string;
  detectedLanguage: string;
  detectedLanguageLabel: string;
  segments: SubtitleSegment[];
  speechWindowsCount: number;
  speechDurationMs: number;
  totalAudioMs: number;
  usedBackend: BackendKind;
  fellBackToCpu: boolean;
  fallbackEvent?: FallbackEvent;
  modelId: string;
  configRecovered: boolean;
  configRecoveryNotes: string[];
}
