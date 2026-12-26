import { invoke } from "@tauri-apps/api/core";
import type {
  AppBootstrap,
  AppConfig,
  IpcError,
  IpcResponse,
} from "../types/ipc";

export class IpcClientError extends Error {
  readonly code: string;
  readonly details?: string;

  constructor(error: IpcError) {
    super(error.message);
    this.name = "IpcClientError";
    this.code = error.code;
    this.details = error.details;
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function invokeIpc<T>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  const response = await invoke<IpcResponse<T>>(command, args);
  if (!response.ok) {
    throw new IpcClientError(response.error);
  }
  return response.data;
}

export function getAppBootstrap(): Promise<AppBootstrap> {
  return invokeIpc<AppBootstrap>("get_app_bootstrap");
}

/** 바꾼 항목만 보낸다. 보내지 않은 항목은 설정 파일의 현재 값을 유지한다. */
export function saveSttSettings(
  vad: Partial<AppConfig["vad"]>,
  whisper: Partial<AppConfig["whisper"]>,
): Promise<AppBootstrap> {
  return invokeIpc<AppBootstrap>("save_stt_settings", { vad, whisper });
}

export function saveTranslateSettings(
  translate: Partial<AppConfig["translate"]>,
): Promise<AppBootstrap> {
  return invokeIpc<AppBootstrap>("save_translate_settings", { translate });
}

export function saveExportSettings(
  settings: AppConfig["export"],
): Promise<AppBootstrap> {
  return invokeIpc<AppBootstrap>("save_export_settings", { export: settings });
}

export function reloadAppConfig(): Promise<AppBootstrap> {
  return invokeIpc<AppBootstrap>("reload_config");
}
