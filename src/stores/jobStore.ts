import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import { isTauriRuntime } from "../services/ipc";
import {
  cancelCurrentJob,
  getCurrentJob,
  startMockJob,
} from "../services/jobs";
import type { JobKind, JobSnapshot } from "../types/jobs";

export interface JobStoreState {
  job: JobSnapshot | null;
  cancelling: boolean;
  error: string | null;
  applySnapshot: (snapshot: JobSnapshot) => void;
  syncCurrentJob: () => Promise<void>;
  runMockJob: (options?: {
    withSubprocess?: boolean;
    kind?: JobKind;
  }) => Promise<void>;
  cancelJob: () => Promise<void>;
  clearError: () => void;
}

export const useJobStore = create<JobStoreState>()(
  immer((set, get) => ({
    job: null,
    cancelling: false,
    error: null,

    applySnapshot: (snapshot) =>
      set((state) => {
        state.job = snapshot;
        if (snapshot.status !== "running") {
          state.cancelling = false;
        }
      }),

    syncCurrentJob: async () => {
      if (!isTauriRuntime()) {
        return;
      }

      try {
        const snapshot = await getCurrentJob();
        if (snapshot) {
          set((state) => {
            state.job = snapshot;
          });
        }
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "작업 상태를 불러오지 못했습니다.";
        });
      }
    },

    runMockJob: async (options) => {
      if (!isTauriRuntime()) {
        return;
      }

      set((state) => {
        state.error = null;
        state.cancelling = false;
      });

      try {
        const initial = await startMockJob(
          (snapshot) => get().applySnapshot(snapshot),
          options,
        );
        get().applySnapshot(initial);
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "작업을 시작하지 못했습니다.";
        });
      }
    },

    cancelJob: async () => {
      if (!isTauriRuntime()) {
        return;
      }

      set((state) => {
        state.cancelling = true;
        state.error = null;
      });

      try {
        await cancelCurrentJob();
      } catch (err) {
        set((state) => {
          state.cancelling = false;
          state.error =
            err instanceof Error
              ? err.message
              : "작업을 취소하지 못했습니다.";
        });
      }
    },

    clearError: () =>
      set((state) => {
        state.error = null;
      }),
  })),
);
