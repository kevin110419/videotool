import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { EditWorkspace } from "../components/EditWorkspace";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { useSubtitleStore } from "../stores/subtitleStore";
import { useTimelineStore } from "../stores/timelineStore";
import type { FfmpegStatus, MediaMetadata } from "../types/media";

const invokeMock = vi.fn();
const openDialogMock = vi.fn();
let ffmpegReadyListener: ((event: { payload: FfmpegStatus }) => void) | null =
  null;
let dragDropListener:
  | ((event: { payload: { type: string; paths?: string[] } }) => void)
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
      if (eventName === "media://ffmpeg-ready") {
        ffmpegReadyListener = cb as (event: { payload: FfmpegStatus }) => void;
      }
      return () => {
        if (eventName === "media://ffmpeg-ready") {
          ffmpegReadyListener = null;
        }
      };
    },
  ),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: vi.fn(
      async (
        cb: (event: { payload: { type: string; paths?: string[] } }) => void,
      ) => {
        dragDropListener = cb;
        return () => {
          dragDropListener = null;
        };
      },
    ),
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => openDialogMock(...args),
  save: vi.fn(),
}));

const SAMPLE_MP4: MediaMetadata = {
  id: "media-mp4",
  path: "C:\\videos\\clip.mp4",
  fileName: "clip.mp4",
  fileSizeBytes: 20_971_520,
  containerFormat: "mov,mp4,m4a,3gp,3g2,mj2",
  durationSec: 120,
  width: 1920,
  height: 1080,
  fps: 30,
  fpsRational: "30/1",
  videoCodec: "h264",
  pixelFormat: "yuv420p",
  bitrateBps: 4_000_000,
  hasAudio: true,
  audioStreams: [
    { index: 1, codec: "aac", channels: 2, sampleRateHz: 48000, language: "kor" },
  ],
  keyframeTimestampsSec: [],
  keyframesLoaded: false,
  playbackStrategy: "direct",
  proxyPlan: "none",
  streamKey: "media-mp4",
};

const SAMPLE_MKV_HEVC: MediaMetadata = {
  id: "media-mkv",
  path: "C:\\videos\\hdr.mkv",
  fileName: "hdr.mkv",
  fileSizeBytes: 85_000_000,
  containerFormat: "matroska,webm",
  durationSec: 60,
  width: 2560,
  height: 1440,
  fps: 60,
  fpsRational: "60/1",
  videoCodec: "hevc",
  pixelFormat: "yuv420p10le",
  hasAudio: false,
  audioStreams: [],
  keyframeTimestampsSec: [0, 2, 4],
  keyframesLoaded: true,
  playbackStrategy: "needs_proxy",
  proxyPlan: "transcode_h264",
  playbackNotice:
    "비디오 코덱(hevc/yuv420p10le)은 WebView 직접 재생을 지원하지 않아 720p H.264/AAC로 인코딩해야 재생할 수 있습니다.",
  streamKey: "media-mkv",
};

