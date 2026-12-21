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
  segments?: SubtitleSegment[] | null;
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
    segments: request.segments ?? null,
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
