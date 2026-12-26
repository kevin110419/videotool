import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import { IpcClientError, isTauriRuntime } from "../services/ipc";
import {
  checkFfmpegStatus,
  ensureFfmpegRuntime,
  listMediaItems,
  loadMediaFiles,
  loadTimelineStrip,
  pickMediaFiles,
  prepareMediaProxy,
  probeMediaKeyframes,
  removeMediaItem,
} from "../services/media";
import { useJobStore } from "./jobStore";
import { useTimelineStore } from "./timelineStore";
import type {
  FfmpegStatus,
  MediaLoadFailure,
  MediaMetadata,
  TimelineStrip,
} from "../types/media";
import { computeFrameStepTime } from "../utils/timecode";

export interface MediaStoreState {
  items: MediaMetadata[];
  activeMediaId: string | null;
  currentTime: number;
  isPlaying: boolean;
  /** 미리보기 볼륨(0~100) */
  volume: number;
  playbackRate: number;
  loopEnabled: boolean;
  loadingFiles: boolean;
  ffmpegAvailable: boolean | null;
  downloadingFfmpeg: boolean;
  pendingLoadPaths: string[];
  /** 대기 중인 파일을 불러온 뒤 타임라인에 새 컷으로 추가할지 여부 */
  pendingAddClips: boolean;
  probingKeyframesIds: Record<string, boolean>;
  /** 타임라인의 썸네일과 파형. 만들지 못한 영상은 null이다. */
  strips: Record<string, TimelineStrip | null>;
  loadingStripId: string | null;
  proxyAttemptStage: Record<string, "initial" | "transcode">;
  error: string | null;
  failures: MediaLoadFailure[];
  syncMediaItems: () => Promise<void>;
  syncFfmpegStatus: () => Promise<void>;
  handleFfmpegReady: (status: FfmpegStatus) => void;
  retryFfmpegDownload: () => Promise<void>;
  openFileDialog: () => Promise<void>;
  loadPaths: (paths: string[], addClips?: boolean) => Promise<void>;
  selectMedia: (mediaId: string) => void;
  removeMedia: (mediaId: string) => Promise<void>;
  applyMediaUpdate: (metadata: MediaMetadata) => void;
  probeKeyframes: (mediaId: string) => Promise<void>;
  loadStrip: (mediaId: string) => Promise<void>;
  requestProxy: (
    mediaId: string,
    options?: { forceTranscode?: boolean },
  ) => Promise<void>;
  setCurrentTime: (timeSec: number) => void;
  setIsPlaying: (playing: boolean) => void;
  changeVolume: (delta: number) => void;
  setPlaybackRate: (rate: number) => void;
  toggleLoop: () => void;
  stepFrame: (deltaFrames: number) => number;
  clearError: () => void;
}

