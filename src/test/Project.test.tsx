import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import fixture from "../../src-tauri/tests/fixtures/project.json";
import App from "../App";
import { ProjectDialogs } from "../components/ProjectDialogs";
import { UpdatePanel } from "../components/UpdatePanel";
import { useAppStore } from "../stores/appStore";
import { MAX_UNDO_STEPS, useHistoryStore } from "../stores/historyStore";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { buildProject, useProjectStore } from "../stores/projectStore";
import { useSttStore } from "../stores/sttStore";
import { useSubtitleStore } from "../stores/subtitleStore";
import { useTimelineStore } from "../stores/timelineStore";
import { useTranslateStore } from "../stores/translateStore";
import { useUpdateStore } from "../stores/updateStore";
import type { AppBootstrap } from "../types/ipc";
import type { JobSnapshot } from "../types/jobs";
import type { MediaMetadata } from "../types/media";
import type { SttRunResult } from "../types/stt";
import type { TranslateRunResult } from "../types/translate";

type Handler = (args: Record<string, unknown>) => unknown;

const handlers: Record<string, Handler> = {};
const invokeMock = vi.fn(
  async (command: string, args: Record<string, unknown> = {}) => {
    try {
      return { ok: true, data: (await handlers[command]?.(args)) ?? null };
    } catch (err) {
      return {
        ok: false,
        error: { code: "FAILED", message: (err as Error).message },
      };
    }
  },
);
const openDialogMock = vi.fn();
const saveDialogMock = vi.fn();
const destroyMock = vi.fn(async () => {});
let requestClose: () => Promise<void>;

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (command: string, args?: Record<string, unknown>) =>
    invokeMock(command, args),
  convertFileSrc: (key: string) => `http://media.localhost/${key}`,
  Channel: class MockChannel<T> {
    onmessage: ((message: T) => void) | null = null;
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({ onDragDropEvent: async () => () => {} }),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    destroy: destroyMock,
    onCloseRequested: async (
      handler: (event: { preventDefault: () => void }) => Promise<void>,
    ) => {
      requestClose = async () => {
        let prevented = false;
        await handler({
          preventDefault: () => {
            prevented = true;
          },
        });
        if (!prevented) {
          await destroyMock();
        }
      };
      return () => {};
    },
  }),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => openDialogMock(...args),
  save: (...args: unknown[]) => saveDialogMock(...args),
}));

const INTRO = "C:\\videos\\intro.mp4";
const MAIN = "C:\\videos\\main.mkv";
const PROJECT_PATH = "C:\\videos\\main_project.json";

let nextMediaId = 1;
let registry = new Map<string, MediaMetadata>();

function loadMedia(path: string): MediaMetadata {
  const existing = registry.get(path);
  if (existing) {
    return existing;
  }
  // 앱을 다시 실행했을 때처럼 등록할 때마다 새 ID를 발급한다.
  const id = `media-${nextMediaId++}`;
  const media: MediaMetadata = {
    id,
    path,
    fileName: path.split("\\").at(-1)!,
    fileSizeBytes: 1,
    containerFormat: "mp4",
    durationSec: 60,
    width: 1920,
    height: 1080,
    fps: 30,
    fpsRational: "30/1",
    videoCodec: "h264",
    hasAudio: false,
    audioStreams: [],
    keyframeTimestampsSec: [0, 2],
    keyframesLoaded: true,
    playbackStrategy: "direct",
    proxyPlan: "none",
    streamKey: id,
  };
  registry.set(path, media);
  return media;
}

const cutRanges = () =>
  useTimelineStore
    .getState()
    .clips.map((clip) => [clip.fileName, clip.sourceStartSec, clip.sourceEndSec]);
const texts = () => useSubtitleStore.getState().segments.map((seg) => seg.text);
const translations = () =>
  useSubtitleStore.getState().segments.map((seg) => seg.translation);
const undo = () => act(() => useHistoryStore.getState().undo());
const redo = () => act(() => useHistoryStore.getState().redo());
const segment = (id: string, startMs: number, text: string) => ({
  id,
  startMs,
  endMs: startMs + 1_000,
  text,
});
const callsOf = (command: string) =>
  invokeMock.mock.calls.filter(([name]) => name === command);

