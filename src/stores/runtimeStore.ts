import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import { isTauriRuntime } from "../services/ipc";
import {
  dismissFallbackNotice,
  getRuntimeStatus,
  refreshHardwareDetection,
} from "../services/runtime";
import type { FallbackEvent, RuntimeStatusSnapshot } from "../types/runtime";

export interface RuntimeStoreState {
  status: RuntimeStatusSnapshot | null;
  loading: boolean;
  error: string | null;
  loadRuntimeStatus: () => Promise<void>;
  refreshHardware: () => Promise<void>;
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

    applyFallbackEvent: (event) =>
      set((state) => {
        if (state.status) {
          if (event.failureKind !== "runtime_missing") {
            state.status.activeBackend = event.toBackend;
          }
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
