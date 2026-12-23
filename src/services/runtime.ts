import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { invokeIpc, isTauriRuntime } from "./ipc";
import type { FallbackEvent, RuntimeStatusSnapshot } from "../types/runtime";

export const RUNTIME_FALLBACK_EVENT = "runtime://fallback";

export function getRuntimeStatus(): Promise<RuntimeStatusSnapshot> {
  return invokeIpc<RuntimeStatusSnapshot>("get_runtime_status");
}

export function refreshHardwareDetection(): Promise<RuntimeStatusSnapshot> {
  return invokeIpc<RuntimeStatusSnapshot>("refresh_hardware_detection");
}

export function dismissFallbackNotice(): Promise<boolean> {
  return invokeIpc<boolean>("dismiss_fallback_notice");
}

export async function subscribeRuntimeFallback(
  listener: (event: FallbackEvent) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }

  return listen<FallbackEvent>(RUNTIME_FALLBACK_EVENT, (event) => {
    listener(event.payload);
  });
}