beforeEach(async () => {
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
  registry = new Map();
  for (const name of Object.keys(handlers)) {
    delete handlers[name];
  }
  handlers.list_media_items = () => [...registry.values()];
  handlers.list_autosaves = () => [];
  handlers.check_ffmpeg_status = () => ({ available: true });
  handlers.load_media_files = ({ paths }) => ({
    loaded: (paths as string[]).map(loadMedia),
    failures: [],
  });
  handlers.remove_media_item = ({ mediaId }) => {
    for (const [path, media] of registry) {
      if (media.id === mediaId) {
        registry.delete(path);
      }
    }
    return true;
  };
  handlers.save_project = ({ path }) => path;
  openDialogMock.mockReset();
  saveDialogMock.mockReset();
  destroyMock.mockClear();

  useAppStore.setState({ activeWorkspace: "edit", bootstrap: null, error: null });
  useJobStore.setState({ job: null, error: null });
  useSttStore.getState().reset();
  useTranslateStore.getState().reset();
  useSubtitleStore.getState().reset();
  useTimelineStore.getState().reset();
  useMediaStore.setState({
    ...useMediaStore.getInitialState(),
    ffmpegAvailable: true,
  });
  useProjectStore.setState(useProjectStore.getInitialState(), true);
  useUpdateStore.setState(useUpdateStore.getInitialState(), true);
  await useMediaStore.getState().loadPaths([INTRO, MAIN]);
  useHistoryStore.getState().clear();
  invokeMock.mockClear();
});

afterEach(() => {
  vi.useRealTimers();
  delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
});

/** fixture와 같은 작업 상태를 편집 동작으로 만든다. */
function makeFixtureEdits() {
  const timeline = useTimelineStore.getState();
  const [intro, main] = useMediaStore.getState().items;
  const [introClip, mainClip] = timeline.clips;
  timeline.deleteClip(introClip.id);
  timeline.deleteClip(mainClip.id);
  timeline.addClipFromMedia(main, { startSec: 7.1000000000000005, endSec: 30.25 });
  timeline.addClipFromMedia(intro, { startSec: 0, endSec: 12.5 });
  timeline.addClipFromMedia(main, { startSec: 0, endSec: 7.1000000000000005 });

  useSubtitleStore.getState().setSegments(
    [
      {
        id: "stt-1",
        startMs: 1_000,
        endMs: 2_500,
        text: 'Hello\n"world"',
        translation: "안녕\n세계",
      },
      { id: "stt-2", startMs: 3_000, endMs: 4_001, text: "Bye", translation: "" },
    ],
    MAIN,
    "ko",
  );
}

