import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import { isTauriRuntime } from "../services/ipc";
import {
  checkExportCompatibility,
  pickExportDirectory,
  startExportJob,
} from "../services/media";
import { extractFileName } from "../services/subtitle";
import { useAppStore } from "./appStore";
import { useJobStore } from "./jobStore";
import type {
  CompatibilityReport,
  ExportCompletedEvent,
  ExportCutClip,
  ExportMode,
  MediaMetadata,
  TimelineClip,
} from "../types/media";
import type { ExportConfig } from "../types/ipc";
import type { ProjectCut } from "../types/project";

const MIN_CLIP_DURATION_SEC = 0.05;

let nextClipSeq = 1;

function allocateClipId(): string {
  const id = `clip-${nextClipSeq}`;
  nextClipSeq += 1;
  return id;
}

export interface PendingReencodeConfirm {
  mode: ExportMode;
  outputDir: string;
  report: CompatibilityReport;
  clips: ExportCutClip[];
  /** clips와 같은 순서의 타임라인 컷 ID */
  clipIds: string[];
}

export interface TimelineStoreState {
  clips: TimelineClip[];
  selectedClipId: string | null;
  markMediaId: string | null;
  markInSec: number | null;
  markOutSec: number | null;
  checkingCompatibility: boolean;
  pendingReencodeConfirm: PendingReencodeConfirm | null;
  lastExportResult: ExportCompletedEvent | null;
  exportError: string | null;
  /** 원본 경로가 같은 컷에 미디어를 연결한다. addMissing이면 컷이 없는 미디어를 전체 길이로 추가한다. */
  ensureMediaOnTimeline: (items: MediaMetadata[], addMissing?: boolean) => void;
  loadCuts: (cuts: ProjectCut[]) => void;
  addClipFromMedia: (
    media: MediaMetadata,
    range?: { startSec: number; endSec: number },
  ) => TimelineClip | null;
  removeClipsForMedia: (mediaId: string) => void;
  selectClip: (clipId: string | null) => void;
  setMarkIn: (mediaId: string, timeSec: number) => void;
  setMarkOut: (mediaId: string, timeSec: number) => void;
  clearMarks: () => void;
  addClipFromInOut: (media: MediaMetadata) => boolean;
  splitClipAt: (clipId: string, splitTimeSec: number) => boolean;
  deleteClip: (clipId: string) => void;
  reorderClip: (fromIndex: number, toIndex: number) => void;
  moveClipBy: (clipId: string, delta: -1 | 1) => void;
  /** 저장 옵션을 설정 파일에 저장한 뒤 저장을 시작한다. */
  exportWithSettings: (
    mode: ExportMode,
    settings: ExportConfig,
  ) => Promise<void>;
  requestExport: (mode: ExportMode) => Promise<void>;
  /** simple이면 컷을 바깥쪽 키프레임까지 넓혀 무손실로, precise이면 재인코딩으로 저장한다. */
  confirmReencodeExport: (method: "simple" | "precise") => Promise<void>;
  cancelReencodeExport: () => void;
  handleExportCompleted: (event: ExportCompletedEvent) => void;
  clearExportNotice: () => void;
  reset: () => void;
}

/** 컷의 mediaId를 현재 불러온 미디어에 맞춘다. 원본이 없는 컷은 연결을 해제한다. */
export function relinkClips(
  clips: TimelineClip[],
  items: MediaMetadata[],
): TimelineClip[] {
  const ids = new Map(items.map((item) => [item.path, item.id]));
  return clips.map((clip) => {
    const mediaId = ids.get(clip.mediaPath) ?? "";
    return clip.mediaId === mediaId ? clip : { ...clip, mediaId };
  });
}

function toExportCutClips(clips: TimelineClip[]): ExportCutClip[] {
  return clips.map((clip) => ({
    mediaId: clip.mediaId,
    startSec: clip.sourceStartSec,
    endSec: clip.sourceEndSec,
  }));
}

