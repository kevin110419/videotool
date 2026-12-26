import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import { isTauriRuntime } from "../services/ipc";
import { pickMediaFiles } from "../services/media";
import { startSttJob } from "../services/stt";
import { extractFileName } from "../services/subtitle";
import type { SttRunResult } from "../types/stt";
import { useAppStore } from "./appStore";
import { useJobStore } from "./jobStore";
import { useMediaStore } from "./mediaStore";
import { useRuntimeStore } from "./runtimeStore";
import { useSubtitleStore } from "./subtitleStore";

export interface SttStoreState {
  selectedMediaPath: string | null;
  selectedFileName: string | null;
  running: boolean;
  lastResult: SttRunResult | null;
  error: string | null;
  pickVideoFile: () => Promise<void>;
  selectMediaPath: (path: string, fileName?: string) => void;
  /** 병합 저장한 파일을 STT 입력으로 지정하고 STT 탭으로 이동한다. */
  sendMergedFile: (path: string) => Promise<void>;
  runStt: () => Promise<void>;
  handleSttCompleted: (result: SttRunResult) => void;
  clearError: () => void;
  reset: () => void;
}

export const useSttStore = create<SttStoreState>()(
  immer((set, get) => ({
    selectedMediaPath: null,
    selectedFileName: null,
    running: false,
    lastResult: null,
    error: null,

    pickVideoFile: async () => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.error =
            "데스크톱 앱(Tauri) 환경에서만 동영상 파일을 선택할 수 있습니다.";
        });
        return;
      }

      try {
        const paths = await pickMediaFiles();
        if (paths.length === 0) {
          return;
        }
        const firstPath = paths[0];
        get().selectMediaPath(firstPath);
        void useMediaStore.getState().loadPaths([firstPath]);
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "동영상 파일 선택 대화상자를 열지 못했습니다.";
        });
      }
    },

    selectMediaPath: (path, fileName) =>
      set((state) => {
        state.selectedMediaPath = path;
        state.selectedFileName = fileName ?? extractFileName(path);
        state.error = null;
      }),

    sendMergedFile: async (path) => {
      // 편집 중인 타임라인에는 병합 파일을 컷으로 추가하지 않는다.
      await useMediaStore.getState().loadPaths([path], false);
      const { items, activeMediaId } = useMediaStore.getState();
      const loaded = items.find(
        (item) =>
          item.id === activeMediaId && item.fileName === extractFileName(path),
      );
      get().selectMediaPath(loaded?.path ?? path);
      useAppStore.getState().setActiveWorkspace("stt");
    },

    runStt: async () => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.error =
            "데스크톱 앱(Tauri) 환경에서만 Whisper STT를 실행할 수 있습니다.";
        });
        return;
      }

      const { selectedMediaPath, running } = get();
      if (!selectedMediaPath) {
        set((state) => {
          state.error = "STT를 실행할 동영상 파일을 먼저 선택해 주세요.";
        });
        return;
      }
      if (running) {
        return;
      }

      set((state) => {
        state.running = true;
        state.error = null;
      });

      try {
        const initial = await startSttJob(selectedMediaPath, (snapshot) => {
          useJobStore.getState().applySnapshot(snapshot);
          if (snapshot.status === "failed" || snapshot.status === "cancelled") {
            set((state) => {
              state.running = false;
              state.error =
                snapshot.status === "cancelled"
                  ? "STT 작업이 취소되었습니다. 하위 프로세스와 임시 WAV 파일을 정리했습니다."
                  : (snapshot.message ?? "Whisper STT 실행에 실패했습니다.");
            });
          }
        });
        useJobStore.getState().applySnapshot(initial);
      } catch (err) {
        set((state) => {
          state.running = false;
          state.error =
            err instanceof Error
              ? err.message
              : "Whisper STT 작업을 시작하지 못했습니다.";
        });
      }
    },

    handleSttCompleted: (result) => {
      set((state) => {
        state.running = false;
        state.lastResult = result;
        state.error = null;
      });

      // 생성된 자막 세그먼트를 Phase 4 자막 타임라인 및 편집기에 자동 삽입한다.
      useSubtitleStore.getState().setSegments(result.segments, result.mediaPath);

      if (result.fallbackEvent) {
        useRuntimeStore.getState().applyFallbackEvent(result.fallbackEvent);
      }
      void useRuntimeStore.getState().loadRuntimeStatus();
      void useAppStore.getState().reloadConfig();
    },

    clearError: () =>
      set((state) => {
        state.error = null;
      }),

    reset: () =>
      set((state) => {
        state.selectedMediaPath = null;
        state.selectedFileName = null;
        state.running = false;
        state.lastResult = null;
        state.error = null;
      }),
  })),
);
