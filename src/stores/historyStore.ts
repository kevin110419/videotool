import { create } from "zustand";
import type { TimelineClip } from "../types/media";
import type { SubtitleSegment } from "../types/subtitle";
import { useMediaStore } from "./mediaStore";
import { useSubtitleStore } from "./subtitleStore";
import { relinkClips, useTimelineStore } from "./timelineStore";

/** PRESET-07 확정 값 */
export const MAX_UNDO_STEPS = 100;
/** 같은 자막을 이 간격 안에 이어서 입력하면 한 단계로 묶는다. */
const TYPING_MERGE_MS = 1000;

interface EditSnapshot {
  clips: TimelineClip[];
  segments: SubtitleSegment[];
  sourcePath: string | null;
  translationLanguage: string | null;
}

interface HistoryStoreState {
  past: EditSnapshot[];
  future: EditSnapshot[];
  undo: () => void;
  redo: () => void;
  clear: () => void;
}

let restoring = false;
let lastSegmentId: string | null = null;
let lastRecordedAt = 0;

function takeSnapshot(): EditSnapshot {
  const { clips } = useTimelineStore.getState();
  const { segments, sourcePath, translationLanguage } =
    useSubtitleStore.getState();
  return { clips, segments, sourcePath, translationLanguage };
}

function restore(snapshot: EditSnapshot): void {
  const clips = relinkClips(snapshot.clips, useMediaStore.getState().items);
  restoring = true;
  try {
    useTimelineStore.setState((state) => {
      state.clips = clips;
      if (!clips.some((clip) => clip.id === state.selectedClipId)) {
        state.selectedClipId = clips[0]?.id ?? null;
      }
      state.exportError = null;
    });
    useSubtitleStore.setState((state) => {
      const { segments } = snapshot;
      state.segments = segments;
      state.sourcePath = snapshot.sourcePath;
      state.translationLanguage = snapshot.translationLanguage;
      if (!segments.some((seg) => seg.id === state.selectedSegmentId)) {
        state.selectedSegmentId = segments[0]?.id ?? null;
      }
      state.lastExportResult = null;
      state.error = null;
    });
  } finally {
    restoring = false;
    lastSegmentId = null;
  }
}

export const useHistoryStore = create<HistoryStoreState>()((set, get) => ({
  past: [],
  future: [],

  undo: () => {
    const { past, future } = get();
    const previous = past.at(-1);
    if (previous) {
      set({ past: past.slice(0, -1), future: [...future, takeSnapshot()] });
      restore(previous);
    }
  },

  redo: () => {
    const { past, future } = get();
    const next = future.at(-1);
    if (next) {
      set({ past: [...past, takeSnapshot()], future: future.slice(0, -1) });
      restore(next);
    }
  },

  clear: () => {
    lastSegmentId = null;
    set({ past: [], future: [] });
  },
}));

function record(previous: EditSnapshot, segmentId: string | null): void {
  const now = Date.now();
  const continuesTyping =
    segmentId !== null &&
    segmentId === lastSegmentId &&
    now - lastRecordedAt < TYPING_MERGE_MS;
  lastSegmentId = segmentId;
  lastRecordedAt = now;
  if (!continuesTyping) {
    useHistoryStore.setState((state) => ({
      past: [...state.past, previous].slice(-MAX_UNDO_STEPS),
      future: [],
    }));
  }
}

/** 원본 파일 연결(mediaId)만 바뀐 경우는 편집으로 보지 않는다. */
function sameCuts(a: TimelineClip[], b: TimelineClip[]): boolean {
  return (
    a.length === b.length &&
    a.every(
      (clip, i) =>
        clip.id === b[i].id &&
        clip.sourceStartSec === b[i].sourceStartSec &&
        clip.sourceEndSec === b[i].sourceEndSec,
    )
  );
}

useTimelineStore.subscribe((state, prev) => {
  if (
    !restoring &&
    state.clips !== prev.clips &&
    !sameCuts(state.clips, prev.clips)
  ) {
    record({ ...takeSnapshot(), clips: prev.clips }, null);
  }
});

useSubtitleStore.subscribe((state, prev) => {
  if (
    restoring ||
    state.segments === prev.segments ||
    state.segments.length + prev.segments.length === 0
  ) {
    return;
  }
  const changed = state.segments.filter((seg, i) => seg !== prev.segments[i]);
  const isSingleEdit =
    changed.length === 1 && state.segments.length === prev.segments.length;
  record(
    {
      ...takeSnapshot(),
      segments: prev.segments,
      sourcePath: prev.sourcePath,
      translationLanguage: prev.translationLanguage,
    },
    isSingleEdit ? changed[0].id : null,
  );
});
