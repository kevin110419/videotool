import { Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { JobSnapshot } from "../types/jobs";
import type { SubtitleSegment } from "../types/subtitle";
import type {
  TranslateInputSource,
  TranslateRunResult,
} from "../types/translate";
import { invokeIpc, isTauriRuntime } from "./ipc";

export const TRANSLATE_COMPLETED_EVENT = "translate://completed";

export interface StartTranslateJobRequest {
  source: TranslateInputSource;
  filePath?: string | null;
  segments: SubtitleSegment[];
  /** 이 범위만 번역하고 나머지 자막은 문맥으로만 사용한다. end는 포함하지 않는다. */
  targetRange?: { start: number; end: number };
  manifestOverride?: string | null;
}

export async function startTranslateJob(
  request: StartTranslateJobRequest,
  onProgress: (snapshot: JobSnapshot) => void,
): Promise<JobSnapshot> {
  const onEvent = new Channel<JobSnapshot>();
  onEvent.onmessage = onProgress;

  return invokeIpc<JobSnapshot>("start_translate_job", {
    onEvent,
    source: request.source,
    filePath: request.filePath ?? null,
    segments: request.segments,
    targetRange: request.targetRange ?? null,
    manifestOverride: request.manifestOverride ?? null,
  });
}

export async function subscribeTranslateCompleted(
  onCompleted: (result: TranslateRunResult) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<TranslateRunResult>(TRANSLATE_COMPLETED_EVENT, (event) => {
    onCompleted(event.payload);
  });
}