describe("undo and redo", () => {
  it("reverts split, delete, reorder and added cuts one step at a time", () => {
    const timeline = useTimelineStore.getState();
    const states = [cutRanges()];
    const step = (edit: () => void) => {
      act(edit);
      states.push(cutRanges());
    };
    const [introClip, mainClip] = timeline.clips;
    step(() => timeline.splitClipAt(introClip.id, 20));
    step(() => timeline.deleteClip(introClip.id));
    step(() => timeline.reorderClip(1, 0));
    step(() =>
      timeline.addClipFromMedia(useMediaStore.getState().items[0], {
        startSec: 1,
        endSec: 2,
      }),
    );
    step(() => timeline.deleteClip(mainClip.id));
    expect(new Set(states.map((state) => JSON.stringify(state))).size).toBe(6);

    for (const expected of states.slice(0, -1).reverse()) {
      undo();
      expect(cutRanges()).toEqual(expected);
    }
    undo();
    expect(cutRanges()).toEqual(states[0]);
    for (const expected of states.slice(1)) {
      redo();
      expect(cutRanges()).toEqual(expected);
    }

    // 되돌린 뒤 새로 편집하면 다시 실행할 단계가 없어진다.
    undo();
    act(() => timeline.deleteClip(mainClip.id));
    expect(useHistoryStore.getState().future).toHaveLength(0);
  });

  it("reverts subtitles replaced by STT and translation together with their source", () => {
    const original = [segment("a", 0, "직접 불러온 자막")];
    act(() =>
      useSubtitleStore.getState().setSegments(original, "C:\\subs\\a.srt"),
    );
    act(() =>
      useSttStore.getState().handleSttCompleted({
        mediaPath: MAIN,
        segments: [segment("stt-1", 0, "Hello"), segment("stt-2", 2_000, "Bye")],
      } as unknown as SttRunResult),
    );
    act(() =>
      useTranslateStore.getState().handleTranslateCompleted({
        sourcePath: MAIN,
        targetLanguage: "ko",
        segments: [segment("stt-1", 0, "안녕"), segment("stt-2", 2_000, "잘 가")],
      } as unknown as TranslateRunResult),
    );
    expect(texts()).toEqual(["Hello", "Bye"]);
    expect(translations()).toEqual(["안녕", "잘 가"]);

    undo();
    expect(texts()).toEqual(["Hello", "Bye"]);
    expect(translations()).toEqual([undefined, undefined]);
    expect(useSubtitleStore.getState()).toMatchObject({
      translationLanguage: null,
      sourcePath: MAIN,
    });
    undo();
    expect(texts()).toEqual(["직접 불러온 자막"]);
    expect(useSubtitleStore.getState().sourcePath).toBe("C:\\subs\\a.srt");
    redo();
    redo();
    expect(translations()).toEqual(["안녕", "잘 가"]);
    expect(useSubtitleStore.getState().translationLanguage).toBe("ko");
  });

  it("groups continuous typing per subtitle and keeps cut and subtitle edits in one order", () => {
    vi.useFakeTimers();
    const subtitles = useSubtitleStore.getState();
    subtitles.setSegments([segment("a", 0, ""), segment("b", 2_000, "")]);
    for (const text of ["안", "안녕"]) {
      vi.advanceTimersByTime(300);
      subtitles.updateSegmentText("a", text);
    }
    subtitles.updateSegmentText("b", "둘째");
    vi.advanceTimersByTime(5_000);
    subtitles.updateSegmentText("b", "둘째 자막");
    useTimelineStore
      .getState()
      .deleteClip(useTimelineStore.getState().clips[0].id);
    subtitles.updateSegmentTime("b", 2_500, 3_000);

    undo();
    expect(useSubtitleStore.getState().segments[1].startMs).toBe(2_000);
    expect(cutRanges()).toHaveLength(1);
    undo();
    expect(cutRanges()).toHaveLength(2);
    undo();
    expect(texts()).toEqual(["안녕", "둘째"]);
    undo();
    expect(texts()).toEqual(["안녕", ""]);
    undo();
    expect(texts()).toEqual(["", ""]);
  });

  it("keeps at most 100 steps", () => {
    const { items } = useMediaStore.getState();
    for (let i = 0; i < MAX_UNDO_STEPS + 5; i += 1) {
      useTimelineStore.getState().addClipFromMedia(items[0]);
    }
    expect(MAX_UNDO_STEPS).toBe(100);
    expect(useHistoryStore.getState().past).toHaveLength(100);
    for (let i = 0; i < 200; i += 1) {
      undo();
    }
    expect(cutRanges()).toHaveLength(2 + 5);
  });

  it("reconnects cuts of a removed file when the file is loaded again", async () => {
    const [intro] = useMediaStore.getState().items;
    await useMediaStore.getState().removeMedia(intro.id);
    undo();
    expect(useTimelineStore.getState().clips[0]).toMatchObject({
      fileName: "intro.mp4",
      mediaId: "",
    });
    await useTimelineStore.getState().requestExport("merge");
    expect(useTimelineStore.getState().exportError).toContain("원본 파일이 없는 컷");

    await useMediaStore.getState().loadPaths([INTRO]);
    const { clips } = useTimelineStore.getState();
    expect(clips).toHaveLength(2);
    expect(clips[0].mediaId).toBe(registry.get(INTRO)!.id);
  });

  it("handles shortcuts in the subtitle editor but not in one-line inputs or dialogs", async () => {
    act(() =>
      useSubtitleStore.getState().setSegments([segment("a", 0, "처음")]),
    );
    useHistoryStore.getState().clear();
    render(<App />);
    const textarea = screen.getByRole("textbox", { name: "자막 #1 텍스트" });
    fireEvent.change(textarea, { target: { value: "수정" } });

    fireEvent.keyDown(screen.getByRole("textbox", { name: /이동할 시간/ }), {
      code: "KeyZ",
      ctrlKey: true,
    });
    expect(texts()).toEqual(["수정"]);
    fireEvent.keyDown(textarea, { code: "KeyZ", ctrlKey: true });
    expect(textarea).toHaveValue("처음");
    fireEvent.keyDown(document.body, {
      code: "KeyZ",
      ctrlKey: true,
      shiftKey: true,
    });
    expect(textarea).toHaveValue("수정");

    act(() => useProjectStore.setState({ pendingAction: async () => {} }));
    fireEvent.keyDown(document.body, { code: "KeyZ", ctrlKey: true });
    fireEvent.keyDown(document.body, { key: "Delete" });
    expect(texts()).toEqual(["수정"]);
    expect(cutRanges()).toHaveLength(2);
  });
});

