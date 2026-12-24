import { create } from "zustand";
import { isTauriRuntime } from "../services/ipc";
import {
  closeWindow,
  deleteAutosave,
  discardAutosave,
  listAutosaves,
  openProjectFile,
  pickProjectOpenFile,
  pickProjectSaveFile,
  recoverAutosave,
  saveProjectFile,
  writeAutosave,
} from "../services/project";
import { extractFileName } from "../services/subtitle";
import type {
  LoadedProject,
  ProjectFile,
  RecoverableAutosave,
} from "../types/project";
import type { SubtitleSegment } from "../types/subtitle";
import { splitFileNameExtension } from "../utils/timecode";
import { useHistoryStore } from "./historyStore";
import { useJobStore } from "./jobStore";
import { useMediaStore } from "./mediaStore";
import { useSttStore } from "./sttStore";
import { useSubtitleStore } from "./subtitleStore";
import { useTimelineStore } from "./timelineStore";
import { useTranslateStore } from "./translateStore";

const PROJECT_FORMAT_VERSION = 1;

const EMPTY_PROJECT: LoadedProject = {
  project: { videotoolProject: PROJECT_FORMAT_VERSION, media: [], cuts: [] },
  projectPath: null,
  missingFiles: [],
};

export interface ProjectNotice {
  kind: "info" | "error";
  text: string;
  files?: string[];
}

export interface ProjectStoreState {
  projectPath: string | null;
  busy: boolean;
  notice: ProjectNotice | null;
  /** 저장하지 않은 변경을 확인받은 뒤 실행할 동작 */
  pendingAction: (() => Promise<unknown>) | null;
  recoverable: RecoverableAutosave[];
  /** 마지막으로 저장하거나 연 내용. 현재 내용과 다르면 저장하지 않은 변경이 있다. */
  savedContent: string;
  autosavedContent: string | null;
  saveProject: (saveAs?: boolean) => Promise<boolean>;
  newProject: () => Promise<void>;
  openProject: () => Promise<void>;
  /** 저장하지 않은 변경이 있으면 확인을 요청하고 false를 반환한다. */
  prepareClose: () => Promise<boolean>;
  resolvePending: (choice: "save" | "discard" | "cancel") => Promise<void>;
  autosave: () => Promise<void>;
  loadRecoverable: () => Promise<void>;
  recover: (id: string) => Promise<void>;
  deleteRecoverable: (id: string) => Promise<void>;
  dismissRecoverable: () => void;
  clearNotice: () => void;
}

export function buildProject(): ProjectFile {
  const { clips } = useTimelineStore.getState();
  const { segments, sourcePath, translated } = useSubtitleStore.getState();
  const { lastInput } = useTranslateStore.getState();
  // 편집기는 번역 후 번역문만 보관하므로, 원문은 번역에 사용한 입력에서 가져온다.
  const originals = new Map(
    translated && lastInput?.sourcePath === sourcePath
      ? lastInput.segments.map((seg) => [seg.id, seg.text])
      : [],
  );

  return {
    videotoolProject: PROJECT_FORMAT_VERSION,
    media: useMediaStore
      .getState()
      .items.map((item) => item.path)
      .sort(),
    cuts: clips.map((clip) => ({
      file: clip.mediaPath,
      startSec: clip.sourceStartSec,
      endSec: clip.sourceEndSec,
    })),
    subtitles:
      segments.length > 0
        ? {
            sourcePath: sourcePath ?? undefined,
            segments: segments.map(({ id, startMs, endMs, text }) =>
              translated
                ? {
                    startMs,
                    endMs,
                    original: originals.get(id),
                    translation: text,
                  }
                : { startMs, endMs, original: text },
            ),
          }
        : undefined,
  };
}

/** 저장 여부를 비교할 내용. 미디어 목록은 불러오기가 늦게 끝날 수 있어 제외한다. */
function contentOf({ cuts, subtitles }: ProjectFile): string {
  return JSON.stringify({ cuts, subtitles });
}

const EMPTY_CONTENT = contentOf(EMPTY_PROJECT.project);

