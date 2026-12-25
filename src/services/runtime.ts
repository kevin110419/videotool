import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { invokeIpc, isTauriRuntime } from "./ipc";
import type {
  BackendKind,
  FallbackEvent,
  RuntimeStatusSnapshot,
} from "../types/runtime";

export const RUNTIME_FALLBACK_EVENT = "runtime://fallback";

export function getRuntimeStatus(): Promise<RuntimeStatusSnapshot> {
  return invokeIpc<RuntimeStatusSnapshot>("get_runtime_status");
}

export function refreshHardwareDetection(): Promise<RuntimeStatusSnapshot> {
  return invokeIpc<RuntimeStatusSnapshot>("refresh_hardware_detection");
}

/** null은 자동 선택을 뜻한다. */
export function setRuntimeSelection(
  backend: BackendKind | null,
  gpu: string | null,
): Promise<RuntimeStatusSnapshot> {
  return invokeIpc<RuntimeStatusSnapshot>("set_runtime_selection", {
    backend,
    gpu,
  });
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
