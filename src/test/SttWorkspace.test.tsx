import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import { useAppStore } from "../stores/appStore";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { useRuntimeStore } from "../stores/runtimeStore";
import { useSttStore } from "../stores/sttStore";
import { useSubtitleStore } from "../stores/subtitleStore";
import type { MediaMetadata } from "../types/media";
import type { SttRunResult } from "../types/stt";

const invokeMock = vi.fn();
const listenCallbacks = new Map<string, (event: { payload: unknown }) => void>();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
  convertFileSrc: (key: string, protocol = "asset") =>
    `http://${protocol}.localhost/${key}`,
  Channel: class MockChannel<T> {
    onmessage: ((message: T) => void) | null = null;
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((eventName: string, cb: (event: { payload: unknown }) => void) => {
    listenCallbacks.set(eventName, cb);
    return Promise.resolve(() => {
      listenCallbacks.delete(eventName);
    });
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn().mockResolvedValue("C:\\videos\\korean_sample.mp4"),
  save: vi.fn().mockResolvedValue("C:\\videos\\korean_sample.srt"),
}));

describe("SttWorkspace independent workflow (Phase 6)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    listenCallbacks.clear();
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};

    useAppStore.setState({
      activeWorkspace: "stt",
      bootstrap: null,
      loading: false,
      error: null,
    });
    useJobStore.setState({
      job: null,
      cancelling: false,
      error: null,
    });
    useMediaStore.setState({
      items: [],
      activeMediaId: null,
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
    useRuntimeStore.setState({
      status: null,
      loading: false,
      error: null,
    });
    useSttStore.getState().reset();
    useSubtitleStore.getState().reset();

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_bootstrap" || command === "reload_config") {
        return Promise.resolve({
          ok: true,
          data: {
            appVersion: "v0.6.0",
            dataDir: "C:\\Users\\test\\AppData\\Local\\videotool",
            dbPath: "C:\\Users\\test\\AppData\\Local\\videotool\\db\\videotool.sqlite",
            configPath: "C:\\Users\\test\\AppData\\Local\\videotool\\config\\config.toml",
            dbSchemaVersion: 2,
            config: {
              schemaVersion: 1,
              general: { defaultWorkspace: "stt", checkUpdatesOnStartup: false },
              vad: {
                enabled: true,
                threshold: 0.5,
                minSpeechMs: 250,
                minSilenceMs: 500,
                speechPadMs: 200,
                maxSpeechS: 30.0,
              },
              whisper: {
                model: "whisper-large-v3-turbo-q8_0",
                language: "auto",
                threads: 0,
                beamSize: 5,
                bestOf: 5,
                temperature: 0.0,
                noSpeechThreshold: 0.6,
                entropyThreshold: 2.4,
                logprobThreshold: -1,
                usePreviousContext: true,
              },
              translate: {
                model: "llm-qwen3.5-9b-q4_k_m",
                targetLanguage: "ko",
                style: "conversational",
                maxLineChars: 0,
              },
            },
            configRecovered: false,
            configRecoveryNotes: [],
          },
        });
      }
      if (command === "start_stt_job") {
        return Promise.resolve({
          ok: true,
          data: {
            jobId: "stt-job-1",
            name: "Whisper STT 자막 생성 (korean_sample.mp4)",
            kind: "ai_inference",
            status: "running",
            progress: 10,
            stage: "Silero VAD로 발화 구간을 분석하는 중...",
          },
        });
      }
      if (command === "load_media_files") {
        return Promise.resolve({
          ok: true,
          data: { loaded: [], failures: [] },
        });
      }
      if (command === "get_runtime_status") {
        return Promise.resolve({ ok: true, data: null });
      }
      return Promise.resolve({ ok: true, data: null });
    });
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("runs independent STT workflow, displays detected language, and inserts subtitles into editor", async () => {
    const user = userEvent.setup();
    render(<App />);

    await waitFor(() => {
      expect(
        screen.getByText(
          "C:\\Users\\test\\AppData\\Local\\videotool\\config\\config.toml",
        ),
      ).toBeInTheDocument();
    });

    // 내장 config.toml의 PRESET-04 VAD/Whisper 파라미터가 안내 영역에 표시된다.
    expect(screen.getByText("vad.min_speech_ms")).toBeInTheDocument();
    expect(screen.getByText("whisper.no_speech_threshold")).toBeInTheDocument();

    // 동영상 선택 후 STT 실행 버튼 활성화 및 호출 확인
    await user.click(screen.getByRole("button", { name: "동영상 선택" }));
    await waitFor(() => {
      expect(screen.getByText("korean_sample.mp4")).toBeInTheDocument();
    });

    const runBtn = screen.getByRole("button", { name: "STT 자막 생성 실행" });
    expect(runBtn).toBeEnabled();
    await user.click(runBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "start_stt_job",
        expect.objectContaining({
          mediaPath: "C:\\videos\\korean_sample.mp4",
        }),
      );
    });

    // 백엔드에서 stt://completed 이벤트가 도착하면 감지 언어 표시 + Phase 4 자막 편집기에 자동 삽입
    const sttResult: SttRunResult = {
      mediaPath: "C:\\videos\\korean_sample.mp4",
      detectedLanguage: "ko",
      detectedLanguageLabel: "한국어 (ko)",
      segments: [
        {
          id: "stt-1",
          startMs: 1200,
          endMs: 3800,
          text: "안녕하세요, 자동 자막 테스트입니다.",
        },
        {
          id: "stt-2",
          startMs: 4200,
          endMs: 6500,
          text: "두 번째 문장입니다.",
        },
      ],
      vadEnabled: true,
      speechWindowsCount: 2,
      speechDurationMs: 4900,
      totalAudioMs: 12000,
      usedBackend: "cpu",
      fellBackToCpu: true,
      modelId: "whisper-large-v3-turbo-q8_0",
      configRecovered: false,
      configRecoveryNotes: [],
    };

    const sttHandler = listenCallbacks.get("stt://completed");
    expect(sttHandler).toBeDefined();
    act(() => {
      sttHandler?.({ payload: sttResult });
    });

    await waitFor(() => {
      expect(screen.getByTestId("stt-detected-language")).toHaveTextContent(
        "감지 언어: 한국어 (ko)",
      );
    });

    expect(screen.getByText("CPU 자동 폴백 적용")).toBeInTheDocument();
    expect(
      screen.getByDisplayValue("안녕하세요, 자동 자막 테스트입니다."),
    ).toBeInTheDocument();
    expect(
      screen.getByDisplayValue("두 번째 문장입니다."),
    ).toBeInTheDocument();
    expect(useSubtitleStore.getState().segments).toHaveLength(2);
    expect(
      screen.getByRole("button", { name: "자막 저장" }),
    ).toBeEnabled();
  });

  it("runs STT without a preview and shows the preview created in this workspace", async () => {
    const user = userEvent.setup();
    const media: MediaMetadata = {
      id: "media-ts",
      path: "C:\\videos\\sample.ts",
      fileName: "sample.ts",
      fileSizeBytes: 1000,
      containerFormat: "mpegts",
      durationSec: 20,
      width: 1280,
      height: 720,
      fps: 30,
      fpsRational: "30/1",
      videoCodec: "h264",
      hasAudio: false,
      audioStreams: [],
      keyframeTimestampsSec: [0],
      keyframesLoaded: true,
      playbackStrategy: "needs_proxy",
      proxyPlan: "remux_only",
      streamKey: "media-ts",
    };
    useMediaStore.setState({ items: [media], activeMediaId: media.id });
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "sample.ts" }));
    expect(
      screen.getByRole("button", { name: "STT 자막 생성 실행" }),
    ).toBeEnabled();
    expect(invokeMock).not.toHaveBeenCalledWith(
      "prepare_media_proxy",
      expect.anything(),
    );

    await user.click(screen.getByRole("button", { name: "미리보기 만들기" }));
    expect(invokeMock).toHaveBeenCalledWith(
      "prepare_media_proxy",
      expect.objectContaining({ mediaId: media.id }),
    );
    act(() =>
      listenCallbacks.get("media://updated")?.({
        payload: {
          ...media,
          playbackStrategy: "proxy_ready",
          streamKey: "proxy-media-ts",
        },
      }),
    );
    expect(document.querySelector("video")).toHaveAttribute(
      "src",
      "http://media.localhost/proxy-media-ts",
    );
  });
});