function suggestProjectPath(): string {
  const source =
    useTimelineStore.getState().clips[0]?.mediaPath ??
    useMediaStore.getState().items[0]?.path ??
    useSubtitleStore.getState().sourcePath;
  if (!source) {
    return "project.json";
  }
  const fileName = extractFileName(source);
  const folder = source.slice(0, source.length - fileName.length);
  return `${folder}${splitFileNameExtension(fileName).stem}_project.json`;
}

function restoreSubtitles(subtitles: ProjectFile["subtitles"]): void {
  useSttStore.getState().reset();
  useTranslateStore.getState().reset();

  const saved = subtitles?.segments ?? [];
  const sourcePath = subtitles?.sourcePath ?? null;
  const translated = saved.some((seg) => seg.translation !== undefined);
  const toSegments = (
    pickText: (seg: (typeof saved)[number]) => string | undefined,
  ): SubtitleSegment[] =>
    saved.map((seg, i) => ({
      id: `sub-${i + 1}`,
      startMs: seg.startMs,
      endMs: seg.endMs,
      text: pickText(seg) ?? "",
    }));

  useSubtitleStore
    .getState()
    .setSegments(
      toSegments((seg) => seg.translation ?? seg.original),
      sourcePath,
      translated,
    );
  if (saved.length > 0) {
    // 복원한 자막은 번역 탭에서 편집기의 자막으로 바로 번역할 수 있게 한다.
    useTranslateStore.setState({
      inputSource: "stt_subtitles",
      lastInput:
        translated && saved.every((seg) => seg.original !== undefined)
          ? { sourcePath, segments: toSegments((seg) => seg.original) }
          : null,
    });
  }
}

/** 현재 작업을 프로젝트의 내용으로 바꾼다. 원본 파일은 경로로 다시 연결한다. */
async function applyProject({
  project,
  missingFiles,
}: LoadedProject): Promise<void> {
  const media = useMediaStore.getState();
  const files = [
    ...new Set([...project.cuts.map((cut) => cut.file), ...project.media]),
  ];
  for (const item of media.items) {
    if (!files.includes(item.path)) {
      await media.removeMedia(item.id);
    }
  }
  useMediaStore.setState({
    currentTime: 0,
    isPlaying: false,
    pendingLoadPaths: [],
  });
  useTimelineStore.getState().loadCuts(project.cuts);
  restoreSubtitles(project.subtitles);
  useHistoryStore.getState().clear();

  await media.loadPaths(
    files.filter((file) => !missingFiles.includes(file)),
    false,
  );
}

function errorText(err: unknown, fallback: string): string {
  return err instanceof Error ? err.message : fallback;
}