describe("project files", () => {
  it("restores cuts, order, subtitles and timecodes exactly as saved", async () => {
    makeFixtureEdits();
    // Rust 쪽 테스트와 같은 파일을 사용해 저장 형식이 같은지 확인한다.
    expect(JSON.parse(JSON.stringify(buildProject()))).toEqual(fixture);

    let file = "";
    handlers.save_project = ({ path, project }) => {
      file = JSON.stringify(project);
      return path;
    };
    saveDialogMock.mockResolvedValue(PROJECT_PATH);
    expect(await useProjectStore.getState().saveProject()).toBe(true);
    expect(saveDialogMock.mock.calls[0][0]).toMatchObject({
      defaultPath: PROJECT_PATH,
    });

    // 새로 실행한 앱처럼 모두 비우고 연다.
    await useProjectStore.getState().newProject();
    expect(useMediaStore.getState().items).toHaveLength(0);
    expect(cutRanges()).toHaveLength(0);
    expect(texts()).toHaveLength(0);
    expect(useProjectStore.getState().projectPath).toBeNull();

    openDialogMock.mockResolvedValue(PROJECT_PATH);
    handlers.open_project = ({ path }) => ({
      project: JSON.parse(file),
      projectPath: path,
      missingFiles: [],
    });
    await useProjectStore.getState().openProject();

    expect(JSON.parse(JSON.stringify(buildProject()))).toEqual(fixture);
    expect(useProjectStore.getState()).toMatchObject({
      projectPath: PROJECT_PATH,
      notice: null,
    });
    expect(useHistoryStore.getState().past).toHaveLength(0);
    for (const clip of useTimelineStore.getState().clips) {
      expect(clip.mediaId).toBe(registry.get(clip.mediaPath)!.id);
    }
    expect(texts()).toEqual(['Hello\n"world"', "Bye"]);
    expect(translations()).toEqual(["안녕\n세계", ""]);

    // 바뀐 내용이 없으므로 다음 저장은 대화상자 없이 같은 파일에 한다.
    saveDialogMock.mockClear();
    await useProjectStore.getState().saveProject();
    expect(saveDialogMock).not.toHaveBeenCalled();
    await useProjectStore.getState().saveProject(true);
    expect(saveDialogMock).toHaveBeenCalledTimes(1);
  });

  it("opens subtitles saved by an earlier version without the original or language", async () => {
    openDialogMock.mockResolvedValue(PROJECT_PATH);
    handlers.open_project = ({ path }) => ({
      project: {
        videotoolProject: 1,
        media: [],
        cuts: [],
        subtitles: {
          segments: [{ startMs: 0, endMs: 900, translation: "안녕" }],
        },
      },
      projectPath: path,
      missingFiles: [],
    });
    await useProjectStore.getState().openProject();
    await useProjectStore.getState().resolvePending("discard");

    expect(texts()).toEqual([""]);
    expect(translations()).toEqual(["안녕"]);
    expect(await useProjectStore.getState().prepareClose()).toBe(true);
  });

  it("does not add a cut for media that was saved without one", async () => {
    openDialogMock.mockResolvedValue(PROJECT_PATH);
    handlers.open_project = () => ({
      project: { videotoolProject: 1, media: [INTRO, MAIN], cuts: [] },
      projectPath: PROJECT_PATH,
      missingFiles: [],
    });
    useProjectStore.setState({
      savedContent: JSON.stringify(
        (({ cuts, subtitles }) => ({ cuts, subtitles }))(buildProject()),
      ),
    });
    await useProjectStore.getState().openProject();
    expect(useMediaStore.getState().items).toHaveLength(2);
    expect(cutRanges()).toHaveLength(0);
  });

  it("reports missing files, restores the rest and keeps the missing cuts when saving", async () => {
    render(<App />);
    openDialogMock.mockResolvedValue(PROJECT_PATH);
    handlers.open_project = () => ({
      project: fixture,
      projectPath: PROJECT_PATH,
      missingFiles: [INTRO],
    });
    await act(() => useProjectStore.getState().openProject());
    await act(() => useProjectStore.getState().resolvePending("discard"));

    const alert = screen
      .getByText(/원본 파일 1개를 찾을 수 없어/)
      .closest<HTMLElement>("[role=alert]")!;
    expect(within(alert).getByText(INTRO)).toBeInTheDocument();
    expect(callsOf("load_media_files").at(-1)?.[1]).toEqual({ paths: [MAIN] });
    expect(screen.getByTestId("timeline-clip-1")).toHaveTextContent(
      "원본 파일 없음",
    );
    expect(screen.getByTestId("timeline-clip-0")).not.toHaveTextContent(
      "원본 파일 없음",
    );
    expect(translations()).toEqual(["안녕\n세계", ""]);
    expect(buildProject().cuts).toEqual(fixture.cuts);
  });

  it("keeps the current work when a project cannot be opened", async () => {
    makeFixtureEdits();
    openDialogMock.mockResolvedValue("C:\\videos\\package.json");
    handlers.open_project = () => {
      throw new Error("videotool 프로젝트 파일이 아닙니다.");
    };
    await useProjectStore.getState().openProject();
    await useProjectStore.getState().resolvePending("discard");
    expect(useProjectStore.getState().notice?.text).toContain("아닙니다");
    expect(JSON.parse(JSON.stringify(buildProject()))).toEqual(fixture);
    expect(callsOf("discard_autosave")).toHaveLength(0);
  });

  it("does not replace the project while a job is running", async () => {
    useJobStore.setState({
      job: { status: "running" } as ReturnType<typeof useJobStore.getState>["job"],
    });
    await useProjectStore.getState().newProject();
    expect(useProjectStore.getState().notice?.kind).toBe("error");
    expect(cutRanges()).toHaveLength(2);
  });
});

