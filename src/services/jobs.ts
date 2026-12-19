import { Channel } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { invokeIpc, isTauriRuntime } from "./ipc";
import type { JobKind, JobSnapshot } from "../types/jobs";

export const JOB_PROGRESS_EVENT = "job://progress";

export function getCurrentJob(): Promise<JobSnapshot | null> {
  return invokeIpc<JobSnapshot | null>("get_current_job");
}

export function cancelCurrentJob(): Promise<string> {
  return invokeIpc<string>("cancel_current_job");
}

export function startMockJob(
  onProgress: (snapshot: JobSnapshot) => void,
  options?: { withSubprocess?: boolean; kind?: JobKind },
): Promise<JobSnapshot> {
  const onEvent = new Channel<JobSnapshot>();
  onEvent.onmessage = onProgress;

  return invokeIpc<JobSnapshot>("start_mock_job", {
    onEvent,
    withSubprocess: options?.withSubprocess ?? true,
    kind: options?.kind ?? "general",
  });
}

export async function subscribeJobProgress(
  listener: (snapshot: JobSnapshot) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }

  return listen<JobSnapshot>(JOB_PROGRESS_EVENT, (event) => {
    listener(event.payload);
  });
}
