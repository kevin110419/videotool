export interface AudioStreamInfo {
  index: number;
  codec: string;
  channels?: number;
  sampleRateHz?: number;
  language?: string;
  title?: string;
}

export type PlaybackStrategy = "direct" | "needs_proxy" | "proxy_ready";

export type ProxyPlan =
  | "none"
  | "remux_only"
  | "remux_audio_aac"
  | "transcode_h264";

export interface MediaMetadata {
  id: string;
  path: string;
  fileName: string;
  fileSizeBytes: number;
  containerFormat: string;
  durationSec: number;
  width: number;
  height: number;
  fps: number;
  fpsRational: string;
  videoCodec: string;
  pixelFormat?: string;
  bitrateBps?: number;
  hasAudio: boolean;
  audioStreams: AudioStreamInfo[];
  keyframeTimestampsSec: number[];
  keyframesLoaded: boolean;
  playbackStrategy: PlaybackStrategy;
  proxyPlan: ProxyPlan;
  playbackNotice?: string;
  streamKey: string;
}

export interface MediaLoadFailure {
  path: string;
  message: string;
}

import type { JobSnapshot } from "./jobs";

export interface FfmpegStatus {
  available: boolean;
  ffmpegPath?: string;
  ffprobePath?: string;
}

export interface EnsureFfmpegResult {
  alreadyAvailable: boolean;
  job?: JobSnapshot | null;
}

export interface LoadMediaResult {
  loaded: MediaMetadata[];
  failures: MediaLoadFailure[];
}

export type ExportMode = "merge" | "individual_cuts";

export type EncodingMode = "lossless" | "reencode_mkv";

export interface ExportCutClip {
  mediaId: string;
  startSec: number;
  endSec: number;
}

export interface ExportRequest {
  clips: ExportCutClip[];
  mode: ExportMode;
  outputDir: string;
  allowReencode?: boolean;
}

export interface CompatibilityMismatch {
  field: string;
  clipIndex: number;
  fileName: string;
  expected: string;
  actual: string;
  /** 컷을 이 [시작, 종료] 시각(초)으로 넓히면 불일치가 해결된다. 해결할 수 없는 항목은 null이다. */
  keyframeRange: [number, number] | null;
}

export interface CompatibilityReport {
  compatible: boolean;
  mismatches: CompatibilityMismatch[];
  summary: string;
}

export interface ExportCompletedEvent {
  mode: ExportMode;
  encodingMode: EncodingMode;
  outputPaths: string[];
  usedReencode: boolean;
  /** 하드웨어 인코더 대신 소프트웨어 인코더로 저장했을 때의 안내 */
  fallbackNotice?: string;
}

/** 타임라인에 표시하는 썸네일과 오디오 파형 */
export interface TimelineStrip {
  thumbnailsKey: string;
  intervalSec: number;
  columns: number;
  tileWidth: number;
  tileHeight: number;
  peaksPerSec: number;
  /** 구간별 최대 음량(0~128). 오디오가 없으면 비어 있다. */
  peaks: number[];
}

export interface TimelineClip {
  id: string;
  /** 원본 파일이 연결되지 않은 컷은 빈 문자열이다. */
  mediaId: string;
  mediaPath: string;
  fileName: string;
  sourceStartSec: number;
  sourceEndSec: number;
}