export const useProjectStore = create<ProjectStoreState>()((set, get) => {
  const hasUnsavedChanges = () =>
    contentOf(buildProject()) !== get().savedContent;

  const replaceProject = async (
    load: () => Promise<LoadedProject | null>,
    recovered = false,
  ): Promise<boolean> => {
    set({ busy: true, notice: null });
    try {
      const loaded = await load();
      if (!loaded) {
        return false;
      }
      await applyProject(loaded);
      const content = contentOf(buildProject());
      const missing = loaded.missingFiles;
      set({
        projectPath: loaded.projectPath,
        savedContent: recovered ? "" : content,
        autosavedContent: recovered ? content : null,
        notice:
          missing.length > 0
            ? {
                kind: "error",
                text: `원본 파일 ${missing.length}개를 찾을 수 없어 나머지 내용만 복원했습니다. 해당 컷은 목록에 남아 있으며, 파일을 원래 위치나 프로젝트 파일과 같은 폴더에 두고 프로젝트를 다시 열면 연결됩니다.`,
                files: missing,
              }
            : null,
      });
      if (!recovered) {
        await discardAutosave();
      }
      return true;
    } catch (err) {
      set({
        notice: {
          kind: "error",
          text: errorText(err, "프로젝트를 열지 못했습니다."),
        },
      });
      return false;
    } finally {
      set({ busy: false });
    }
  };

  const confirmThen = async (action: () => Promise<unknown>) => {
    if (!isTauriRuntime() || get().busy) {
      return;
    }
    if (useJobStore.getState().job?.status === "running") {
      set({
        notice: {
          kind: "error",
          text: "실행 중인 작업이 끝나거나 취소된 뒤에 프로젝트를 바꿀 수 있습니다.",
        },
      });
      return;
    }
    if (hasUnsavedChanges()) {
      set({ pendingAction: action });
      return;
    }
    await action();
  };

  return {
    projectPath: null,
    busy: false,
    notice: null,
    pendingAction: null,
    recoverable: [],
    savedContent: EMPTY_CONTENT,
    autosavedContent: null,

    saveProject: async (saveAs = false) => {
      if (!isTauriRuntime() || get().busy) {
        return false;
      }
      set({ busy: true, notice: null });
      try {
        const current = get().projectPath;
        const path =
          current && !saveAs
            ? current
            : await pickProjectSaveFile(current ?? suggestProjectPath());
        if (!path) {
          return false;
        }
        const project = buildProject();
        const savedPath = await saveProjectFile(path, project);
        set({
          projectPath: savedPath,
          savedContent: contentOf(project),
          autosavedContent: null,
          notice: {
            kind: "info",
            text: "프로젝트를 저장했습니다.",
            files: [savedPath],
          },
        });
        return true;
      } catch (err) {
        set({
          notice: {
            kind: "error",
            text: errorText(err, "프로젝트를 저장하지 못했습니다."),
          },
        });
        return false;
      } finally {
        set({ busy: false });
      }
    },

    newProject: () =>
      confirmThen(() => replaceProject(async () => EMPTY_PROJECT)),

    openProject: () =>
      confirmThen(() =>
        replaceProject(async () => {
          const path = await pickProjectOpenFile();
          return path ? openProjectFile(path) : null;
        }),
      ),

    prepareClose: async () => {
      if (hasUnsavedChanges()) {
        set({
          pendingAction: async () => {
            // 삭제하지 못해도 종료한다. 남은 파일은 다음 실행 때 복구 목록에 표시된다.
            await discardAutosave().catch(() => {});
            await closeWindow();
          },
        });
        return false;
      }
      await discardAutosave().catch(() => {});
      return true;
    },

    resolvePending: async (choice) => {
      const action = get().pendingAction;
      set({ pendingAction: null });
      if (
        !action ||
        choice === "cancel" ||
        (choice === "save" && !(await get().saveProject()))
      ) {
        return;
      }
      await action();
    },

    autosave: async () => {
      if (!isTauriRuntime() || get().busy) {
        return;
      }
      const project = buildProject();
      const content = contentOf(project);
      if (content === get().savedContent || content === get().autosavedContent) {
        return;
      }
      try {
        await writeAutosave(project, get().projectPath);
        set({ autosavedContent: content });
      } catch (err) {
        set({
          notice: {
            kind: "error",
            text: `자동 저장에 실패했습니다. 직접 저장해 주세요. ${errorText(err, "")}`,
          },
        });
      }
    },

    loadRecoverable: async () => {
      if (!isTauriRuntime()) {
        return;
      }
      try {
        const found = await listAutosaves();
        if (Array.isArray(found)) {
          set({ recoverable: found });
        }
      } catch {
        // 목록을 읽지 못해도 자동 저장 파일은 남아 있으므로 다음 실행 때 다시 확인한다.
      }
    },

    recover: async (id) => {
      const { recoverable } = get();
      set({ recoverable: [] });
      if (!(await replaceProject(() => recoverAutosave(id), true))) {
        set({ recoverable });
      }
    },

    deleteRecoverable: async (id) => {
      try {
        await deleteAutosave(id);
      } catch (err) {
        set({
          notice: {
            kind: "error",
            text: errorText(err, "자동 저장 파일을 삭제하지 못했습니다."),
          },
        });
      }
      set({ recoverable: get().recoverable.filter((item) => item.id !== id) });
    },

    dismissRecoverable: () => set({ recoverable: [] }),

    clearNotice: () => set({ notice: null }),
  };
});
