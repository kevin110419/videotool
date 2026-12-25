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

export function saveSttSettings(
  vad: AppConfig["vad"],
  whisper: AppConfig["whisper"],
): Promise<AppBootstrap> {
  return invokeIpc<AppBootstrap>("save_stt_settings", { vad, whisper });
}

export function reloadAppConfig(): Promise<AppBootstrap> {
  return invokeIpc<AppBootstrap>("reload_config");
}
