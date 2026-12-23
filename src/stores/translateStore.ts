import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import { isTauriRuntime } from "../services/ipc";
import {
  extractFileName,
  importSubtitleFile,
  pickSubtitleOpenFile,
} from "../services/subtitle";
import { startTranslateJob } from "../services/translate";
import type { SubtitleSegment } from "../types/subtitle";
import type {
  TranslateInputSource,
  TranslateRunResult,
} from "../types/translate";
import { useJobStore } from "./jobStore";
import { useRuntimeStore } from "./runtimeStore";
import { useSttStore } from "./sttStore";
import { useSubtitleStore, validateSubtitleSegments } from "./subtitleStore";

export interface TranslateStoreState {
  inputSource: TranslateInputSource;
  externalFilePath: string | null;
  externalFileName: string | null;
  externalSegments: SubtitleSegment[];
  lastInput: { sourcePath: string | null; segments: SubtitleSegment[] } | null;
  loadingFile: boolean;
  running: boolean;
  lastResult: TranslateRunResult | null;
  error: string | null;
  setInputSource: (source: TranslateInputSource) => void;
  pickExternalSubtitleFile: () => Promise<void>;
  loadExternalSubtitleFromPath: (path: string) => Promise<void>;
  runTranslate: () => Promise<void>;
  handleTranslateCompleted: (result: TranslateRunResult) => void;
  clearError: () => void;
  reset: () => void;
}

export const useTranslateStore = create<TranslateStoreState>()(
  immer((set, get) => ({
    inputSource: "external_file",
    externalFilePath: null,
    externalFileName: null,
    externalSegments: [],
    lastInput: null,
    loadingFile: false,
    running: false,
    lastResult: null,
    error: null,

    setInputSource: (source) =>
      set((state) => {
        state.inputSource = source;
        state.error = null;
      }),

    pickExternalSubtitleFile: async () => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.error =
            "데스크톱 앱(Tauri) 환경에서만 외부 자막 파일을 불러올 수 있습니다.";
        });
        return;
      }

      try {
        const path = await pickSubtitleOpenFile();
        if (!path) {
          return;
        }
        await get().loadExternalSubtitleFromPath(path);
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "자막 파일 선택 대화상자를 열지 못했습니다.";
        });
      }
    },

    loadExternalSubtitleFromPath: async (path) => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.error =
            "데스크톱 앱(Tauri) 환경에서만 외부 자막 파일을 불러올 수 있습니다.";
        });
        return;
      }

      set((state) => {
        state.loadingFile = true;
        state.error = null;
      });

      try {
        const doc = await importSubtitleFile(path);
        const resolvedPath = doc.sourcePath ?? path;
        set((state) => {
          state.loadingFile = false;
          state.inputSource = "external_file";
          state.externalFilePath = resolvedPath;
          state.externalFileName = extractFileName(resolvedPath);
          state.externalSegments = doc.segments;
          state.lastResult = null;
        });
        // 불러온 외부 자막을 Phase 4 자막 편집기에도 즉시 반영해 번역 전 내용을 확인할 수 있게 한다.
        useSubtitleStore.getState().setSegments(doc.segments, resolvedPath);
      } catch (err) {
        set((state) => {
          state.loadingFile = false;
          state.error =
            err instanceof Error
              ? err.message
              : "외부 자막 파일을 불러오지 못했습니다.";
        });
      }
    },

    runTranslate: async () => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.error =
            "데스크톱 앱(Tauri) 환경에서만 로컬 LLM 번역을 실행할 수 있습니다.";
        });
        return;
      }

      const {
        inputSource,
        externalFilePath,
        externalSegments,
        lastInput,
        running,
      } = get();
      if (running) {
        return;
      }

      const fromFile = inputSource === "external_file";
      const sttResult = useSttStore.getState().lastResult;
      const stt = sttResult?.segments.length ? sttResult : null;
      const editor = useSubtitleStore.getState();
      const sourcePath = fromFile
        ? externalFilePath
        : (stt?.mediaPath ?? editor.sourcePath);

      let segments = fromFile
        ? externalSegments
        : (stt?.segments ?? editor.segments);
      if (editor.sourcePath === sourcePath) {
        if (!editor.translated) {
          // 편집기에서 고친 내용을 번역한다.
          segments = editor.segments;
        } else if (lastInput?.sourcePath === sourcePath) {
          // 편집기가 이미 번역문이면 그 번역에 쓴 원문을 다시 번역한다.
          segments = lastInput.segments;
        }
      }

      const problem =
        segments.length > 0
          ? validateSubtitleSegments(segments)
          : fromFile
            ? "번역할 외부 자막 파일(.srt)을 먼저 불러와 주세요."
            : "번역할 STT 자막이 없습니다. STT 작업 영역에서 자막을 생성하거나 외부 SRT 파일을 불러와 주세요.";
      if (problem) {
        set((state) => {
          state.error = problem;
        });
        return;
      }

      set((state) => {
        state.running = true;
        state.error = null;
        state.lastInput = { sourcePath, segments };
      });

      try {
        const initial = await startTranslateJob(
          { source: inputSource, filePath: sourcePath, segments },
          (snapshot) => {
            useJobStore.getState().applySnapshot(snapshot);
            if (snapshot.status === "failed" || snapshot.status === "cancelled") {
              set((state) => {
                state.running = false;
                state.error =
                  snapshot.status === "cancelled"
                    ? "자막 번역 작업이 취소되었습니다. 로컬 LLM 서버를 종료하고 VRAM을 회수했습니다."
                    : (snapshot.message ?? "로컬 LLM 자막 번역에 실패했습니다.");
              });
            }
          },
        );
        useJobStore.getState().applySnapshot(initial);
      } catch (err) {
        set((state) => {
          state.running = false;
          state.error =
            err instanceof Error
              ? err.message
              : "로컬 LLM 자막 번역 작업을 시작하지 못했습니다.";
        });
      }
    },

    handleTranslateCompleted: (result) => {
      set((state) => {
        state.running = false;
        state.lastResult = result;
        state.error = null;
      });

      // 번역 완료 자막을 Phase 4 자막 편집기 및 타임라인에 반영해 수정·SRT 내보내기를 연동한다.
      useSubtitleStore
        .getState()
        .setSegments(result.segments, result.sourcePath ?? null, true);

      if (result.fallbackEvent) {
        useRuntimeStore.getState().applyFallbackEvent(result.fallbackEvent);
      }
      void useRuntimeStore.getState().loadRuntimeStatus();
    },

    clearError: () =>
      set((state) => {
        state.error = null;
      }),

    reset: () =>
      set((state) => {
        state.inputSource = "external_file";
        state.externalFilePath = null;
        state.externalFileName = null;
        state.externalSegments = [];
        state.lastInput = null;
        state.loadingFile = false;
        state.running = false;
        state.lastResult = null;
        state.error = null;
      }),
  })),
);
