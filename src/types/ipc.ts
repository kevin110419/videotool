export type WorkspaceId = "edit" | "stt" | "translate";

export interface IpcError {
  code: string;
  message: string;
  details?: string;
}

export type IpcResponse<T> =
  | { ok: true; data: T }
  | { ok: false; error: IpcError };

export interface AppConfig {
  schemaVersion: number;
  general: {
    defaultWorkspace: WorkspaceId;
  };
  media?: {
    ffmpegDir: string;
  };
  vad: {
    threshold: number;
    minSpeechMs: number;
    minSilenceMs: number;
    speechPadMs: number;
    maxSpeechS: number;
  };
  whisper: {
    threads: number;
    beamSize: number;
    bestOf: number;
    temperature: number;
    noSpeechThreshold: number;
    entropyThreshold: number;
  };
  runtime?: {
    manifestUrl?: string;
  };
}

export interface AppBootstrap {
  appVersion: string;
  dataDir: string;
  dbPath: string;
  configPath: string;
  dbSchemaVersion: number;
  config: AppConfig;
  configRecovered: boolean;
  configRecoveryNotes: string[];
}
