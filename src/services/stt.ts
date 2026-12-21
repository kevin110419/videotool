import { Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { JobSnapshot } from "../types/jobs";
import type { SttRunResult } from "../types/stt";
import { invokeIpc, isTauriRuntime } from "./ipc";

export const STT_COMPLETED_EVENT = "stt://completed";

export async function startSttJob(
  mediaPath: string,
  onProgress: (snapshot: JobSnapshot) => void,
  manifestOverride?: string,
): Promise<JobSnapshot> {
  const onEvent = new Channel<JobSnapshot>();
  onEvent.onmessage = onProgress;

  return invokeIpc<JobSnapshot>("start_stt_job", {
    onEvent,
    mediaPath,
    manifestOverride: manifestOverride ?? null,
  });
}

export async function subscribeSttCompleted(
  onCompleted: (result: SttRunResult) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<SttRunResult>(STT_COMPLETED_EVENT, (event) => {
    onCompleted(event.payload);
  });
}
