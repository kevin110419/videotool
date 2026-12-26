import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { EditWorkspace } from "../components/EditWorkspace";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { useSubtitleStore } from "../stores/subtitleStore";
import { useTimelineStore } from "../stores/timelineStore";
import type { MediaMetadata } from "../types/media";
import type { SubtitleDocument, SubtitleSegment } from "../types/subtitle";

const invokeMock = vi.fn();
const openDialogMock = vi.fn();
const saveDialogMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
  convertFileSrc: (key: string, protocol = "asset") =>
    `http://${protocol}.localhost/${key}`,
  Channel: class MockChannel<T> {
    onmessage: ((message: T) => void) | null = null;
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: vi.fn(async () => () => {}),
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => openDialogMock(...args),
  save: (...args: unknown[]) => saveDialogMock(...args),
}));

const SAMPLE_VIDEO: MediaMetadata = {
  id: "media-sub-test",
  path: "C:\\videos\\talk.mp4",
  fileName: "talk.mp4",
  fileSizeBytes: 12_000_000,
  containerFormat: "mov,mp4",
  durationSec: 20,
  width: 1920,
  height: 1080,
  fps: 30,
  fpsRational: "30/1",
  videoCodec: "h264",
  pixelFormat: "yuv420p",
  hasAudio: true,
  audioStreams: [{ index: 1, codec: "aac", channels: 2, sampleRateHz: 48000 }],
  keyframeTimestampsSec: [0, 5, 10, 15],
  keyframesLoaded: true,
  playbackStrategy: "direct",
  proxyPlan: "none",
  streamKey: "media-sub-test",
};

const SAMPLE_SEGMENTS: SubtitleSegment[] = [
  {
    id: "sub-1",
    startMs: 1_000,
    endMs: 4_000,
    text: "안녕하세요.\n첫 번째 자막입니다.",
  },
  {
    id: "sub-2",
    startMs: 6_000,
    endMs: 10_000,
    text: "두 번째 자막 (Hello 日本語)",
  },
];

