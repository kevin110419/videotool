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

export interface AppConfig {
  schemaVersion: number;
  general: {
    defaultWorkspace: WorkspaceId;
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
