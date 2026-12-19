import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import { isTauriRuntime } from "../services/ipc";
import {
  checkBackendHealth,
  dismissFallbackNotice,
  getRuntimeStatus,
  refreshHardwareDetection,
} from "../services/runtime";
import type {
  BackendFailureKind,
  BackendKind,
  FallbackEvent,
  RuntimeStatusSnapshot,
} from "../types/runtime";

export interface RuntimeStoreState {
  status: RuntimeStatusSnapshot | null;
  loading: boolean;
  error: string | null;
  loadRuntimeStatus: () => Promise<void>;
  refreshHardware: () => Promise<void>;
  runHealthcheck: (options?: {
    backend?: BackendKind;
    simulateFailure?: BackendFailureKind;
  }) => Promise<void>;
  applyFallbackEvent: (event: FallbackEvent) => void;
  dismissFallback: () => Promise<void>;
}

export const useRuntimeStore = create<RuntimeStoreState>()(
  immer((set) => ({
    status: null,
    loading: false,
    error: null,

    loadRuntimeStatus: async () => {
      if (!isTauriRuntime()) {
        return;
      }

      set((state) => {
        state.loading = true;
        state.error = null;
      });

      try {
        const snapshot = await getRuntimeStatus();
        set((state) => {
          state.status = snapshot;
          state.loading = false;
        });
      } catch (err) {
        set((state) => {
          state.loading = false;
          state.error =
            err instanceof Error
              ? err.message
              : "하드웨어 및 런타임 상태를 불러오지 못했습니다.";
        });
      }
    },

    refreshHardware: async () => {
      if (!isTauriRuntime()) {
        return;
      }

      set((state) => {
        state.loading = true;
        state.error = null;
      });

      try {
        const snapshot = await refreshHardwareDetection();
        set((state) => {
          state.status = snapshot;
          state.loading = false;
        });
      } catch (err) {
        set((state) => {
          state.loading = false;
          state.error =
            err instanceof Error
              ? err.message
              : "하드웨어 감지를 갱신하지 못했습니다.";
        });
      }
    },

    runHealthcheck: async (options) => {
      if (!isTauriRuntime()) {
        return;
      }

      set((state) => {
        state.loading = true;
        state.error = null;
      });

      try {
        const report = await checkBackendHealth(options);
        set((state) => {
          if (state.status) {
            state.status.activeBackend = report.activeBackend;
            if (report.fallbackEvent) {
              state.status.lastFallback = report.fallbackEvent;
            }
          }
          state.loading = false;
        });
      } catch (err) {
        set((state) => {
          state.loading = false;
          state.error =
            err instanceof Error
              ? err.message
              : "백엔드 헬스체크에 실패했습니다.";
        });
      }
    },

    applyFallbackEvent: (event) =>
      set((state) => {
        if (state.status) {
          state.status.activeBackend = event.toBackend;
          state.status.lastFallback = event;
        }
      }),

    dismissFallback: async () => {
      if (!isTauriRuntime()) {
        set((state) => {
          if (state.status) {
            state.status.lastFallback = undefined;
          }
        });
        return;
      }

      try {
        await dismissFallbackNotice();
        set((state) => {
          if (state.status) {
            state.status.lastFallback = undefined;
          }
        });
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "폴백 안내를 닫지 못했습니다.";
        });
      }
    },
  })),
);
