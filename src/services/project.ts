import {
  getCurrentWindow,
  type CloseRequestedEvent,
} from "@tauri-apps/api/window";
import { open, save } from "@tauri-apps/plugin-dialog";
import type {
  LoadedProject,
  ProjectFile,
  RecoverableAutosave,
} from "../types/project";
import { invokeIpc, isTauriRuntime } from "./ipc";

const PROJECT_FILTERS = [
  { name: "videotool 프로젝트 (JSON)", extensions: ["json"] },
];

export function pickProjectOpenFile(): Promise<string | null> {
  return open({
    title: "프로젝트 열기",
    multiple: false,
    directory: false,
    filters: PROJECT_FILTERS,
  });
}

export function pickProjectSaveFile(
  defaultPath: string,
): Promise<string | null> {
  return save({
    title: "프로젝트 저장",
    defaultPath,
    filters: PROJECT_FILTERS,
  });
}

/** 저장한 파일의 경로를 반환한다. 이 창의 자동 저장 파일은 함께 삭제된다. */
export function saveProjectFile(
  path: string,
  project: ProjectFile,
): Promise<string> {
  return invokeIpc<string>("save_project", { path, project });
}

export function openProjectFile(path: string): Promise<LoadedProject> {
  return invokeIpc<LoadedProject>("open_project", { path });
}

export function writeAutosave(
  project: ProjectFile,
  projectPath: string | null,
): Promise<void> {
  return invokeIpc<void>("write_autosave", { project, projectPath });
}

export function discardAutosave(): Promise<void> {
  return invokeIpc<void>("discard_autosave");
}

export function listAutosaves(): Promise<RecoverableAutosave[]> {
  return invokeIpc<RecoverableAutosave[]>("list_autosaves");
}

export function recoverAutosave(id: string): Promise<LoadedProject> {
  return invokeIpc<LoadedProject>("recover_autosave", { id });
}

export function deleteAutosave(id: string): Promise<void> {
  return invokeIpc<void>("delete_autosave", { id });
}

export async function subscribeCloseRequested(
  handler: (event: CloseRequestedEvent) => Promise<void>,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  try {
    return await getCurrentWindow().onCloseRequested(handler);
  } catch {
    return () => {};
  }
}

export function closeWindow(): Promise<void> {
  return getCurrentWindow().destroy();
}
