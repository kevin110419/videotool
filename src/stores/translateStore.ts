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
import {
  selectedRange,
  useSubtitleStore,
  validateSubtitleSegments,
} from "./subtitleStore";

export interface TranslateStoreState {
  inputSource: TranslateInputSource;
  externalFilePath: string | null;
  externalFileName: string | null;
  externalSegments: SubtitleSegment[];
  lastInput: { sourcePath: string | null; segments: SubtitleSegment[] } | null;
  loadingFile: boolean;
  running: boolean;
  lastResult: TranslateRunResult | null;
  /** 번역하는 동안 원문이 바뀌어 번역문을 넣지 않은 자막의 수 */
  skippedCount: number;
  error: string | null;
  setInputSource: (source: TranslateInputSource) => void;
  pickExternalSubtitleFile: () => Promise<void>;
  loadExternalSubtitleFromPath: (path: string) => Promise<void>;
  /** selectedOnly이면 편집기에서 선택한 자막만 번역한다. */
  runTranslate: (selectedOnly?: boolean) => Promise<void>;
  handleTranslateCompleted: (result: TranslateRunResult) => void;
  clearError: () => void;
  reset: () => void;
}

/** 번역할 자막. 편집기에 같은 자막이 있으면 편집기에서 고친 내용을 사용한다. */
export function getTranslateInput(): {
  sourcePath: string | null;
  segments: SubtitleSegment[];
} {
  const { inputSource, externalFilePath, externalSegments } =
    useTranslateStore.getState();
  const editor = useSubtitleStore.getState();
  const stt = useSttStore.getState().lastResult;
  const input =
    inputSource === "external_file"
      ? { sourcePath: externalFilePath, segments: externalSegments }
      : stt?.segments.length
        ? { sourcePath: stt.mediaPath, segments: stt.segments }
        : editor;
  return input.sourcePath !== null && input.sourcePath === editor.sourcePath
    ? editor
    : input;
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
    skippedCount: 0,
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

    runTranslate: async (selectedOnly = false) => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.error =
            "데스크톱 앱(Tauri) 환경에서만 로컬 LLM 번역을 실행할 수 있습니다.";
        });
        return;
      }

      const { inputSource, running } = get();
      if (running) {
        return;
      }

      const editor = useSubtitleStore.getState();
      const range = selectedOnly ? selectedRange(editor) : null;
      if (selectedOnly && !range) {
        return;
      }
      const { sourcePath, segments } = range ? editor : getTranslateInput();

      const problem =
        segments.length > 0
          ? validateSubtitleSegments(segments, "original", range ?? undefined)
          : inputSource === "external_file"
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
          {
            source: inputSource,
            filePath: sourcePath,
            segments,
            targetRange: range
              ? { start: range[0], end: range[1] + 1 }
              : undefined,
          },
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
      const skippedCount = useSubtitleStore
        .getState()
        .applyTranslation(
          result.segments,
          result.targetLanguage,
          get().lastInput,
        );
      set((state) => {
        state.running = false;
        state.lastResult = result;
        state.skippedCount = skippedCount;
        state.error = null;
      });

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
        state.skippedCount = 0;
        state.error = null;
      }),
  })),
);