describe("Phase 4 Subtitle Timeline, Overlay, Editing, and SRT I/O", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    openDialogMock.mockReset();
    saveDialogMock.mockReset();
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};

    useJobStore.setState({ job: null, cancelling: false, error: null });
    useTimelineStore.getState().reset();
    useSubtitleStore.getState().reset();
    useMediaStore.setState({
      items: [SAMPLE_VIDEO],
      activeMediaId: SAMPLE_VIDEO.id,
      currentTime: 0,
      isPlaying: false,
      loadingFiles: false,
      ffmpegAvailable: true,
      downloadingFfmpeg: false,
      pendingLoadPaths: [],
      probingKeyframesIds: {},
      proxyAttemptStage: {},
      error: null,
      failures: [],
    });

    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "list_media_items") {
        return { ok: true, data: [SAMPLE_VIDEO] };
      }
      if (cmd === "check_ffmpeg_status") {
        return { ok: true, data: { available: true } };
      }
      return { ok: true, data: null };
    });
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("imports external SRT, syncs overlay with playback time, and syncs list <-> timeline selection", async () => {
    const user = userEvent.setup();
    const doc: SubtitleDocument = {
      format: "srt",
      segments: SAMPLE_SEGMENTS,
      sourcePath: "C:\\subs\\talk.srt",
    };
    openDialogMock.mockResolvedValue("C:\\subs\\talk.srt");
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "list_media_items") {
        return { ok: true, data: [SAMPLE_VIDEO] };
      }
      if (cmd === "check_ffmpeg_status") {
        return { ok: true, data: { available: true } };
      }
      if (cmd === "import_subtitle_file") {
        return { ok: true, data: doc };
      }
      return { ok: true, data: null };
    });

    render(<EditWorkspace />);

    await user.click(screen.getByRole("button", { name: "SRT 불러오기" }));

    await waitFor(() => {
      expect(screen.getByText("자막 편집 (2개 세그먼트)")).toBeInTheDocument();
    });
    expect(screen.getByText("talk.srt")).toBeInTheDocument();

    // 재생 시각 0초에서는 자막 오버레이 미표시
    expect(screen.queryByTestId("subtitle-overlay")).not.toBeInTheDocument();

    // 재생 시각 2초로 이동 시 첫 번째 멀티라인 자막이 오버레이에 동기화 표시
    act(() => {
      useMediaStore.getState().setCurrentTime(2);
    });
    expect(screen.getByTestId("subtitle-overlay")).toHaveTextContent(
      "안녕하세요.",
    );
    expect(screen.getByTestId("subtitle-overlay")).toHaveTextContent(
      "첫 번째 자막입니다.",
    );

    // 타임라인 자막 트랙 클릭(2번째 세그먼트 구간 6s~10s -> 40% 지점 x=12 + 0.4*600 = 252, y=96)
    const slider = screen.getByRole("slider", { name: "타임라인 재생 위치" });
    vi.spyOn(slider, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 624,
      bottom: 156,
      width: 624,
      height: 156,
      toJSON: () => ({}),
    });

    fireEvent.pointerDown(slider, { clientX: 252, clientY: 128, pointerId: 1 });
    fireEvent.pointerUp(slider, { clientX: 252, clientY: 128, pointerId: 1 });

    // 타임라인 클릭 → 리스트 뷰 선택 상태 및 재생 시각(6초) & 오버레이 양방향 동기화
    expect(screen.getByTestId("subtitle-row-1")).toHaveAttribute(
      "data-selected",
      "true",
    );
    expect(useMediaStore.getState().currentTime).toBeCloseTo(6, 3);
    expect(screen.getByTestId("subtitle-overlay")).toHaveTextContent(
      "두 번째 자막 (Hello 日本語)",
    );

    // 반대로 리스트 뷰에서 첫 번째 세그먼트 선택 시 재생 위치(1초)와 오버레이 동기화
    await user.click(screen.getByRole("button", { name: /#1/ }));
    expect(screen.getByTestId("subtitle-row-0")).toHaveAttribute(
      "data-selected",
      "true",
    );
    expect(useMediaStore.getState().currentTime).toBeCloseTo(1, 3);
    expect(screen.getByTestId("subtitle-overlay")).toHaveTextContent(
      "안녕하세요.",
    );
  });

  it("reflects text and timecode edits immediately in overlay and exports PRESET-02 SRT", async () => {
    const user = userEvent.setup();
    saveDialogMock.mockResolvedValue("C:\\subs\\talk_edited.srt");
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "list_media_items") {
        return { ok: true, data: [SAMPLE_VIDEO] };
      }
      if (cmd === "check_ffmpeg_status") {
        return { ok: true, data: { available: true } };
      }
      if (cmd === "export_subtitle_file") {
        return {
          ok: true,
          data: {
            path: "C:\\subs\\talk_edited.srt",
            format: "srt",
            encoding: "utf-8-bom",
            segmentCount: 2,
          },
        };
      }
      return { ok: true, data: null };
    });

    useSubtitleStore
      .getState()
      .setSegments(SAMPLE_SEGMENTS, "C:\\subs\\talk.srt");
    useMediaStore.getState().setCurrentTime(2);

    render(<EditWorkspace />);

    expect(screen.getByTestId("subtitle-overlay")).toHaveTextContent(
      "안녕하세요.",
    );

    // 1) 텍스트 수정 시 미리보기 오버레이에 즉시 반영
    const textArea = screen.getByLabelText("자막 #1 텍스트");
    await user.clear(textArea);
    await user.type(textArea, "수정된 실시간 오버레이 자막");

    expect(screen.getByTestId("subtitle-overlay")).toHaveTextContent(
      "수정된 실시간 오버레이 자막",
    );

    // 2) 시작 타임코드를 00:00:02,500으로 변경 시 현재 시각(2.0초) 오버레이에서 즉시 사라짐
    const startInput = screen.getByLabelText("자막 #1 시작 타임코드");
    await user.clear(startInput);
    await user.type(startInput, "00:00:02,500");

    expect(useSubtitleStore.getState().segments[0].startMs).toBe(2_500);
    expect(screen.queryByTestId("subtitle-overlay")).not.toBeInTheDocument();

    // 3.0초로 이동 시 수정된 텍스트가 다시 표시됨
    act(() => {
      useMediaStore.getState().setCurrentTime(3);
    });
    expect(screen.getByTestId("subtitle-overlay")).toHaveTextContent(
      "수정된 실시간 오버레이 자막",
    );

    // 3) PRESET-02 SRT 저장 IPC 호출 검증
    await user.click(screen.getByRole("button", { name: "자막 저장" }));
    await user.click(screen.getByRole("button", { name: "위치 선택 후 저장" }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("export_subtitle_file", {
        path: "C:\\subs\\talk_edited.srt",
        segments: [
          {
            id: "sub-1",
            startMs: 2_500,
            endMs: 4_000,
            text: "수정된 실시간 오버레이 자막",
          },
          SAMPLE_SEGMENTS[1],
        ],
        utf8Bom: true,
      });
    });

    expect(
      screen.getByText("자막 2개 세그먼트를 SRT(UTF-8 BOM)로 저장했습니다."),
    ).toBeInTheDocument();
    expect(screen.getByText("C:\\subs\\talk_edited.srt")).toBeInTheDocument();
  });

  it("compares, previews and exports the original and the translation", async () => {
    const user = userEvent.setup();
    saveDialogMock.mockResolvedValue("C:\\subs\\out.srt");
    useSubtitleStore.getState().setSegments(
      SAMPLE_SEGMENTS.map((seg, i) => ({ ...seg, translation: `Line ${i + 1}` })),
      "C:\\videos\\talk.mp4",
      "en",
    );
    useMediaStore.getState().setCurrentTime(7);
    render(<EditWorkspace />);

    const overlay = () => screen.getByTestId("subtitle-overlay").textContent;
    expect(overlay()).toBe("Line 2");
    await user.selectOptions(screen.getByLabelText("자막 표시"), "both");
    expect(overlay()).toBe("Line 2\n두 번째 자막 (Hello 日本語)");
    await user.selectOptions(screen.getByLabelText("자막 표시"), "original");
    expect(overlay()).toBe("두 번째 자막 (Hello 日本語)");

    await user.click(screen.getByRole("button", { name: "자막 저장" }));
    await user.selectOptions(screen.getByLabelText("내용"), "both");
    await user.selectOptions(screen.getByLabelText("인코딩"), "utf8");
    await user.click(screen.getByRole("button", { name: "위치 선택 후 저장" }));

    expect(saveDialogMock.mock.lastCall?.[0]).toMatchObject({
      defaultPath: "talk_en_dual.srt",
      filters: [{ extensions: ["srt"] }],
    });
    expect(
      invokeMock.mock.calls.find(([cmd]) => cmd === "export_subtitle_file")?.[1],
    ).toMatchObject({
      segments: [
        { text: "Line 1\n안녕하세요.\n첫 번째 자막입니다." },
        { text: "Line 2\n두 번째 자막 (Hello 日本語)" },
      ],
      utf8Bom: false,
    });

    // 번역문이 빠진 자막이 있으면 저장하지 않고 위치를 알린다.
    saveDialogMock.mockClear();
    act(() =>
      useSubtitleStore.getState().updateSegmentText("sub-2", "", "translation"),
    );
    await act(() => useSubtitleStore.getState().exportToDialog());
    expect(saveDialogMock).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent("자막 #2 번역문");
  });
});
