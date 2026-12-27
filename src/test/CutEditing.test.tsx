import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { EditWorkspace } from "../components/EditWorkspace";
import { useAppStore } from "../stores/appStore";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { useSttStore } from "../stores/sttStore";
import { useSubtitleStore } from "../stores/subtitleStore";
import { useTimelineStore } from "../stores/timelineStore";
import type { AppBootstrap, ExportConfig } from "../types/ipc";
import type {
  CompatibilityReport,
  ExportCompletedEvent,
  MediaMetadata,
} from "../types/media";

const invokeMock = vi.fn();
const openDialogMock = vi.fn();
let exportCompletedListener:
  | ((event: { payload: ExportCompletedEvent }) => void)
  | null = null;

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
  convertFileSrc: (key: string, protocol = "asset") =>
    `http://${protocol}.localhost/${key}`,
  Channel: class MockChannel<T> {
    onmessage: ((message: T) => void) | null = null;
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(
    async (
      eventName: string,
      cb: (event: { payload: unknown }) => void,
    ) => {
      if (eventName === "media://export-completed") {
        exportCompletedListener = cb as (event: {
          payload: ExportCompletedEvent;
        }) => void;
      }
      return () => {
        if (eventName === "media://export-completed") {
          exportCompletedListener = null;
        }
      };
    },
  ),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: vi.fn(async () => () => {}),
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => openDialogMock(...args),
  save: vi.fn(),
}));

const CLIP_A: MediaMetadata = {
  id: "media-a",
  path: "C:\\videos\\intro.mp4",
  fileName: "intro.mp4",
  fileSizeBytes: 10_000_000,
  containerFormat: "mov,mp4",
  durationSec: 20,
  width: 1920,
  height: 1080,
  fps: 30,
  fpsRational: "30/1",
  videoCodec: "h264",
  pixelFormat: "yuv420p",
  hasAudio: true,
  audioStreams: [
    { index: 1, codec: "aac", channels: 2, sampleRateHz: 48000 },
  ],
  keyframeTimestampsSec: [0, 2, 4, 6, 8, 10],
  keyframesLoaded: true,
  playbackStrategy: "direct",
  proxyPlan: "none",
  streamKey: "media-a",
};

const CLIP_B: MediaMetadata = {
  id: "media-b",
  path: "C:\\videos\\main.mkv",
  fileName: "main.mkv",
  fileSizeBytes: 15_000_000,
  containerFormat: "matroska,webm",
  durationSec: 30,
  width: 1280,
  height: 720,
  fps: 60,
  fpsRational: "60/1",
  videoCodec: "hevc",
  pixelFormat: "yuv420p10le",
  hasAudio: true,
  audioStreams: [
    { index: 1, codec: "opus", channels: 2, sampleRateHz: 48000 },
  ],
  keyframeTimestampsSec: [0, 2, 4],
  keyframesLoaded: true,
  playbackStrategy: "proxy_ready",
  proxyPlan: "transcode_h264",
  streamKey: "proxy-media-b",
};

const EXPORT_CONFIG: ExportConfig = {
  mode: "lossless",
  codec: "h264",
  encoder: "software",
  rateControl: "quality",
  h264Quality: 21,
  av1Quality: 32,
  bitrateMbps: 10,
  fileNamePattern: "{원본명}_cut_{순번}",
};

/** 설정 파일을 읽고 쓰는 명령을 흉내 내고, 나머지 명령은 respond의 값을 반환한다. */
function mockCommands(respond: (cmd: string) => unknown) {
  let saved = EXPORT_CONFIG;
  invokeMock.mockImplementation(
    async (cmd: string, args?: { export?: ExportConfig }) => {
      if (cmd === "save_export_settings" && args?.export) {
        saved = args.export;
      }
      if (cmd === "reload_config" || cmd === "save_export_settings") {
        return {
          ok: true,
          data: { config: { export: saved } } as unknown as AppBootstrap,
        };
      }
      if (cmd === "list_media_items") {
        return { ok: true, data: [CLIP_A, CLIP_B] };
      }
      if (cmd === "check_ffmpeg_status") {
        return { ok: true, data: { available: true } };
      }
      return { ok: true, data: respond(cmd) ?? null };
    },
  );
}

