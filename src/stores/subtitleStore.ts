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
import type {
  SubtitleContent,
  SubtitleExportOptions,
  SubtitleExportResult,
  SubtitleSegment,
} from "../types/subtitle";
import {
  availableContent,
  mergeSegments,
  searchPattern,
  splitSegment,
  subtitleText,
} from "../utils/subtitle";

export interface SubtitleTimeUpdateResult {
  ok: boolean;
  error?: string;
}

export interface SubtitleStoreState {
  segments: SubtitleSegment[];
  selectedSegmentId: string | null;
  /** 여러 자막을 선택했을 때 선택한 자막의 반대쪽 끝 */
  rangeEndId: string | null;
  sourcePath: string | null;
  /** 번역문의 언어 코드 */
  translationLanguage: string | null;
  /** 미리보기와 타임라인에 표시할 내용 */
  previewContent: SubtitleContent;
  exportOptions: SubtitleExportOptions;
  loading: boolean;
  exporting: boolean;
  lastExportResult: SubtitleExportResult | null;
  error: string | null;
  setSegments: (
    segments: SubtitleSegment[],
    sourcePath?: string | null,
    translationLanguage?: string | null,
  ) => void;
  /** 번역 결과를 원문이 그대로인 자막에만 넣고, 넣지 못한 자막의 수를 반환한다. */
  applyTranslation: (
    translated: SubtitleSegment[],
    language: string,
    input: { sourcePath: string | null; segments: SubtitleSegment[] } | null,
  ) => number;
  setPreviewContent: (content: SubtitleContent) => void;
  setExportOptions: (options: Partial<SubtitleExportOptions>) => void;
  importFromDialog: () => Promise<void>;
  importFromPath: (path: string) => Promise<void>;
  exportToDialog: (activeMediaFileName?: string | null) => Promise<void>;
  /** extend이면 기존 선택부터 id까지의 범위를 선택한다. */
  selectSegment: (id: string | null, extend?: boolean) => void;
  updateSegmentText: (id: string, text: string, field?: TextField) => void;
  updateSegmentTime: (
    id: string,
    startMs: number,
    endMs: number,
  ) => SubtitleTimeUpdateResult;
  addSegment: (nowMs: number) => void;
  splitSelected: (nowMs: number) => void;
  /** 선택한 범위를 합친다. 하나만 선택했으면 다음 자막과 합친다. */
  mergeSelected: () => void;
  deleteSelected: () => void;
  /** 바꾼 개수를 반환한다. onlyId를 지정하면 그 자막에서만 바꾼다. */
  replaceText: (
    query: string,
    replacement: string,
    options: { fields: TextField[]; matchCase: boolean; onlyId?: string },
  ) => number;
  clearNotice: () => void;
  reset: () => void;
}

export type TextField = "text" | "translation";

const NEW_SEGMENT_MS = 2_000;