function resolveInOutRange(
  state: TimelineStoreState,
  media: MediaMetadata,
): { startSec: number; endSec: number } | null {
  if (state.markMediaId !== media.id) {
    return null;
  }
  if (state.markInSec === null && state.markOutSec === null) {
    return null;
  }
  const startSec = Math.max(0, Math.min(media.durationSec, state.markInSec ?? 0));
  const endSec = Math.max(
    0,
    Math.min(media.durationSec, state.markOutSec ?? media.durationSec),
  );
  if (endSec - startSec < MIN_CLIP_DURATION_SEC) {
    return null;
  }
  return { startSec, endSec };
}

export const useTimelineStore = create<TimelineStoreState>()(
  immer((set, get) => ({
    clips: [],
    selectedClipId: null,
    markMediaId: null,
    markInSec: null,
    markOutSec: null,
    checkingCompatibility: false,
    pendingReencodeConfirm: null,
    lastExportResult: null,
    exportError: null,

    ensureMediaOnTimeline: (items, addMissing = true) =>
      set((state) => {
        for (const media of items) {
          const existing = state.clips.filter(
            (clip) => clip.mediaPath === media.path,
          );
          for (const clip of existing) {
            clip.mediaId = media.id;
          }
          if (
            !addMissing ||
            existing.length > 0 ||
            media.durationSec < MIN_CLIP_DURATION_SEC
          ) {
            continue;
          }
          const clip: TimelineClip = {
            id: allocateClipId(),
            mediaId: media.id,
            mediaPath: media.path,
            fileName: media.fileName,
            sourceStartSec: 0,
            sourceEndSec: media.durationSec,
          };
          state.clips.push(clip);
          if (!state.selectedClipId) {
            state.selectedClipId = clip.id;
          }
        }
      }),

    loadCuts: (cuts) => {
      get().reset();
      set((state) => {
        state.clips = cuts.map((cut) => ({
          id: allocateClipId(),
          mediaId: "",
          mediaPath: cut.file,
          fileName: extractFileName(cut.file),
          sourceStartSec: cut.startSec,
          sourceEndSec: cut.endSec,
        }));
        state.selectedClipId = state.clips[0]?.id ?? null;
      });
    },

    addClipFromMedia: (media, range) => {
      const startSec = Math.max(
        0,
        Math.min(media.durationSec, range?.startSec ?? 0),
      );
      const endSec = Math.max(
        0,
        Math.min(media.durationSec, range?.endSec ?? media.durationSec),
      );
      if (endSec - startSec < MIN_CLIP_DURATION_SEC) {
        return null;
      }

      const clip: TimelineClip = {
        id: allocateClipId(),
        mediaId: media.id,
        mediaPath: media.path,
        fileName: media.fileName,
        sourceStartSec: startSec,
        sourceEndSec: endSec,
      };

      set((state) => {
        state.clips.push(clip);
        state.selectedClipId = clip.id;
        state.exportError = null;
      });
      return clip;
    },

    removeClipsForMedia: (mediaId) =>
      set((state) => {
        state.clips = state.clips.filter((clip) => clip.mediaId !== mediaId);
        if (
          state.selectedClipId &&
          !state.clips.some((clip) => clip.id === state.selectedClipId)
        ) {
          state.selectedClipId = state.clips[0]?.id ?? null;
        }
        if (state.markMediaId === mediaId) {
          state.markMediaId = null;
          state.markInSec = null;
          state.markOutSec = null;
        }
      }),

    selectClip: (clipId) =>
      set((state) => {
        state.selectedClipId = clipId;
      }),

    setMarkIn: (mediaId, timeSec) =>
      set((state) => {
        const safe = Number.isFinite(timeSec) ? Math.max(0, timeSec) : 0;
        if (state.markMediaId !== mediaId) {
          state.markMediaId = mediaId;
          state.markOutSec = null;
        }
        state.markInSec = safe;
        if (state.markOutSec !== null && state.markOutSec <= safe) {
          state.markOutSec = null;
        }
        state.exportError = null;
      }),

    setMarkOut: (mediaId, timeSec) =>
      set((state) => {
        const safe = Number.isFinite(timeSec) ? Math.max(0, timeSec) : 0;
        if (state.markMediaId !== mediaId) {
          state.markMediaId = mediaId;
          state.markInSec = null;
        }
        state.markOutSec = safe;
        if (state.markInSec !== null && state.markInSec >= safe) {
          state.markInSec = null;
        }
        state.exportError = null;
      }),

    clearMarks: () =>
      set((state) => {
        state.markMediaId = null;
        state.markInSec = null;
        state.markOutSec = null;
      }),

    addClipFromInOut: (media) => {
      const range = resolveInOutRange(get(), media);
      if (!range) {
        set((state) => {
          state.exportError =
            "유효한 In/Out 구간을 지정해 주세요 (Out > In, 최소 0.05초 이상).";
        });
        return false;
      }

      const created = get().addClipFromMedia(media, range);
      if (!created) {
        return false;
      }

      set((state) => {
        state.markMediaId = null;
        state.markInSec = null;
        state.markOutSec = null;
      });
      return true;
    },

    splitClipAt: (clipId, splitTimeSec) => {
      const current = get();
      const idx = current.clips.findIndex((clip) => clip.id === clipId);
      if (idx < 0) {
        return false;
      }
      const target = current.clips[idx];
      if (
        !Number.isFinite(splitTimeSec) ||
        splitTimeSec - target.sourceStartSec < MIN_CLIP_DURATION_SEC ||
        target.sourceEndSec - splitTimeSec < MIN_CLIP_DURATION_SEC
      ) {
        set((state) => {
          state.exportError =
            "재생 헤드가 선택된 클립 내부에 있어야 분할할 수 있습니다 (양쪽 최소 0.05초 이상).";
        });
        return false;
      }

      const rightClip: TimelineClip = {
        ...target,
        id: allocateClipId(),
        sourceStartSec: splitTimeSec,
      };

      set((state) => {
        state.clips[idx].sourceEndSec = splitTimeSec;
        state.clips.splice(idx + 1, 0, rightClip);
        state.selectedClipId = rightClip.id;
        state.exportError = null;
      });
      return true;
    },

    deleteClip: (clipId) =>
      set((state) => {
        const idx = state.clips.findIndex((clip) => clip.id === clipId);
        if (idx < 0) {
          return;
        }
        state.clips.splice(idx, 1);
        if (state.selectedClipId === clipId) {
          const next = state.clips[idx] ?? state.clips[idx - 1] ?? null;
          state.selectedClipId = next?.id ?? null;
        }
        state.exportError = null;
      }),

    reorderClip: (fromIndex, toIndex) =>
      set((state) => {
        if (
          fromIndex === toIndex ||
          fromIndex < 0 ||
          toIndex < 0 ||
          fromIndex >= state.clips.length ||
          toIndex >= state.clips.length
        ) {
          return;
        }
        const [moved] = state.clips.splice(fromIndex, 1);
        state.clips.splice(toIndex, 0, moved);
      }),

    moveClipBy: (clipId, delta) => {
      const clips = get().clips;
      const fromIndex = clips.findIndex((clip) => clip.id === clipId);
      if (fromIndex < 0) {
        return;
      }
      const toIndex = fromIndex + delta;
      if (toIndex < 0 || toIndex >= clips.length) {
        return;
      }
      get().reorderClip(fromIndex, toIndex);
    },

    exportWithSettings: async (mode, settings) => {
      await useAppStore.getState().saveExportSettings(settings);
      const { error } = useAppStore.getState();
      if (error) {
        set((state) => {
          state.exportError = error;
        });
        return;
      }
      await get().requestExport(mode);
    },

    requestExport: async (mode) => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.exportError =
            "데스크톱 앱(Tauri) 환경에서만 영상 저장을 실행할 수 있습니다.";
        });
        return;
      }

      const clips = get().clips;
      if (clips.length === 0) {
        set((state) => {
          state.exportError = "타임라인에 저장할 클립이 없습니다.";
        });
        return;
      }
      if (clips.some((clip) => !clip.mediaId)) {
        set((state) => {
          state.exportError =
            "원본 파일이 없는 컷이 있습니다. 원본 파일을 다시 불러오거나 해당 컷을 삭제한 뒤 저장해 주세요.";
        });
        return;
      }

      set((state) => {
        state.exportError = null;
        state.lastExportResult = null;
      });

      let outputDir: string | null;
      try {
        outputDir = await pickExportDirectory();
      } catch (err) {
        set((state) => {
          state.exportError =
            err instanceof Error
              ? err.message
              : "저장 폴더 선택 대화상자를 열지 못했습니다.";
        });
        return;
      }

      if (!outputDir) {
        return;
      }

      const exportClips = toExportCutClips(clips);

      set((state) => {
        state.checkingCompatibility = true;
      });

      const precise =
        useAppStore.getState().bootstrap?.config.export.mode === "reencode_mkv";

      try {
        const report = precise
          ? null
          : await checkExportCompatibility(exportClips, mode);
        if (report && !report.compatible) {
          set((state) => {
            state.pendingReencodeConfirm = {
              mode,
              outputDir,
              report,
              clips: exportClips,
              clipIds: clips.map((clip) => clip.id),
            };
          });
          return;
        }

        const snapshot = await startExportJob(
          {
            clips: exportClips,
            mode,
            outputDir,
            allowReencode: precise,
          },
          (event) => useJobStore.getState().applySnapshot(event),
        );
        useJobStore.getState().applySnapshot(snapshot);
      } catch (err) {
        set((state) => {
          state.exportError =
            err instanceof Error
              ? err.message
              : "저장 작업을 시작하지 못했습니다.";
        });
      } finally {
        set((state) => {
          state.checkingCompatibility = false;
        });
      }
    },

    confirmReencodeExport: async (method) => {
      const pending = get().pendingReencodeConfirm;
      if (!pending) {
        return;
      }
      const exportClips = pending.clips.map((clip, idx) => {
        const range =
          method === "simple" &&
          pending.report.mismatches.find((item) => item.clipIndex === idx)
            ?.keyframeRange;
        return range ? { ...clip, startSec: range[0], endSec: range[1] } : clip;
      });

      set((state) => {
        state.pendingReencodeConfirm = null;
        state.exportError = null;
        state.checkingCompatibility = true;
      });

      try {
        const snapshot = await startExportJob(
          {
            clips: exportClips,
            mode: pending.mode,
            outputDir: pending.outputDir,
            allowReencode: method === "precise",
          },
          (event) => useJobStore.getState().applySnapshot(event),
        );
        if (method === "simple") {
          set((state) => {
            for (const clip of state.clips) {
              const idx = pending.clipIds.indexOf(clip.id);
              // 저장을 준비하는 동안 사용자가 바꾼 컷은 그대로 둔다.
              if (
                idx >= 0 &&
                clip.sourceStartSec === pending.clips[idx].startSec &&
                clip.sourceEndSec === pending.clips[idx].endSec
              ) {
                clip.sourceStartSec = exportClips[idx].startSec;
                clip.sourceEndSec = exportClips[idx].endSec;
              }
            }
          });
        }
        useJobStore.getState().applySnapshot(snapshot);
      } catch (err) {
        set((state) => {
          state.exportError =
            err instanceof Error
              ? err.message
              : "저장 작업을 시작하지 못했습니다.";
        });
      } finally {
        set((state) => {
          state.checkingCompatibility = false;
        });
      }
    },

    cancelReencodeExport: () =>
      set((state) => {
        state.pendingReencodeConfirm = null;
      }),

    handleExportCompleted: (event) =>
      set((state) => {
        state.lastExportResult = event;
        state.exportError = null;
      }),

    clearExportNotice: () =>
      set((state) => {
        state.lastExportResult = null;
        state.exportError = null;
      }),

    reset: () => {
      nextClipSeq = 1;
      set((state) => {
        state.clips = [];
        state.selectedClipId = null;
        state.markMediaId = null;
        state.markInSec = null;
        state.markOutSec = null;
        state.checkingCompatibility = false;
        state.pendingReencodeConfirm = null;
        state.lastExportResult = null;
        state.exportError = null;
      });
    },
  })),
);