describe("autosave, recovery and close confirmation", () => {
  it("autosaves every minute only when something changed", async () => {
    vi.useFakeTimers();
    const tick = () => act(() => vi.advanceTimersByTimeAsync(60_000));
    useProjectStore.setState({ projectPath: PROJECT_PATH });
    render(<App />);

    await tick();
    expect(callsOf("write_autosave")).toHaveLength(1);
    expect(callsOf("write_autosave")[0][1]).toMatchObject({
      projectPath: PROJECT_PATH,
      project: { cuts: [{ file: INTRO }, { file: MAIN }] },
    });
    await tick();
    expect(callsOf("write_autosave")).toHaveLength(1);

    act(() => useTimelineStore.getState().reorderClip(0, 1));
    await tick();
    expect(callsOf("write_autosave")).toHaveLength(2);

    await act(() => useProjectStore.getState().saveProject());
    await tick();
    expect(callsOf("write_autosave")).toHaveLength(2);
  });

  it("offers leftover autosaves at startup and keeps them unsaved after recovery", async () => {
    const user = userEvent.setup();
    handlers.list_autosaves = () => [
      { id: "crashed", projectPath: PROJECT_PATH, savedAtMs: 1_700_000_000_000 },
    ];
    let failing = true;
    handlers.recover_autosave = ({ id }) => {
      expect(id).toBe("crashed");
      if (failing) {
        throw new Error("읽을 수 없습니다.");
      }
      return { project: fixture, projectPath: PROJECT_PATH, missingFiles: [] };
    };
    render(<App />);
    expect(await screen.findByText("자동 저장된 작업 복구")).toBeInTheDocument();

    // 복구에 실패하면 다시 시도할 수 있다.
    await user.click(screen.getByRole("button", { name: "복구", hidden: true }));
    expect(await screen.findByText("읽을 수 없습니다.")).toBeInTheDocument();
    failing = false;
    await user.click(screen.getByRole("button", { name: "복구", hidden: true }));
    await waitFor(() => expect(cutRanges()).toHaveLength(3));
    expect(screen.queryByText("자동 저장된 작업 복구")).not.toBeInTheDocument();
    expect(useProjectStore.getState().projectPath).toBe(PROJECT_PATH);
    expect(callsOf("discard_autosave")).toHaveLength(0);

    // 아직 프로젝트 파일에 저장하지 않았으므로 종료 전에 확인한다.
    await act(() => requestClose());
    expect(destroyMock).not.toHaveBeenCalled();
    expect(
      screen.getByText("저장하지 않은 변경이 있습니다"),
    ).toBeInTheDocument();
  });

  it("asks before closing with unsaved changes and closes directly otherwise", async () => {
    const user = userEvent.setup();
    render(<App />);
    const click = (name: string) =>
      user.click(screen.getByRole("button", { name, hidden: true }));

    await act(() => requestClose());
    await click("취소");
    expect(destroyMock).not.toHaveBeenCalled();

    // 저장 대화상자를 취소하면 종료하지 않는다.
    saveDialogMock.mockResolvedValue(null);
    await act(() => requestClose());
    await click("저장 후 계속");
    expect(destroyMock).not.toHaveBeenCalled();

    saveDialogMock.mockResolvedValue(PROJECT_PATH);
    await act(() => requestClose());
    await click("저장 후 계속");
    await waitFor(() => expect(destroyMock).toHaveBeenCalledTimes(1));
    expect(callsOf("save_project")).toHaveLength(1);

    // 저장한 뒤에는 묻지 않는다. 바꿨다가 되돌린 경우도 같다.
    act(() => useTimelineStore.getState().reorderClip(0, 1));
    undo();
    await act(() => requestClose());
    expect(destroyMock).toHaveBeenCalledTimes(2);

    act(() => useTimelineStore.getState().reorderClip(0, 1));
    await act(() => requestClose());
    invokeMock.mockClear();
    await click("저장하지 않고 계속");
    await waitFor(() => expect(destroyMock).toHaveBeenCalledTimes(3));
    expect(callsOf("save_project")).toHaveLength(0);
    expect(callsOf("discard_autosave")).toHaveLength(1);
  });
});

