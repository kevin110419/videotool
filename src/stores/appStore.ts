import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import {
  getAppBootstrap,
  isTauriRuntime,
  reloadAppConfig,
} from "../services/ipc";
import type { AppBootstrap, WorkspaceId } from "../types/ipc";

export type TabId = WorkspaceId | "settings";

export interface AppStoreState {
  activeWorkspace: TabId;
  bootstrap: AppBootstrap | null;
  loading: boolean;
  error: string | null;
  setActiveWorkspace: (workspace: TabId) => void;
  loadBootstrap: () => Promise<void>;
  reloadConfig: () => Promise<void>;
}

export const useAppStore = create<AppStoreState>()(
  immer((set) => ({
    activeWorkspace: "edit",
    bootstrap: null,
    loading: false,
    error: null,

    setActiveWorkspace: (workspace) =>
      set((state) => {
        state.activeWorkspace = workspace;
      }),

    loadBootstrap: async () => {
      if (!isTauriRuntime()) {
        return;
      }

      set((state) => {
        state.loading = true;
        state.error = null;
      });

      try {
        const data = await getAppBootstrap();
        set((state) => {
          state.bootstrap = data;
          state.activeWorkspace = data.config.general.defaultWorkspace;
          state.loading = false;
        });
      } catch (err) {
        set((state) => {
          state.loading = false;
          state.error =
            err instanceof Error
              ? err.message
              : "초기 상태를 불러오지 못했습니다.";
        });
      }
    },

    reloadConfig: async () => {
      if (!isTauriRuntime()) {
        return;
      }

      set((state) => {
        state.loading = true;
        state.error = null;
      });

      try {
        const data = await reloadAppConfig();
        set((state) => {
          state.bootstrap = data;
          state.loading = false;
        });
      } catch (err) {
        set((state) => {
          state.loading = false;
          state.error =
            err instanceof Error
              ? err.message
              : "설정을 다시 불러오지 못했습니다.";
        });
      }
    },
  })),
);
