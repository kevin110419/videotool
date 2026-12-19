import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import { isTauriRuntime } from "../services/ipc";
import {
  checkExportCompatibility,
  pickExportDirectory,
  startExportJob,
} from "../services/media";
import { useJobStore } from "./jobStore";
import type {
  CompatibilityReport,
  ExportCompletedEvent,
  ExportCutClip,
  ExportMode,
  MediaMetadata,
  TimelineClip,
} from "../types/media";

const MIN_CLIP_DURATION_SEC = 0.05;

let nextClipSeq = 1;

function allocateClipId(): string {
  const id = `clip-${nextClipSeq}`;
  nextClipSeq += 1;
  return id;
}

export interface PendingReencodeConfirm {
  outputDir: string;
  report: CompatibilityReport;
  clips: ExportCutClip[];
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
  ensureMediaOnTimeline: (items: MediaMetadata[]) => void;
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
  applyInOutToSelectedClip: (media: MediaMetadata) => boolean;
  splitClipAt: (clipId: string, splitTimeSec: number) => boolean;
  deleteClip: (clipId: string) => void;
  reorderClip: (fromIndex: number, toIndex: number) => void;
  moveClipBy: (clipId: string, delta: -1 | 1) => void;
  requestExport: (mode: ExportMode) => Promise<void>;
  confirmReencodeExport: () => Promise<void>;
  cancelReencodeExport: () => void;
  handleExportCompleted: (event: ExportCompletedEvent) => void;
  clearExportNotice: () => void;
  reset: () => void;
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

    ensureMediaOnTimeline: (items) =>
      set((state) => {
        for (const media of items) {
          if (media.durationSec < MIN_CLIP_DURATION_SEC) {
            continue;
          }
          const alreadyExists = state.clips.some(
            (clip) => clip.mediaId === media.id,
          );
          if (alreadyExists) {
            continue;
          }
          const clip: TimelineClip = {
            id: allocateClipId(),
            mediaId: media.id,
            fileName: media.fileName,
            sourceStartSec: 0,
            sourceEndSec: media.durationSec,
            sourceDurationSec: media.durationSec,
            fps: media.fps,
          };
          state.clips.push(clip);
          if (!state.selectedClipId) {
            state.selectedClipId = clip.id;
          }
        }
      }),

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
        fileName: media.fileName,
        sourceStartSec: startSec,
        sourceEndSec: endSec,
        sourceDurationSec: media.durationSec,
        fps: media.fps,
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

    applyInOutToSelectedClip: (media) => {
      const current = get();
      const range = resolveInOutRange(current, media);
      const selected = current.clips.find(
        (clip) => clip.id === current.selectedClipId,
      );
      if (!selected || selected.mediaId !== media.id || !range) {
        set((state) => {
          state.exportError =
            "현재 미디어의 클립을 선택하고 유효한 In/Out 구간을 지정해 주세요.";
        });
        return false;
      }

      set((state) => {
        const target = state.clips.find(
          (clip) => clip.id === state.selectedClipId,
        );
        if (target) {
          target.sourceStartSec = range.startSec;
          target.sourceEndSec = range.endSec;
        }
        state.markMediaId = null;
        state.markInSec = null;
        state.markOutSec = null;
        state.exportError = null;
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

    requestExport: async (mode) => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.exportError =
            "데스크톱 앱(Tauri) 환경에서만 영상 내보내기를 실행할 수 있습니다.";
        });
        return;
      }

      const clips = get().clips;
      if (clips.length === 0) {
        set((state) => {
          state.exportError = "타임라인에 내보낼 클립이 없습니다.";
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

      if (mode === "merge") {
        set((state) => {
          state.checkingCompatibility = true;
        });

        try {
          const report = await checkExportCompatibility(exportClips);
          set((state) => {
            state.checkingCompatibility = false;
          });

          if (!report.compatible) {
            set((state) => {
              state.pendingReencodeConfirm = {
                outputDir,
                report,
                clips: exportClips,
              };
            });
            return;
          }
        } catch (err) {
          set((state) => {
            state.checkingCompatibility = false;
            state.exportError =
              err instanceof Error
                ? err.message
                : "스트림 호환성을 확인하지 못했습니다.";
          });
          return;
        }
      }

      try {
        const snapshot = await startExportJob(
          {
            clips: exportClips,
            mode,
            outputDir,
            allowReencode: false,
          },
          (event) => useJobStore.getState().applySnapshot(event),
        );
        useJobStore.getState().applySnapshot(snapshot);
      } catch (err) {
        set((state) => {
          state.exportError =
            err instanceof Error
              ? err.message
              : "내보내기 작업을 시작하지 못했습니다.";
        });
      }
    },

    confirmReencodeExport: async () => {
      const pending = get().pendingReencodeConfirm;
      if (!pending) {
        return;
      }

      set((state) => {
        state.pendingReencodeConfirm = null;
        state.exportError = null;
      });

      try {
        const snapshot = await startExportJob(
          {
            clips: pending.clips,
            mode: "merge",
            outputDir: pending.outputDir,
            allowReencode: true,
          },
          (event) => useJobStore.getState().applySnapshot(event),
        );
        useJobStore.getState().applySnapshot(snapshot);
      } catch (err) {
        set((state) => {
          state.exportError =
            err instanceof Error
              ? err.message
              : "정밀 재인코딩 병합을 시작하지 못했습니다.";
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