describe("EditWorkspace", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    openDialogMock.mockReset();
    ffmpegReadyListener = null;
    dragDropListener = null;
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    useJobStore.setState({ job: null, cancelling: false, error: null });
    useSubtitleStore.getState().reset();
    useTimelineStore.getState().reset();
    useMediaStore.setState({
      ...useMediaStore.getInitialState(),
      items: [],
      activeMediaId: null,
      currentTime: 0,
      isPlaying: false,
      loadingFiles: false,
      ffmpegAvailable: null,
      downloadingFfmpeg: false,
      pendingLoadPaths: [],
      probingKeyframesIds: {},
      error: null,
      failures: [],
    });
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("loads multiple files via dialog, displays metadata, steps frames, and scrubs timeline", async () => {
    const user = userEvent.setup();
    openDialogMock.mockResolvedValue([SAMPLE_MP4.path, SAMPLE_MKV_HEVC.path]);

    invokeMock.mockImplementation((command: string) => {
      if (command === "list_media_items") {
        return Promise.resolve({ ok: true, data: [] });
      }
      if (command === "load_media_files") {
        return Promise.resolve({
          ok: true,
          data: { loaded: [SAMPLE_MP4, SAMPLE_MKV_HEVC], failures: [] },
        });
      }
      if (command === "probe_media_keyframes") {
        return Promise.resolve({
          ok: true,
          data: {
            ...SAMPLE_MP4,
            keyframesLoaded: true,
            keyframeTimestampsSec: [0, 4, 8, 12],
          },
        });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    const playSpy = vi
      .spyOn(HTMLMediaElement.prototype, "play")
      .mockResolvedValue();
    const pauseSpy = vi
      .spyOn(HTMLMediaElement.prototype, "pause")
      .mockImplementation(() => {});

    render(<EditWorkspace />);

    await user.click(screen.getByRole("button", { name: "동영상 불러오기" }));

    await waitFor(() => {
      expect(screen.getByText("불러온 미디어 (2)")).toBeInTheDocument();
    });

    // 메타데이터 표시 검증
    expect(screen.getByText("1920 × 1080")).toBeInTheDocument();
    expect(screen.getByText("30.00 fps (30/1)")).toBeInTheDocument();
    expect(screen.getByText("H264 (yuv420p)")).toBeInTheDocument();
    expect(screen.getByText(/있음 · AAC · 48\.0kHz · 2ch/)).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByText("4개")).toBeInTheDocument();
    });

    // 프레임 단위 이동 및 타임코드 동기화 검증
    await user.click(screen.getByRole("button", { name: "다음 프레임" }));
    expect(screen.getByTestId("timecode-readout")).toHaveTextContent(
      "00:00:00:01 / 00:02:00:00",
    );
    expect(screen.getByTestId("frame-counter")).toHaveTextContent("F 1 / 3600");

    await user.click(screen.getByRole("button", { name: "이전 프레임" }));
    expect(screen.getByTestId("timecode-readout")).toHaveTextContent(
      "00:00:00:00 / 00:02:00:00",
    );

    // 재생/일시정지 토글 검증
    const playButton = screen.getByRole("button", { name: "재생" });
    await user.click(playButton);
    expect(playSpy).toHaveBeenCalled();

    // 타임라인 스크러빙(포인터 + 키보드) 동기화 검증
    const slider = screen.getByRole("slider", { name: "타임라인 재생 위치" });
    vi.spyOn(slider, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 624,
      bottom: 96,
      width: 624,
      height: 96,
      toJSON: () => ({}),
    });

    // trackLeft=12, trackWidth=600 -> clientX=312는 정확히 50% (60초)
    fireEvent.pointerDown(slider, { clientX: 312, pointerId: 1 });
    fireEvent.pointerUp(slider, { clientX: 312, pointerId: 1 });
    expect(screen.getByTestId("timecode-readout")).toHaveTextContent(
      "00:01:00:00 / 00:02:00:00",
    );

    fireEvent.keyDown(slider, { key: "ArrowRight", shiftKey: true });
    expect(screen.getByTestId("timecode-readout")).toHaveTextContent(
      "00:01:01:00 / 00:02:00:00",
    );

    playSpy.mockRestore();
    pauseSpy.mockRestore();
  });

  describe("with a loaded video", () => {
    const time = () => useMediaStore.getState().currentTime;

    beforeEach(() => {
      const media = {
        ...SAMPLE_MP4,
        keyframesLoaded: true,
        keyframeTimestampsSec: [0, 4, 8, 12],
      };
      invokeMock.mockImplementation((command: string) =>
        Promise.resolve({
          ok: true,
          data: command === "list_media_items" ? [media] : null,
        }),
      );
      useMediaStore.setState({
        items: [media],
        activeMediaId: media.id,
        volume: 100,
      });
      render(<EditWorkspace />);
    });

    it("moves by keyframe with the buttons and left/right arrows", async () => {
      const user = userEvent.setup();
      await user.click(screen.getByRole("button", { name: "다음 키프레임" }));
      expect(time()).toBeCloseTo(4, 3);

      await user.keyboard("{ArrowRight}");
      expect(time()).toBeCloseTo(8, 3);
      await user.keyboard(".{ArrowLeft}");
      expect(time()).toBeCloseTo(8, 3);

      // 타임라인에 포커스가 있어도 한 번만 이동한다.
      screen.getByRole("slider", { name: "타임라인 재생 위치" }).focus();
      await user.keyboard("{ArrowLeft}");
      expect(time()).toBeCloseTo(4, 3);

      await user.click(screen.getByRole("button", { name: "이전 키프레임" }));
      expect(time()).toBe(0);
    });

    it("changes the preview volume with up/down arrows within 0-100", async () => {
      const user = userEvent.setup();
      await user.keyboard("{ArrowUp}{ArrowDown}{ArrowDown}");
      expect(screen.getByTestId("volume-readout")).toHaveTextContent(
        "볼륨 90%",
      );
      expect(document.querySelector("video")?.volume).toBeCloseTo(0.9);
    });

    it("seeks to a typed HHMMSS time and rejects malformed input", async () => {
      const user = userEvent.setup();
      const input = screen.getByRole("textbox", {
        name: "이동할 시간 (HHMMSS)",
      });

      await user.type(input, "000130{ArrowLeft}{Enter}");
      expect(time()).toBe(90);
      expect(input).toHaveValue("");

      await user.type(input, "00:00:05{Enter}");
      expect(time()).toBe(5);

      await user.type(input, "000099{Enter}");
      expect(time()).toBe(5);
      expect(input).toHaveValue("000099");
    });

    it("scrubs at one tenth of the speed while Shift is held", () => {
      const slider = screen.getByRole("slider", { name: "타임라인 재생 위치" });
      vi.spyOn(slider, "getBoundingClientRect").mockReturnValue(
        new DOMRect(0, 0, 624, 96),
      );

      // trackWidth=600, 120초 -> 1px는 0.2초
      fireEvent.pointerDown(slider, { clientX: 312, pointerId: 1 });
      expect(time()).toBeCloseTo(60, 6);
      fireEvent.pointerUp(slider, { clientX: 362, pointerId: 1, shiftKey: true });
      expect(time()).toBeCloseTo(61, 6);

      // Shift를 누른 채 다른 곳을 잡아도 재생 위치가 튀지 않는다.
      fireEvent.pointerDown(slider, { clientX: 112, pointerId: 1, shiftKey: true });
      expect(time()).toBeCloseTo(61, 6);
      fireEvent.pointerUp(slider, { clientX: 62, pointerId: 1, shiftKey: true });
      expect(time()).toBeCloseTo(60, 6);
    });
  });

  it("creates the preview only on request and allows editing without it", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation((command: string) => {
      if (command === "list_media_items") {
        return Promise.resolve({ ok: true, data: [] });
      }
      if (command === "load_media_files") {
        return Promise.resolve({
          ok: true,
          data: { loaded: [SAMPLE_MKV_HEVC], failures: [] },
        });
      }
      if (command === "prepare_media_proxy") {
        return Promise.resolve({
          ok: true,
          data: {
            jobId: "job-proxy-1",
            name: "미리보기 인코딩 준비 (hdr.mkv)",
            kind: "general",
            status: "running",
            progress: 10,
            stage: "H.264 미리보기 인코딩 중...",
          },
        });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<EditWorkspace />);

    await waitFor(() => {
      expect(dragDropListener).not.toBeNull();
    });

    act(() => {
      dragDropListener?.({
        payload: { type: "drop", paths: [SAMPLE_MKV_HEVC.path] },
      });
    });

    const createButton = await screen.findByRole("button", {
      name: "미리보기 만들기",
    });
    expect(screen.getByText("2560 × 1440")).toBeInTheDocument();
    expect(screen.getByText("없음")).toBeInTheDocument();

    // 미리보기 없이 다시 선택하고 컷을 편집해도 변환이 시작되지 않는다.
    await user.click(screen.getByRole("button", { name: /^hdr\.mkv ?2560/ }));
    await user.click(screen.getByRole("button", { name: "다음 키프레임" }));
    await user.click(screen.getByRole("button", { name: "분할" }));
    expect(
      useTimelineStore.getState().clips.map((clip) => clip.sourceEndSec),
    ).toEqual([expect.closeTo(2, 1), 60]);
    expect(screen.getByRole("button", { name: "병합 저장" })).toBeEnabled();
    expect(invokeMock).not.toHaveBeenCalledWith(
      "prepare_media_proxy",
      expect.anything(),
    );

    await user.click(createButton);
    expect(invokeMock).toHaveBeenCalledWith(
      "prepare_media_proxy",
      expect.objectContaining({ mediaId: "media-mkv", forceTranscode: false }),
    );
    await waitFor(() => expect(createButton).toBeDisabled());

    // 프록시가 준비되면 스트림 URL이 proxy 키로 전환됨
    act(() => {
      useMediaStore.getState().applyMediaUpdate({
        ...SAMPLE_MKV_HEVC,
        playbackStrategy: "proxy_ready",
        streamKey: "proxy-media-mkv",
        playbackNotice:
          "H.264/AAC 인코딩으로 재생 중입니다. 원본 파일은 변경되지 않았습니다.",
      });
    });

    await waitFor(() => {
      const video = document.querySelector("video");
      expect(video).not.toBeNull();
      expect(video?.getAttribute("src")).toBe(
        "http://media.localhost/proxy-media-mkv",
      );
    });
  });

  it("offers the same button instead of converting when playback fails", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation((command: string) =>
      Promise.resolve({
        ok: true,
        data: command === "list_media_items" ? [SAMPLE_MP4] : null,
      }),
    );
    const prepareMock = vi.fn();
    useMediaStore.setState({
      items: [SAMPLE_MP4],
      activeMediaId: SAMPLE_MP4.id,
      requestProxy: prepareMock,
    });
    render(<EditWorkspace />);
    const failPlayback = () =>
      fireEvent.error(document.querySelector("video") as HTMLVideoElement);
    const finishPreview = (proxyPlan: MediaMetadata["proxyPlan"]) =>
      act(() =>
        useMediaStore.getState().applyMediaUpdate({
          ...SAMPLE_MP4,
          playbackStrategy: "proxy_ready",
          proxyPlan,
          streamKey: `proxy-${proxyPlan}-media-mp4`,
        }),
      );

    failPlayback();
    expect(prepareMock).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "미리보기 만들기" }));
    expect(prepareMock).toHaveBeenLastCalledWith(SAMPLE_MP4.id, {
      forceTranscode: false,
    });

    // 리먹싱한 미리보기도 재생하지 못하면 H.264 인코딩을 제공한다.
    finishPreview("remux_only");
    failPlayback();
    await user.click(screen.getByRole("button", { name: "미리보기 만들기" }));
    expect(prepareMock).toHaveBeenLastCalledWith(SAMPLE_MP4.id, {
      forceTranscode: true,
    });

    finishPreview("transcode_h264");
    failPlayback();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "동영상을 재생하지 못했습니다.",
    );
    expect(
      screen.queryByRole("button", { name: "미리보기 만들기" }),
    ).not.toBeInTheDocument();
  });

  it("downloads FFmpeg on demand when missing and auto-loads queued files upon completion", async () => {
    const user = userEvent.setup();
    let ffmpegInstalled = false;
    openDialogMock.mockResolvedValue([SAMPLE_MP4.path]);

    invokeMock.mockImplementation((command: string) => {
      if (command === "list_media_items") {
        return Promise.resolve({ ok: true, data: [] });
      }
      if (command === "check_ffmpeg_status") {
        return Promise.resolve({
          ok: true,
          data: { available: ffmpegInstalled },
        });
      }
      if (command === "load_media_files") {
        if (!ffmpegInstalled) {
          return Promise.resolve({
            ok: false,
            error: {
              code: "FFMPEG_NOT_FOUND",
              message: "FFmpeg/FFprobe 실행 파일을 찾을 수 없습니다.",
            },
          });
        }
        return Promise.resolve({
          ok: true,
          data: { loaded: [SAMPLE_MP4], failures: [] },
        });
      }
      if (command === "ensure_ffmpeg_runtime") {
        return Promise.resolve({
          ok: true,
          data: {
            alreadyAvailable: false,
            job: {
              jobId: "job-ffmpeg-1",
              name: "FFmpeg / FFprobe 온디맨드 다운로드",
              kind: "general",
              status: "running",
              progress: 10,
              stage: "FFmpeg / FFprobe 다운로드 중...",
            },
          },
        });
      }
      if (command === "probe_media_keyframes") {
        return Promise.resolve({
          ok: true,
          data: {
            ...SAMPLE_MP4,
            keyframesLoaded: true,
            keyframeTimestampsSec: [0, 4],
          },
        });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<EditWorkspace />);

    await waitFor(() => {
      expect(ffmpegReadyListener).not.toBeNull();
    });

    await user.click(screen.getByRole("button", { name: "동영상 불러오기" }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "ensure_ffmpeg_runtime",
        expect.anything(),
      );
      expect(
        screen.getByText(/FFmpeg \/ FFprobe 런타임을 온디맨드 다운로드/),
      ).toBeInTheDocument();
    });

    ffmpegInstalled = true;
    act(() => {
      ffmpegReadyListener?.({
        payload: {
          available: true,
          ffmpegPath: "C:\\Users\\test\\AppData\\Local\\videotool\\runtimes\\ffmpeg\\ffmpeg.exe",
          ffprobePath: "C:\\Users\\test\\AppData\\Local\\videotool\\runtimes\\ffmpeg\\ffprobe.exe",
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByText("불러온 미디어 (1)")).toBeInTheDocument();
      expect(screen.getByText("1920 × 1080")).toBeInTheDocument();
    });
  });
});