const EXPORT_JOB = {
  jobId: "export-1",
  name: "영상 저장",
  kind: "general",
  status: "running",
  progress: 0,
  stage: "저장 중",
};

type User = ReturnType<typeof userEvent.setup>;

async function openExportSettings(user: User, button: string) {
  await user.click(screen.getByRole("button", { name: button }));
  await screen.findByRole("button", { name: "폴더 선택 후 저장" });
}

const startExportSettings = (user: User) =>
  user.click(screen.getByRole("button", { name: "폴더 선택 후 저장" }));

const calledCommands = () => invokeMock.mock.calls.map(([cmd]) => cmd);

describe("Phase 3 Cut Editing and Export", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    openDialogMock.mockReset();
    exportCompletedListener = null;
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};

    useJobStore.setState({ job: null, error: null });
    useSubtitleStore.getState().reset();
    useTimelineStore.getState().reset();
    useMediaStore.setState({
      items: [CLIP_A, CLIP_B],
      activeMediaId: CLIP_A.id,
      currentTime: 0,
      isPlaying: false,
      loadingFiles: false,
      ffmpegAvailable: true,
      downloadingFfmpeg: false,
      pendingLoadPaths: [],
      probingKeyframesIds: {},
      error: null,
      failures: [],
    });

    useTimelineStore.getState().ensureMediaOnTimeline([CLIP_A, CLIP_B]);

    useSttStore.getState().reset();
    useAppStore.setState({ activeWorkspace: "edit", error: null });
    mockCommands(() => null);
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("supports In/Out cut creation, split, delete, and drag-and-drop reorder synced with store", async () => {
    const user = userEvent.setup();
    render(<EditWorkspace />);

    // 초기 2개 클립 배치 확인 (intro.mp4, main.mkv)
    expect(useTimelineStore.getState().clips).toHaveLength(2);
    expect(screen.getByTestId("timeline-clip-0")).toHaveTextContent("intro.mp4");
    expect(screen.getByTestId("timeline-clip-1")).toHaveTextContent("main.mkv");
    expect(
      screen.queryByRole("button", { name: "선택 클립 트림" }),
    ).not.toBeInTheDocument();

    // 1) In/Out 지정 후 구간 컷 추가 (intro.mp4: 2s ~ 12s)
    act(() => {
      useMediaStore.getState().setCurrentTime(2);
    });
    await user.click(screen.getByRole("button", { name: "In 지정" }));

    act(() => {
      useMediaStore.getState().setCurrentTime(12);
    });
    await user.click(screen.getByRole("button", { name: "Out 지정" }));
    expect(screen.getByTestId("inout-readout")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "구간 컷 추가" }));
    expect(useTimelineStore.getState().clips).toHaveLength(3);
    expect(useTimelineStore.getState().clips[2].sourceStartSec).toBeCloseTo(2, 3);
    expect(useTimelineStore.getState().clips[2].sourceEndSec).toBeCloseTo(12, 3);

    // 2) 분할(Split): 재생 헤드 7s에서 새로 추가된 세 번째 클립을 [2..7], [7..12]로 분할
    act(() => {
      useMediaStore.getState().setCurrentTime(7);
    });
    await user.click(screen.getByRole("button", { name: "분할" }));
    expect(useTimelineStore.getState().clips).toHaveLength(4);
    expect(useTimelineStore.getState().clips[2].sourceEndSec).toBeCloseTo(7, 3);
    expect(useTimelineStore.getState().clips[3].sourceStartSec).toBeCloseTo(7, 3);
    expect(useTimelineStore.getState().clips[3].sourceEndSec).toBeCloseTo(12, 3);

    // 3) 드래그 앤 드롭으로 2번째 클립(main.mkv)을 맨 앞(index 0)으로 순서 변경
    const dataTransfer = {
      effectAllowed: "move",
      dropEffect: "move",
      setData: vi.fn(),
      getData: vi.fn(() => "1"),
    };
    fireEvent.dragStart(screen.getByTestId("timeline-clip-1"), { dataTransfer });
    fireEvent.dragOver(screen.getByTestId("timeline-clip-0"), { dataTransfer });
    fireEvent.drop(screen.getByTestId("timeline-clip-0"), { dataTransfer });

    expect(useTimelineStore.getState().clips[0].fileName).toBe("main.mkv");
    expect(screen.getByTestId("timeline-clip-0")).toHaveTextContent("main.mkv");

    // 4) 버튼으로 순서 뒤로 이동 후 클립 삭제
    await user.click(
      screen.getByTestId("timeline-clip-0").querySelector("button")!,
    );
    await user.click(screen.getByRole("button", { name: "뒤로" }));
    expect(useTimelineStore.getState().clips[1].fileName).toBe("main.mkv");

    await user.click(screen.getByRole("button", { name: "클립 삭제" }));
    expect(useTimelineStore.getState().clips).toHaveLength(3);
    expect(
      useTimelineStore
        .getState()
        .clips.every((clip) => clip.fileName === "intro.mp4"),
    ).toBe(true);
  });

  it("shows confirmation dialog on stream mismatch and runs PRESET-01 reencode on confirm", async () => {
    const user = userEvent.setup();
    const mismatchReport: CompatibilityReport = {
      compatible: false,
      mismatches: [
        {
          field: "비디오 코덱",
          clipIndex: 1,
          fileName: "main.mkv",
          expected: "h264",
          actual: "hevc",
          keyframeRange: null,
        },
        {
          field: "해상도",
          clipIndex: 1,
          fileName: "main.mkv",
          expected: "1920x1080",
          actual: "1280x720",
          keyframeRange: null,
        },
      ],
      summary: "무손실로 저장할 수 없는 항목 2건이 감지되었습니다.",
    };

    openDialogMock.mockResolvedValue("C:\\exports");
    mockCommands((cmd) => {
      if (cmd === "check_export_compatibility") {
        return mismatchReport;
      }
      return cmd === "start_export_job" ? EXPORT_JOB : null;
    });

    render(<EditWorkspace />);

    await openExportSettings(user, "병합 저장");
    await startExportSettings(user);

    // 불일치 확인 대화상자가 표시되고, 아직 start_export_job은 호출되지 않아야 한다.
    expect(
      await screen.findByText(/무손실 저장 불가/),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/MKV · H\.264 · 소프트웨어 인코더 · 품질값 21 · Opus 96k/),
    ).toBeInTheDocument();
    expect(
      invokeMock.mock.calls.some(([cmd]) => cmd === "start_export_job"),
    ).toBe(false);

    // 형식이 다르면 구간을 넓혀도 무손실로 병합할 수 없으므로 단순 저장을 막고 이유를 표시한다.
    expect(
      screen.getByRole("button", { name: "단순(키프레임 기반)" }),
    ).toBeDisabled();
    expect(screen.getByText(/영상의 형식이 서로 달라/)).toBeInTheDocument();

    // 승인 클릭 시 allowReencode: true로 start_export_job 호출
    await user.click(
      screen.getByRole("button", { name: "정밀(재인코딩)" }),
    );

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "start_export_job",
        expect.objectContaining({
          request: expect.objectContaining({
            mode: "merge",
            outputDir: "C:\\exports",
            allowReencode: true,
          }),
        }),
      );
    });

    // 완료 이벤트 수신 시 결과 경로 표시 확인
    act(() => {
      exportCompletedListener?.({
        payload: {
          mode: "merge",
          encodingMode: "reencode_mkv",
          outputPaths: ["C:\\exports\\intro_merged.mkv"],
          usedReencode: true,
        },
      });
    });

    expect(
      await screen.findByText("정밀 재인코딩 병합(MKV)이 완료되었습니다."),
    ).toBeInTheDocument();
    expect(screen.getByText("C:\\exports\\intro_merged.mkv")).toBeInTheDocument();
  });

  it("starts individual cut lossless export without a dialog when every clip can be copied", async () => {
    const user = userEvent.setup();
    openDialogMock.mockResolvedValue("C:\\exports");
    mockCommands((cmd) => {
      if (cmd === "check_export_compatibility") {
        return { compatible: true, mismatches: [], summary: "" };
      }
      return cmd === "start_export_job" ? EXPORT_JOB : null;
    });

    render(<EditWorkspace />);
    await openExportSettings(user, "개별 컷 저장");
    await startExportSettings(user);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "start_export_job",
        expect.objectContaining({
          request: expect.objectContaining({
            mode: "individual_cuts",
            outputDir: "C:\\exports",
            allowReencode: false,
          }),
        }),
      );
    });
    expect(screen.queryByText(/무손실 저장 불가/)).not.toBeInTheDocument();
  });

  it("asks before re-encoding individual cuts that do not start on a keyframe", async () => {
    const user = userEvent.setup();
    openDialogMock.mockResolvedValue("C:\\exports");
    mockCommands((cmd) =>
      cmd === "check_export_compatibility"
        ? {
            compatible: false,
            mismatches: [
              {
                field: "시작 지점",
                clipIndex: 1,
                fileName: "main.mkv",
                expected: "이전 키프레임 00:00:02.000",
                actual: "00:00:03.100",
                keyframeRange: [2, 4],
              },
            ],
            summary: "무손실로 저장할 수 없는 항목 1건이 감지되었습니다.",
          }
        : null,
    );

    render(<EditWorkspace />);
    await openExportSettings(user, "개별 컷 저장");
    await startExportSettings(user);

    expect(await screen.findByText(/이전 키프레임 00:00:02\.000/)).toBeInTheDocument();
    expect(
      invokeMock.mock.calls.some(([cmd]) => cmd === "start_export_job"),
    ).toBe(false);

    await user.click(
      screen.getByRole("button", { name: "정밀(재인코딩)" }),
    );
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "start_export_job",
        expect.objectContaining({
          request: expect.objectContaining({
            mode: "individual_cuts",
            allowReencode: true,
          }),
        }),
      );
    });
  });

  it("widens only the listed cuts to keyframes and saves without re-encoding in simple mode", async () => {
    const user = userEvent.setup();
    openDialogMock.mockResolvedValue("C:\\exports");
    const clips = useTimelineStore.getState().clips;
    useTimelineStore.setState({
      clips: [
        { ...clips[0], sourceStartSec: 0, sourceEndSec: 3.1 },
        { ...clips[0], id: "right", sourceStartSec: 3.1, sourceEndSec: 5 },
      ],
    });
    mockCommands((cmd) =>
      cmd === "check_export_compatibility"
        ? {
            compatible: false,
            mismatches: [
              {
                field: "시작 지점",
                clipIndex: 1,
                fileName: "intro.mp4",
                expected: "이전 키프레임 00:00:02.000",
                actual: "00:00:03.100",
                keyframeRange: [2, 6],
              },
            ],
            summary: "무손실로 저장할 수 없는 항목 1건이 감지되었습니다.",
          }
        : cmd === "start_export_job"
          ? EXPORT_JOB
          : null,
    );

    render(<EditWorkspace />);
    await openExportSettings(user, "병합 저장");
    await startExportSettings(user);
    await user.click(
      await screen.findByRole("button", { name: "단순(키프레임 기반)" }),
    );

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "start_export_job",
        expect.objectContaining({
          request: {
            clips: [
              { mediaId: "media-a", startSec: 0, endSec: 3.1 },
              { mediaId: "media-a", startSec: 2, endSec: 6 },
            ],
            mode: "merge",
            outputDir: "C:\\exports",
            allowReencode: false,
          },
        }),
      );
    });
    await waitFor(() => {
      expect(
        useTimelineStore
          .getState()
          .clips.map((clip) => [clip.sourceStartSec, clip.sourceEndSec]),
      ).toEqual([
        [0, 3.1],
        [2, 6],
      ]);
    });
  });

  it("saves the chosen options and re-encodes every cut in precise mode without a compatibility check", async () => {
    const user = userEvent.setup();
    openDialogMock.mockResolvedValue("C:\\exports");
    mockCommands((cmd) => (cmd === "start_export_job" ? EXPORT_JOB : null));

    render(<EditWorkspace />);
    await openExportSettings(user, "개별 컷 저장");
    await user.selectOptions(screen.getByLabelText("저장 방식"), "reencode_mkv");
    await user.selectOptions(screen.getByLabelText("비디오 코덱"), "av1");
    await user.selectOptions(screen.getByLabelText("인코더"), "nvenc");

    // 품질값의 범위와 저장된 값은 코덱마다 다르다. 범위를 벗어나면 저장을 시작하지 않는다.
    const quality = screen.getByLabelText(/^품질값/);
    expect(quality).toHaveValue(32);
    await user.clear(quality);
    await user.type(quality, "51");
    await startExportSettings(user);
    expect(calledCommands()).not.toContain("save_export_settings");
    await user.clear(quality);
    await user.type(quality, "40");

    const pattern = screen.getByLabelText(/^파일명 패턴/);
    await user.clear(pattern);
    await user.type(pattern, "컷_{{순번}");
    await startExportSettings(user);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "start_export_job",
        expect.objectContaining({
          request: expect.objectContaining({
            mode: "individual_cuts",
            allowReencode: true,
          }),
        }),
      );
    });
    expect(invokeMock).toHaveBeenCalledWith("save_export_settings", {
      export: {
        ...EXPORT_CONFIG,
        mode: "reencode_mkv",
        codec: "av1",
        encoder: "nvenc",
        av1Quality: 40,
        fileNamePattern: "컷_{순번}",
      },
    });
    expect(calledCommands()).not.toContain("check_export_compatibility");
  });

  it("does not start the export when the options cannot be saved", async () => {
    const user = userEvent.setup();
    render(<EditWorkspace />);
    await openExportSettings(user, "병합 저장");
    expect(screen.queryByLabelText(/^파일명 패턴/)).not.toBeInTheDocument();

    invokeMock.mockResolvedValue({
      ok: false,
      error: { code: "CONFIG_SAVE_FAILED", message: "설정 파일 쓰기 실패" },
    });
    await startExportSettings(user);
    expect(await screen.findByText("설정 파일 쓰기 실패")).toBeInTheDocument();
    expect(openDialogMock).not.toHaveBeenCalled();
  });

  it("sends only a merged file to STT and keeps the cuts on the timeline", async () => {
    const user = userEvent.setup();
    const merged: MediaMetadata = {
      ...CLIP_A,
      id: "media-merged",
      path: "C:\\exports\\intro_merged.mkv",
      fileName: "intro_merged.mkv",
    };
    mockCommands((cmd) =>
      cmd === "load_media_files" ? { loaded: [merged], failures: [] } : null,
    );
    render(<EditWorkspace />);
    const complete = (payload: ExportCompletedEvent) =>
      act(() => exportCompletedListener?.({ payload }));
    await waitFor(() => expect(exportCompletedListener).not.toBeNull());

    complete({
      mode: "individual_cuts",
      encodingMode: "reencode_mkv",
      outputPaths: ["C:\\exports\\intro_cut_001.mkv"],
      usedReencode: true,
      fallbackNotice: "NVIDIA NVENC 인코더로 저장하지 못해 소프트웨어 인코더로 저장했습니다.",
    });
    expect(screen.getByText(/NVIDIA NVENC 인코더로 저장하지 못해/)).toBeInTheDocument();
    const sendButton = { name: "STT 자막 생성으로 보내기" };
    expect(screen.queryByRole("button", sendButton)).not.toBeInTheDocument();

    complete({
      mode: "merge",
      encodingMode: "lossless",
      outputPaths: [merged.path],
      usedReencode: false,
    });
    const clips = useTimelineStore.getState().clips;
    await user.click(screen.getByRole("button", sendButton));

    await waitFor(() =>
      expect(useAppStore.getState().activeWorkspace).toBe("stt"),
    );
    expect(useSttStore.getState().selectedMediaPath).toBe(merged.path);
    expect(useMediaStore.getState().activeMediaId).toBe(merged.id);
    expect(useTimelineStore.getState().clips).toEqual(clips);
    expect(calledCommands()).not.toContain("start_stt_job");
  });

  it("requests the timeline strip again only when it was cancelled", async () => {
    let failure = "STRIP_CANCELLED";
    invokeMock.mockImplementation(async () => ({
      ok: false,
      error: { code: failure, message: "" },
    }));
    const { loadStrip } = useMediaStore.getState();
    useMediaStore.setState({ strips: {}, loadingStripId: null });

    await loadStrip(CLIP_A.id);
    expect(useMediaStore.getState().strips).toEqual({});
    failure = "STRIP_FAILED";
    await loadStrip(CLIP_A.id);
    expect(useMediaStore.getState().strips).toEqual({ [CLIP_A.id]: null });
    await loadStrip(CLIP_A.id);
    expect(invokeMock).toHaveBeenCalledTimes(2);
    expect(useMediaStore.getState().loadingStripId).toBeNull();
  });
});