export const useMediaStore = create<MediaStoreState>()(
  immer((set, get) => ({
    items: [],
    activeMediaId: null,
    currentTime: 0,
    isPlaying: false,
    volume: 100,
    playbackRate: 1,
    loopEnabled: false,
    loadingFiles: false,
    ffmpegAvailable: null,
    downloadingFfmpeg: false,
    pendingLoadPaths: [],
    pendingAddClips: true,
    probingKeyframesIds: {},
    strips: {},
    loadingStripId: null,
    proxyAttemptStage: {},
    error: null,
    failures: [],

    syncFfmpegStatus: async () => {
      if (!isTauriRuntime()) {
        return;
      }

      try {
        const status = await checkFfmpegStatus();
        if (status && typeof status.available === "boolean") {
          set((state) => {
            state.ffmpegAvailable = status.available;
          });
        }
      } catch {
        // 상태 조회 실패는 실제 로드 시 온디맨드 경로로 복구된다.
      }
    },

    handleFfmpegReady: (status) => {
      let queued: string[] = [];
      set((state) => {
        state.ffmpegAvailable = status.available;
        state.downloadingFfmpeg = false;
        if (status.available && state.pendingLoadPaths.length > 0) {
          queued = [...state.pendingLoadPaths];
          state.pendingLoadPaths = [];
        }
      });

      if (queued.length > 0) {
        void get().loadPaths(queued, get().pendingAddClips);
      }
    },

    retryFfmpegDownload: async () => {
      if (!isTauriRuntime() || get().downloadingFfmpeg) {
        return;
      }

      set((state) => {
        state.downloadingFfmpeg = true;
        state.error = null;
      });

      try {
        const result = await ensureFfmpegRuntime((snapshot) => {
          useJobStore.getState().applySnapshot(snapshot);
          if (snapshot.status === "failed" || snapshot.status === "cancelled") {
            set((state) => {
              state.downloadingFfmpeg = false;
              state.error =
                snapshot.status === "cancelled"
                  ? "FFmpeg 다운로드가 취소되었습니다."
                  : (snapshot.message ?? "FFmpeg 다운로드에 실패했습니다.");
            });
          }
        });

        if (result.alreadyAvailable) {
          get().handleFfmpegReady({ available: true });
        } else if (result.job) {
          useJobStore.getState().applySnapshot(result.job);
        }
      } catch (err) {
        set((state) => {
          state.downloadingFfmpeg = false;
          state.error =
            err instanceof Error
              ? err.message
              : "FFmpeg 온디맨드 다운로드를 시작하지 못했습니다.";
        });
      }
    },

    syncMediaItems: async () => {
      if (!isTauriRuntime()) {
        return;
      }

      try {
        const listed = await listMediaItems();
        if (!Array.isArray(listed)) {
          return;
        }
        set((state) => {
          state.items = listed;
          if (
            !state.activeMediaId ||
            !listed.some((item) => item.id === state.activeMediaId)
          ) {
            state.activeMediaId = listed[0]?.id ?? null;
          }
        });
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "불러온 미디어 목록을 동기화하지 못했습니다.";
        });
      }
    },

    openFileDialog: async () => {
      if (!isTauriRuntime()) {
        set((state) => {
          state.error =
            "데스크톱 앱(Tauri) 환경에서만 로컬 동영상 파일을 불러올 수 있습니다.";
        });
        return;
      }

      try {
        const paths = await pickMediaFiles();
        if (paths.length > 0) {
          await get().loadPaths(paths);
        }
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "파일 선택 대화상자를 열지 못했습니다.";
        });
      }
    },

    loadPaths: async (paths, addClips = true) => {
      if (!isTauriRuntime() || paths.length === 0) {
        return;
      }

      set((state) => {
        state.loadingFiles = true;
        state.error = null;
        state.failures = [];
      });

      try {
        const result = await loadMediaFiles(paths);
        let nextActive: MediaMetadata | null = null;

        set((state) => {
          state.loadingFiles = false;
          state.ffmpegAvailable = true;
          state.failures = result.failures;

          for (const loadedItem of result.loaded) {
            // 원본이 바뀌었을 수 있으므로 다시 요청한다. 그대로면 저장된 결과를 바로 받는다.
            delete state.strips[loadedItem.id];
            const existingIdx = state.items.findIndex(
              (item) => item.id === loadedItem.id,
            );
            if (existingIdx >= 0) {
              state.items[existingIdx] = loadedItem;
            } else {
              state.items.push(loadedItem);
            }
          }

          if (result.loaded.length > 0) {
            nextActive = result.loaded[0];
            state.activeMediaId = nextActive.id;
            state.currentTime = 0;
            state.isPlaying = false;
          }
        });

        if (result.loaded.length > 0) {
          useTimelineStore
            .getState()
            .ensureMediaOnTimeline(result.loaded, addClips);
        }

        for (const item of result.loaded) {
          if (!item.keyframesLoaded) {
            void get().probeKeyframes(item.id);
          }
        }

        const active = nextActive as MediaMetadata | null;
        if (
          active &&
          active.playbackStrategy === "needs_proxy" &&
          useJobStore.getState().job?.status !== "running"
        ) {
          void get().requestProxy(active.id);
        }
      } catch (err) {
        if (err instanceof IpcClientError && err.code === "FFMPEG_NOT_FOUND") {
          set((state) => {
            state.loadingFiles = false;
            state.ffmpegAvailable = false;
            state.pendingLoadPaths = [...paths];
            state.pendingAddClips = addClips;
            state.error = null;
          });
          await get().retryFfmpegDownload();
          return;
        }

        set((state) => {
          state.loadingFiles = false;
          state.error =
            err instanceof Error
              ? err.message
              : "동영상 메타데이터를 분석하지 못했습니다.";
        });
      }
    },

    selectMedia: (mediaId) => {
      const target = get().items.find((item) => item.id === mediaId);
      if (!target) {
        return;
      }

      set((state) => {
        state.activeMediaId = mediaId;
        state.currentTime = 0;
        state.isPlaying = false;
        state.error = null;
      });

      if (!target.keyframesLoaded && !get().probingKeyframesIds[mediaId]) {
        void get().probeKeyframes(mediaId);
      }

      if (
        target.playbackStrategy === "needs_proxy" &&
        !get().proxyAttemptStage[mediaId] &&
        useJobStore.getState().job?.status !== "running"
      ) {
        void get().requestProxy(mediaId);
      }
    },

    removeMedia: async (mediaId) => {
      if (isTauriRuntime()) {
        try {
          await removeMediaItem(mediaId);
        } catch (err) {
          set((state) => {
            state.error =
              err instanceof Error
                ? err.message
                : "목록에서 항목을 제거하지 못했습니다.";
          });
          return;
        }
      }

      set((state) => {
        state.items = state.items.filter((item) => item.id !== mediaId);
        delete state.probingKeyframesIds[mediaId];
        delete state.strips[mediaId];
        delete state.proxyAttemptStage[mediaId];
        if (state.activeMediaId === mediaId) {
          state.activeMediaId = state.items[0]?.id ?? null;
          state.currentTime = 0;
          state.isPlaying = false;
        }
      });

      useTimelineStore.getState().removeClipsForMedia(mediaId);
    },

    applyMediaUpdate: (metadata) =>
      set((state) => {
        const idx = state.items.findIndex((item) => item.id === metadata.id);
        if (idx >= 0) {
          state.items[idx] = metadata;
        } else {
          state.items.push(metadata);
        }
      }),

    probeKeyframes: async (mediaId) => {
      if (!isTauriRuntime() || get().probingKeyframesIds[mediaId]) {
        return;
      }

      set((state) => {
        state.probingKeyframesIds[mediaId] = true;
      });

      try {
        const updated = await probeMediaKeyframes(mediaId);
        set((state) => {
          delete state.probingKeyframesIds[mediaId];
          const idx = state.items.findIndex((item) => item.id === updated.id);
          if (idx >= 0) {
            state.items[idx] = updated;
          }
        });
      } catch {
        set((state) => {
          delete state.probingKeyframesIds[mediaId];
        });
      }
    },

    loadStrip: async (mediaId) => {
      if (
        !isTauriRuntime() ||
        mediaId in get().strips ||
        get().loadingStripId === mediaId
      ) {
        return;
      }

      set((state) => {
        state.loadingStripId = mediaId;
      });
      let strip: TimelineStrip | null | undefined = null;
      try {
        strip = await loadTimelineStrip(mediaId);
      } catch (err) {
        // 다른 영상을 선택해 취소되었으면 다시 선택할 때 요청한다.
        if (err instanceof IpcClientError && err.code === "STRIP_CANCELLED") {
          strip = undefined;
        }
      }
      set((state) => {
        if (strip !== undefined) {
          state.strips[mediaId] = strip;
        }
        if (state.loadingStripId === mediaId) {
          state.loadingStripId = null;
        }
      });
    },

    requestProxy: async (mediaId, options) => {
      if (!isTauriRuntime()) {
        return;
      }

      const stage = options?.forceTranscode ? "transcode" : "initial";
      set((state) => {
        state.error = null;
        state.proxyAttemptStage[mediaId] = stage;
      });

      try {
        const initial = await prepareMediaProxy(
          mediaId,
          (snapshot) => useJobStore.getState().applySnapshot(snapshot),
          options,
        );
        useJobStore.getState().applySnapshot(initial);
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "인코딩 변환을 시작하지 못했습니다.";
        });
      }
    },

    setCurrentTime: (timeSec) =>
      set((state) => {
        const active = state.items.find(
          (item) => item.id === state.activeMediaId,
        );
        const maxDur = active ? active.durationSec : Number.POSITIVE_INFINITY;
        const safe = Number.isFinite(timeSec) ? timeSec : 0;
        state.currentTime = Math.max(0, Math.min(maxDur, safe));
      }),

    setIsPlaying: (playing) =>
      set((state) => {
        state.isPlaying = playing;
      }),

    changeVolume: (delta) =>
      set((state) => {
        state.volume = Math.max(0, Math.min(100, state.volume + delta));
      }),

    setPlaybackRate: (rate) =>
      set((state) => {
        state.playbackRate = rate;
      }),

    toggleLoop: () =>
      set((state) => {
        state.loopEnabled = !state.loopEnabled;
      }),

    stepFrame: (deltaFrames) => {
      const state = get();
      const active = state.items.find(
        (item) => item.id === state.activeMediaId,
      );
      if (!active) {
        return 0;
      }
      const target = computeFrameStepTime(
        state.currentTime,
        active.durationSec,
        active.fps,
        deltaFrames,
      );
      set((draft) => {
        draft.isPlaying = false;
        draft.currentTime = target;
      });
      return target;
    },

    clearError: () =>
      set((state) => {
        state.error = null;
        state.failures = [];
      }),
  })),
);
