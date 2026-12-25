import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { invokeIpc, isTauriRuntime } from "./ipc";
import type { JobSnapshot } from "../types/jobs";

export const JOB_PROGRESS_EVENT = "job://progress";

export function getCurrentJob(): Promise<JobSnapshot | null> {
  return invokeIpc<JobSnapshot | null>("get_current_job");
}

export function cancelCurrentJob(): Promise<string> {
  return invokeIpc<string>("cancel_current_job");
}

export function setDownloadPaused(paused: boolean): Promise<boolean> {
  return invokeIpc<boolean>("set_download_paused", { paused });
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
