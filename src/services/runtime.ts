import { Channel } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { invokeIpc, isTauriRuntime } from "./ipc";
import type { JobSnapshot } from "../types/jobs";
import type {
  BackendFailureKind,
  BackendHealthReport,
  BackendKind,
  FallbackEvent,
  PrepareAssetResponse,
  RuntimeComponent,
  RuntimeStatusSnapshot,
} from "../types/runtime";

export const RUNTIME_FALLBACK_EVENT = "runtime://fallback";

export function getRuntimeStatus(): Promise<RuntimeStatusSnapshot> {
  return invokeIpc<RuntimeStatusSnapshot>("get_runtime_status");
}

export function refreshHardwareDetection(): Promise<RuntimeStatusSnapshot> {
  return invokeIpc<RuntimeStatusSnapshot>("refresh_hardware_detection");
}

export function prepareRuntimeAsset(
  component: RuntimeComponent,
  onProgress: (snapshot: JobSnapshot) => void,
  options?: { backend?: BackendKind; manifestOverride?: string },
): Promise<PrepareAssetResponse> {
  const onEvent = new Channel<JobSnapshot>();
  onEvent.onmessage = onProgress;

  return invokeIpc<PrepareAssetResponse>("prepare_runtime_asset", {
    onEvent,
    component,
    backend: options?.backend ?? null,
    manifestOverride: options?.manifestOverride ?? null,
  });
}

export function checkBackendHealth(options?: {
  backend?: BackendKind;
  simulateFailure?: BackendFailureKind;
}): Promise<BackendHealthReport> {
  return invokeIpc<BackendHealthReport>("check_backend_health", {
    backend: options?.backend ?? null,
    simulateFailure: options?.simulateFailure ?? null,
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
