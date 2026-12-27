import type { EncodingMode } from "./media";

export type WorkspaceId = "edit" | "stt" | "translate";

export interface IpcError {
  code: string;
  message: string;
  details?: string;
}

export type IpcResponse<T> =
  | { ok: true; data: T }
  | { ok: false; error: IpcError };

export type TranslateStyle = "conversational" | "formal" | "literal";

/** 영상 저장 옵션 */
export interface ExportConfig {
  mode: EncodingMode;
  codec: "h264" | "av1";
  encoder: "software" | "nvenc" | "amf" | "qsv";
  rateControl: "quality" | "bitrate";
  h264Quality: number;
  av1Quality: number;
  bitrateMbps: number;
  fileNamePattern: string;
}

export interface AppConfig {
  schemaVersion: number;
  general: {
    defaultWorkspace: WorkspaceId;
    checkUpdatesOnStartup: boolean;
  };
  media?: {
    ffmpegDir: string;
  };
  vad: {
    enabled: boolean;
    threshold: number;
    minSpeechMs: number;
    minSilenceMs: number;
    speechPadMs: number;
    maxSpeechS: number;
  };
  whisper: {
    model: string;
    language: string;
    threads: number;
    beamSize: number;
    bestOf: number;
    temperature: number;
    noSpeechThreshold: number;
    entropyThreshold: number;
    logprobThreshold: number;
    usePreviousContext: boolean;
  };
  translate: {
    model: string;
    targetLanguage: string;
    style: TranslateStyle;
    /** 0이면 제한하지 않는다. */
    maxLineChars: number;
  };
  export: ExportConfig;
  runtime?: {
    manifestUrl?: string;
    backend?: string;
    gpu?: string;
  };
}

export interface AppBootstrap {
  appVersion: string;
  dataDir: string;
  dbPath: string;
  configPath: string;
  dbSchemaVersion: number;
  config: AppConfig;
  defaultConfig: AppConfig;
  configRecovered: boolean;
  configRecoveryNotes: string[];
}
