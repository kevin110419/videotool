import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import {
  getAppBootstrap,
  isTauriRuntime,
  reloadAppConfig,
  saveExportSettings,
  saveSttSettings,
  saveTranslateSettings,
} from "../services/ipc";
import { setUpdateCheckOnStartup } from "../services/update";
import type { AppBootstrap, AppConfig, WorkspaceId } from "../types/ipc";

export type TabId = WorkspaceId | "settings";

export interface AppStoreState {
  activeWorkspace: TabId;
  bootstrap: AppBootstrap | null;
  loading: boolean;
  error: string | null;
  setActiveWorkspace: (workspace: TabId) => void;
  loadBootstrap: () => Promise<void>;
  reloadConfig: () => Promise<void>;
  saveSttSettings: (
    vad: Partial<AppConfig["vad"]>,
    whisper: Partial<AppConfig["whisper"]>,
  ) => Promise<void>;
  saveTranslateSettings: (
    translate: Partial<AppConfig["translate"]>,
  ) => Promise<void>;
  saveExportSettings: (settings: AppConfig["export"]) => Promise<void>;
  setUpdateCheckOnStartup: (enabled: boolean) => Promise<void>;
}

export const useAppStore = create<AppStoreState>()(
  immer((set) => {
    const updateBootstrap = async (
      request: () => Promise<AppBootstrap>,
      fallbackMessage: string,
    ) => {
      if (!isTauriRuntime()) {
        return;
      }

      set((state) => {
        state.loading = true;
        state.error = null;
      });

      try {
        const data = await request();
        set((state) => {
          state.bootstrap = data;
          state.loading = false;
        });
      } catch (err) {
        set((state) => {
          state.loading = false;
          state.error = err instanceof Error ? err.message : fallbackMessage;
        });
      }
    };

    return {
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

      reloadConfig: () =>
        updateBootstrap(reloadAppConfig, "설정을 다시 불러오지 못했습니다."),

      saveSttSettings: (vad, whisper) =>
        updateBootstrap(
          () => saveSttSettings(vad, whisper),
          "설정을 저장하지 못했습니다.",
        ),

      saveTranslateSettings: (translate) =>
        updateBootstrap(
          () => saveTranslateSettings(translate),
          "설정을 저장하지 못했습니다.",
        ),

      saveExportSettings: (settings) =>
        updateBootstrap(
          () => saveExportSettings(settings),
          "설정을 저장하지 못했습니다.",
        ),

      setUpdateCheckOnStartup: (enabled) =>
        updateBootstrap(
          () => setUpdateCheckOnStartup(enabled),
          "설정을 저장하지 못했습니다.",
        ),
    };
  }),
);