describe("playback rate and loop", () => {
  function setup() {
    render(<App />);
    const video = document.querySelector("video")!;
    let paused = true;
    Object.defineProperty(video, "paused", { get: () => paused });
    vi.spyOn(video, "play").mockImplementation(async () => {
      paused = false;
      fireEvent.play(video);
    });
    const playTo = (timeSec: number) => {
      video.currentTime = timeSec;
      fireEvent.timeUpdate(video);
    };
    return { video, playTo };
  }

  it("applies the selected rate and keeps it for the next video", async () => {
    const user = userEvent.setup();
    setup();
    await user.selectOptions(
      screen.getByRole("combobox", { name: "재생 속도" }),
      "4x",
    );
    expect(document.querySelector("video")!.playbackRate).toBe(4);
    act(() =>
      useMediaStore.getState().selectMedia(useMediaStore.getState().items[1].id),
    );
    expect(document.querySelector("video")!.playbackRate).toBe(4);
  });

  it("repeats the In/Out range, then the selected cut, then the whole video", async () => {
    const { video, playTo } = setup();
    const [intro] = useMediaStore.getState().items;
    const timeline = useTimelineStore.getState();
    act(() => {
      timeline.splitClipAt(timeline.clips[0].id, 40);
      timeline.setMarkIn(intro.id, 10);
      timeline.setMarkOut(intro.id, 12);
    });
    await act(() => video.play());

    act(() => playTo(12));
    expect(useMediaStore.getState().currentTime).toBe(12);

    fireEvent.click(screen.getByRole("button", { name: "구간 반복" }));
    act(() => playTo(11));
    expect(useMediaStore.getState().currentTime).toBe(11);
    act(() => playTo(12));
    expect(video.currentTime).toBe(10);
    expect(useMediaStore.getState().currentTime).toBe(10);

    act(() => timeline.clearMarks());
    act(() => playTo(60));
    expect(video.currentTime).toBe(40);

    act(() => timeline.selectClip(null));
    video.currentTime = 60;
    fireEvent.ended(video);
    expect(video.currentTime).toBe(0);
    expect(useMediaStore.getState().isPlaying).toBe(true);
  });
});