/** 선택한 자막의 첫 번째와 마지막 위치 */
export function selectedRange({
  segments,
  selectedSegmentId,
  rangeEndId,
}: Pick<
  SubtitleStoreState,
  "segments" | "selectedSegmentId" | "rangeEndId"
>): [number, number] | null {
  const anchor = segments.findIndex((seg) => seg.id === selectedSegmentId);
  if (anchor < 0) {
    return null;
  }
  const end = segments.findIndex((seg) => seg.id === rangeEndId);
  return end < 0
    ? [anchor, anchor]
    : [Math.min(anchor, end), Math.max(anchor, end)];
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

/** 저장하거나 번역할 수 없는 첫 자막의 오류 문구를 반환한다. [first, last]를 지정하면 그 범위만 검사한다. */
export function validateSubtitleSegments(
  segments: readonly SubtitleSegment[],
  content: SubtitleContent = "original",
  [first, last]: [number, number] = [0, segments.length - 1],
): string | null {
  for (let i = first; i <= last; i += 1) {
    const { startMs, endMs, text, translation = "" } = segments[i];
    const label = `자막 #${i + 1}`;
    if (endMs <= startMs) {
      return `${label}: 종료 타임코드는 시작 타임코드보다 커야 합니다.`;
    }
    const textProblem =
      content !== "translation" && validateSubtitleSegmentText(text);
    if (textProblem) {
      return `${label}: ${textProblem}`;
    }
    const translationProblem =
      content !== "original" && validateSubtitleSegmentText(translation);
    if (translationProblem) {
      return `${label} 번역문: ${translationProblem}`;
    }
  }
  return null;
}

export const useSubtitleStore = create<SubtitleStoreState>()(
  immer((set, get) => ({
    segments: [],
    selectedSegmentId: null,
    rangeEndId: null,
    sourcePath: null,
    translationLanguage: null,
    previewContent: "translation",
    // CP949로 잘못 읽는 플레이어가 있어 BOM을 기본으로 붙인다.
    exportOptions: { utf8Bom: true, content: "translation" },
    loading: false,
    exporting: false,
    lastExportResult: null,
    error: null,

    setSegments: (segments, sourcePath = null, translationLanguage = null) =>
      set((state) => {
        state.segments = segments.map((seg) => ({ ...seg }));
        state.selectedSegmentId = segments[0]?.id ?? null;
        state.rangeEndId = null;
        state.sourcePath = sourcePath;
        state.translationLanguage = translationLanguage;
        state.lastExportResult = null;
        state.error = null;
      }),

    applyTranslation: (translated, language, input) => {
      let applied = 0;
      set((state) => {
        if (input && state.sourcePath !== input.sourcePath) {
          // 번역하는 동안 다른 자막을 열었으면 번역에 사용한 자막으로 되돌린다.
          state.segments = input.segments.map((seg) => ({ ...seg }));
          state.selectedSegmentId = input.segments[0]?.id ?? null;
          state.rangeEndId = null;
          state.sourcePath = input.sourcePath;
        }
        const submitted = new Map(
          input?.segments.map((seg) => [seg.id, seg.text]),
        );
        const results = new Map(translated.map((seg) => [seg.id, seg.text]));
        for (const seg of state.segments) {
          const translation = results.get(seg.id);
          if (
            translation !== undefined &&
            (submitted.get(seg.id) ?? seg.text) === seg.text
          ) {
            seg.translation = translation;
            applied += 1;
          }
        }
        if (applied > 0) {
          state.translationLanguage = language;
        }
        state.lastExportResult = null;
        state.error = null;
      });
      return translated.length - applied;
    },

    setPreviewContent: (content) =>
      set((state) => {
        state.previewContent = content;
      }),

    setExportOptions: (options) =>
      set((state) => {
        Object.assign(state.exportOptions, options);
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
          state.rangeEndId = null;
          state.sourcePath = doc.sourcePath ?? path;
          state.translationLanguage = null;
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

      const { segments, sourcePath, translationLanguage, exportOptions } =
        get();
      const content = availableContent(segments, exportOptions.content);
      if (segments.length === 0) {
        set((state) => {
          state.error = "저장할 자막 세그먼트가 없습니다.";
        });
        return;
      }

      const problem = validateSubtitleSegments(segments, content);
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
          content,
          translationLanguage,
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
        const result = await exportSubtitleFile(
          targetPath,
          segments.map(({ id, startMs, endMs, ...texts }) => ({
            id,
            startMs,
            endMs,
            text: subtitleText({ id, startMs, endMs, ...texts }, content),
          })),
          exportOptions.utf8Bom,
        );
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

    selectSegment: (id, extend = false) =>
      set((state) => {
        if (extend && state.selectedSegmentId) {
          state.rangeEndId = id;
        } else {
          state.selectedSegmentId = id;
          state.rangeEndId = null;
        }
      }),

    updateSegmentText: (id, text, field = "text") =>
      set((state) => {
        const target = state.segments.find((seg) => seg.id === id);
        if (!target) {
          return;
        }
        target[field] = text;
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

    addSegment: (nowMs) =>
      set((state) => {
        const startMs = Math.max(0, Math.round(nowMs));
        const index = state.segments.findIndex((seg) => seg.startMs > startMs);
        const next = state.segments[index];
        const id = crypto.randomUUID();
        state.segments.splice(index < 0 ? state.segments.length : index, 0, {
          id,
          startMs,
          endMs: Math.min(startMs + NEW_SEGMENT_MS, next?.startMs ?? Infinity),
          text: "",
        });
        state.selectedSegmentId = id;
        state.rangeEndId = null;
        state.lastExportResult = null;
      }),

    splitSelected: (nowMs) =>
      set((state) => {
        const range = selectedRange(state);
        if (!range) {
          return;
        }
        const [index] = range;
        const parts = splitSegment(
          { ...state.segments[index] },
          Math.round(nowMs),
          crypto.randomUUID(),
        );
        if (parts.length > 1) {
          state.segments.splice(index, 1, ...parts);
          state.rangeEndId = null;
          state.lastExportResult = null;
        }
      }),

    mergeSelected: () =>
      set((state) => {
        const range = selectedRange(state);
        if (!range) {
          return;
        }
        const first = range[0];
        const last = Math.max(range[1], first + 1);
        if (last >= state.segments.length) {
          return;
        }
        const merged = mergeSegments(state.segments.slice(first, last + 1));
        state.segments.splice(first, last - first + 1, merged);
        state.selectedSegmentId = merged.id;
        state.rangeEndId = null;
        state.lastExportResult = null;
      }),

    deleteSelected: () =>
      set((state) => {
        const range = selectedRange(state);
        if (!range) {
          return;
        }
        const [first, last] = range;
        state.segments.splice(first, last - first + 1);
        const next = state.segments[first] ?? state.segments[first - 1];
        state.selectedSegmentId = next?.id ?? null;
        state.rangeEndId = null;
        state.lastExportResult = null;
      }),

    replaceText: (query, replacement, { fields, matchCase, onlyId }) => {
      if (!query) {
        return 0;
      }
      let count = 0;
      const pattern = searchPattern(query, matchCase);
      set((state) => {
        for (const seg of state.segments) {
          if (onlyId && seg.id !== onlyId) {
            continue;
          }
          for (const field of fields) {
            const text = seg[field];
            if (text) {
              seg[field] = text.replace(pattern, () => {
                count += 1;
                return replacement;
              });
            }
          }
        }
        if (count > 0) {
          state.lastExportResult = null;
        }
      });
      return count;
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
        state.rangeEndId = null;
        state.sourcePath = null;
        state.translationLanguage = null;
        state.loading = false;
        state.exporting = false;
        state.lastExportResult = null;
        state.error = null;
      }),
  })),
);
