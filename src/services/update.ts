import { Channel } from "@tauri-apps/api/core";
import type { AppBootstrap } from "../types/ipc";
import type { JobSnapshot } from "../types/jobs";
import type { UpdateInfo } from "../types/update";
import { invokeIpc } from "./ipc";

/** 새 버전이 없으면 null을 반환한다. */
export function checkAppUpdate(): Promise<UpdateInfo | null> {
  return invokeIpc<UpdateInfo | null>("check_app_update");
}

export function startUpdateDownload(
  onProgress: (snapshot: JobSnapshot) => void,
): Promise<JobSnapshot> {
  const onEvent = new Channel<JobSnapshot>();
  onEvent.onmessage = onProgress;
  return invokeIpc<JobSnapshot>("start_update_download", { onEvent });
}

/** 설치를 시작하면 앱이 종료된 뒤 다시 실행된다. */
export function installAppUpdate(): Promise<void> {
  return invokeIpc<void>("install_app_update");
}

export function setUpdateCheckOnStartup(
  enabled: boolean,
): Promise<AppBootstrap> {
  return invokeIpc<AppBootstrap>("set_update_check_on_startup", { enabled });
}