describe("app update", () => {
  const useBootstrap = (checkUpdatesOnStartup: boolean) => {
    handlers.get_app_bootstrap = () =>
      ({
        appVersion: "v1.6.0",
        config: { general: { defaultWorkspace: "edit", checkUpdatesOnStartup } },
      }) as AppBootstrap;
  };
  const newVersion = { version: "v1.7.0", notes: "변경 요약", canInstall: true };

  it("announces a new version on startup and stays silent when the check fails", async () => {
    useBootstrap(true);
    handlers.check_app_update = () => newVersion;
    const { unmount } = render(<App />);
    expect(await screen.findByText("새 버전(v1.7.0)이 있습니다.")).toBeVisible();
    unmount();

    useUpdateStore.setState(useUpdateStore.getInitialState(), true);
    handlers.check_app_update = () => {
      throw new Error("offline");
    };
    render(<App />);
    await waitFor(() => expect(callsOf("check_app_update")).toHaveLength(2));
    await waitFor(() =>
      expect(useUpdateStore.getState().status).toBe("idle"),
    );
    expect(useUpdateStore.getState().error).toBeNull();
    expect(screen.queryByText(/새 버전/)).not.toBeInTheDocument();
  });

  it("does not contact the server on startup when the setting is off", async () => {
    useBootstrap(false);
    render(<App />);
    await waitFor(() =>
      expect(useAppStore.getState().bootstrap).not.toBeNull(),
    );
    expect(callsOf("check_app_update")).toHaveLength(0);
  });

  it("asks about unsaved changes before installing the downloaded update", async () => {
    const user = userEvent.setup();
    const job: JobSnapshot = {
      jobId: "update",
      name: "업데이트 다운로드",
      kind: "general",
      status: "running",
      progress: 0,
      stage: "",
    };
    handlers.check_app_update = () => newVersion;
    handlers.start_update_download = ({ onEvent }) => {
      const { onmessage } = onEvent as {
        onmessage: (snapshot: JobSnapshot) => void;
      };
      setTimeout(() => onmessage({ ...job, status: "completed", progress: 100 }));
      return job;
    };
    handlers.install_app_update = () => {
      throw new Error("관리자 권한이 거절되었습니다.");
    };
    useBootstrap(false);
    await useAppStore.getState().loadBootstrap();
    render(
      <>
        <UpdatePanel />
        <ProjectDialogs />
      </>,
    );

    await user.click(screen.getByRole("button", { name: "새 버전 확인" }));
    expect(await screen.findByText("변경 요약")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "업데이트 다운로드" }));
    const install = await screen.findByRole("button", {
      name: "설치하고 다시 시작",
    });

    await user.click(install);
    await user.click(await screen.findByRole("button", { name: "취소" }));
    expect(callsOf("install_app_update")).toHaveLength(0);

    await user.click(install);
    await user.click(
      await screen.findByRole("button", { name: "저장하지 않고 계속" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "관리자 권한이 거절되었습니다.",
    );
    expect(callsOf("install_app_update")).toHaveLength(1);
    expect(destroyMock).not.toHaveBeenCalled();

    // 설치하지 못했으면 남아 있는 변경을 다시 자동 저장한다.
    invokeMock.mockClear();
    await useProjectStore.getState().autosave();
    expect(callsOf("write_autosave")).toHaveLength(1);
  });

  it("shows where to download the package when the app cannot install it", async () => {
    useBootstrap(false);
    handlers.check_app_update = () => ({ ...newVersion, canInstall: false });
    await useAppStore.getState().loadBootstrap();
    await useUpdateStore.getState().check();
    render(<UpdatePanel />);

    expect(
      screen.getByText("https://github.com/kevin110419/videotool/releases/latest"),
    ).toBeVisible();
    expect(
      screen.queryByRole("button", { name: "업데이트 다운로드" }),
    ).not.toBeInTheDocument();
  });
});
