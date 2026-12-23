import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import { isTauriRuntime } from "../services/ipc";
import {
  exportSubtitleFile,
  importSubtitleFile,
  pickSubtitleOpenFile,
  pickSubtitleSaveFile,
  suggestSubtitleExportFileName,
} from "../services/subtitle";
import type { SubtitleExportResult, SubtitleSegment } from "../types/subtitle";

export interface SubtitleTimeUpdateResult {
  ok: boolean;
  error?: string;
}

export interface SubtitleStoreState {
  segments: SubtitleSegment[];
  selectedSegmentId: string | null;
  sourcePath: string | null;
  translated: boolean;
  loading: boolean;
  exporting: boolean;
  lastExportResult: SubtitleExportResult | null;
  error: string | null;
  setSegments: (
    segments: SubtitleSegment[],
    sourcePath?: string | null,
    translated?: boolean,
  ) => void;
  importFromDialog: () => Promise<void>;
  importFromPath: (path: string) => Promise<void>;
  exportToDialog: (activeMediaFileName?: string | null) => Promise<void>;
  selectSegment: (id: string | null) => void;
  updateSegmentText: (id: string, text: string) => void;
  updateSegmentTime: (
    id: string,
    startMs: number,
    endMs: number,
  ) => SubtitleTimeUpdateResult;
  clearNotice: () => void;
  reset: () => void;
}

/** 현재 재생 시각(초)에 표시되어야 할 활성 자막 세그먼트 목록을 반환한다. */
export function findActiveSubtitles(
  segments: readonly SubtitleSegment[],
  currentTimeSec: number,
): SubtitleSegment[] {
  if (segments.length === 0 || !Number.isFinite(currentTimeSec)) {
    return [];
  }
  const nowMs = Math.max(0, Math.round(currentTimeSec * 1000));
  return segments.filter((seg) => seg.startMs <= nowMs && nowMs < seg.endMs);
}

export function validateSubtitleSegmentText(text: string): string | null {
  const normalized = text.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
  if (normalized.trim().length === 0) {
    return "자막 텍스트가 비어 있습니다.";
  }
  if (normalized.split("\n").some((line) => line.trim().length === 0)) {
    return "SRT 규격상 단일 자막 내부에 빈 줄을 포함할 수 없습니다.";
  }
  return null;
}

/** 저장하거나 번역할 수 없는 첫 자막의 오류 문구를 반환한다. */
export function validateSubtitleSegments(
  segments: readonly SubtitleSegment[],
): string | null {
  for (const [i, seg] of segments.entries()) {
    const problem =
      seg.endMs <= seg.startMs
        ? "종료 타임코드는 시작 타임코드보다 커야 합니다."
        : validateSubtitleSegmentText(seg.text);
    if (problem) {
      return `자막 #${i + 1}: ${problem}`;
    }
  }
  return null;
}

export const useSubtitleStore = create<SubtitleStoreState>()(
  immer((set, get) => ({
    segments: [],
    selectedSegmentId: null,
    sourcePath: null,
    translated: false,
    loading: false,
    exporting: false,
    lastExportResult: null,
    error: null,

    setSegments: (segments, sourcePath = null, translated = false) =>
      set((state) => {
        state.segments = segments.map((seg) => ({ ...seg }));
        state.selectedSegmentId = segments[0]?.id ?? null;
        state.sourcePath = sourcePath;
        state.translated = translated;
        state.lastExportResult = null;
        state.error = null;
      }),

    importFromDialog: async () => {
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
        await get().importFromPath(path);
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "자막 파일 선택 대화상자를 열지 못했습니다.";
        });
      }
    },

    importFromPath: async (path) => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.error =
            "데스크톱 앱(Tauri) 환경에서만 외부 자막 파일을 불러올 수 있습니다.";
        });
        return;
      }

      set((state) => {
        state.loading = true;
        state.error = null;
        state.lastExportResult = null;
      });

      try {
        const doc = await importSubtitleFile(path);
        set((state) => {
          state.loading = false;
          state.segments = doc.segments;
          state.selectedSegmentId = doc.segments[0]?.id ?? null;
          state.sourcePath = doc.sourcePath ?? path;
          state.translated = false;
        });
      } catch (err) {
        set((state) => {
          state.loading = false;
          state.error =
            err instanceof Error
              ? err.message
              : "외부 자막 파일을 불러오지 못했습니다.";
        });
      }
    },

    exportToDialog: async (activeMediaFileName = null) => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.error =
            "데스크톱 앱(Tauri) 환경에서만 자막 파일을 저장할 수 있습니다.";
        });
        return;
      }

      const { segments, sourcePath, translated } = get();
      if (segments.length === 0) {
        set((state) => {
          state.error = "저장할 자막 세그먼트가 없습니다.";
        });
        return;
      }

      const problem = validateSubtitleSegments(segments);
      if (problem) {
        set((state) => {
          state.error = problem;
        });
        return;
      }

      set((state) => {
        state.error = null;
        state.lastExportResult = null;
      });

      let targetPath: string | null;
      try {
        const defaultName = suggestSubtitleExportFileName(
          sourcePath,
          activeMediaFileName,
          translated,
        );
        targetPath = await pickSubtitleSaveFile(defaultName);
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "자막 저장 대화상자를 열지 못했습니다.";
        });
        return;
      }

      if (!targetPath) {
        return;
      }

      set((state) => {
        state.exporting = true;
      });

      try {
        const result = await exportSubtitleFile(targetPath, segments);
        set((state) => {
          state.exporting = false;
          state.lastExportResult = result;
        });
      } catch (err) {
        set((state) => {
          state.exporting = false;
          state.error =
            err instanceof Error
              ? err.message
              : "자막 파일을 저장하지 못했습니다.";
        });
      }
    },

    selectSegment: (id) =>
      set((state) => {
        state.selectedSegmentId = id;
      }),

    updateSegmentText: (id, text) =>
      set((state) => {
        const target = state.segments.find((seg) => seg.id === id);
        if (!target) {
          return;
        }
        target.text = text;
        state.lastExportResult = null;
      }),

    updateSegmentTime: (id, startMs, endMs) => {
      if (
        !Number.isFinite(startMs) ||
        !Number.isFinite(endMs) ||
        startMs < 0 ||
        endMs < 0
      ) {
        return { ok: false, error: "유효한 타임코드 값을 입력해 주세요." };
      }
      const roundedStart = Math.round(startMs);
      const roundedEnd = Math.round(endMs);
      if (roundedEnd <= roundedStart) {
        return {
          ok: false,
          error: "종료 타임코드는 시작 타임코드보다 커야 합니다.",
        };
      }

      let found = false;
      set((state) => {
        const target = state.segments.find((seg) => seg.id === id);
        if (!target) {
          return;
        }
        found = true;
        target.startMs = roundedStart;
        target.endMs = roundedEnd;
        state.lastExportResult = null;
      });

      return found
        ? { ok: true }
        : { ok: false, error: "선택된 자막 세그먼트를 찾을 수 없습니다." };
    },

    clearNotice: () =>
      set((state) => {
        state.error = null;
        state.lastExportResult = null;
      }),

    reset: () =>
      set((state) => {
        state.segments = [];
        state.selectedSegmentId = null;
        state.sourcePath = null;
        state.translated = false;
        state.loading = false;
        state.exporting = false;
        state.lastExportResult = null;
        state.error = null;
      }),
  })),
);
