import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import { useAppStore } from "../stores/appStore";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { useRuntimeStore } from "../stores/runtimeStore";
import { useSttStore } from "../stores/sttStore";
import { useSubtitleStore } from "../stores/subtitleStore";
import { useTimelineStore } from "../stores/timelineStore";
import { useTranslateStore } from "../stores/translateStore";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
  Channel: class MockChannel<T> {
    onmessage: ((message: T) => void) | null = null;
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn().mockResolvedValue(null),
  save: vi.fn().mockResolvedValue(null),
}));

describe("Phase 8 release UI and independent workflows regression", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    useAppStore.setState({
      activeWorkspace: "edit",
      bootstrap: null,
      loading: false,
      error: null,
    });
    useJobStore.setState({ job: null, cancelling: false, error: null });
    useRuntimeStore.setState({ status: null, loading: false, error: null });
    useMediaStore.setState({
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
    useTimelineStore.setState({
      clips: [],
      selectedClipId: null,
      markMediaId: null,
      markInSec: null,
      markOutSec: null,
      checkingCompatibility: false,
      pendingReencodeConfirm: null,
      lastExportResult: null,
      exportError: null,
    });
    useSubtitleStore.setState({
      segments: [],
      selectedSegmentId: null,
      sourcePath: null,
      loading: false,
      exporting: false,
      lastExportResult: null,
      error: null,
    });
    useSttStore.setState({
      selectedMediaPath: null,
      selectedFileName: null,
      running: false,
      lastResult: null,
      error: null,
    });
    useTranslateStore.setState({
      inputSource: "external_file",
      externalFilePath: null,
      externalSegments: [],
      running: false,
      lastResult: null,
      error: null,
    });
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("exposes the release shell without debug shortcut buttons and switches across all 3 independent workflows", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_bootstrap") {
        return Promise.resolve({
          ok: true,
          data: {
            appVersion: "v9.8.7",
            dataDir: "C:\\Users\\test\\AppData\\Local\\videotool",
            dbPath:
              "C:\\Users\\test\\AppData\\Local\\videotool\\db\\videotool.sqlite",
            configPath:
              "C:\\Users\\test\\AppData\\Local\\videotool\\config\\config.toml",
            dbSchemaVersion: 2,
            config: {
              schemaVersion: 1,
              general: { defaultWorkspace: "edit", checkUpdatesOnStartup: false },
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
      if (command === "check_ffmpeg_status") {
        return Promise.resolve({
          ok: true,
          data: {
            installed: true,
            source: "app_runtime",
            ffmpegPath: "C:\\runtimes\\ffmpeg.exe",
            ffprobePath: "C:\\runtimes\\ffprobe.exe",
            installDir: "C:\\runtimes",
          },
        });
      }
      if (command === "list_media_items") {
        return Promise.resolve({ ok: true, data: [] });
      }
      if (command === "get_current_job") {
        return Promise.resolve({ ok: true, data: null });
      }
      if (command === "get_runtime_status") {
        return Promise.resolve({
          ok: true,
          data: {
            hardware: {
              os: "windows",
              arch: "x86_64",
              cpu: {
                brand: "Test CPU",
                physicalCores: 8,
                logicalCores: 16,
                simdFeatures: ["AVX2"],
              },
              totalMemoryBytes: 32 * 1024 * 1024 * 1024,
              gpus: [],
              drivers: {
                cudaAvailable: false,
                vulkanAvailable: false,
                rocmAvailable: false,
              },
              availableBackends: ["cpu"],
              recommendedBackend: "cpu",
              selectionReason: "CPU 폴백",
            },
            activeBackend: "cpu",
            manifestSource: "built-in",
          },
        });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<App />);

    await waitFor(() => {
      expect(screen.getByText("v9.8.7")).toBeInTheDocument();
    });

    // 최초 릴리즈 UI에는 개발용 모의 작업 및 강제 OOM 점검 버튼이 노출되지 않아야 한다.
    expect(
      screen.queryByRole("button", { name: "모의 작업 실행" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "CPU 폴백 점검" }),
    ).not.toBeInTheDocument();

    // 1) 동영상 편집 독립 워크플로우
    expect(
      screen.getByRole("heading", { name: "동영상 편집 작업 영역" }),
    ).toBeInTheDocument();

    // 2) STT 자막 독립 워크플로우
    await user.click(screen.getByRole("tab", { name: "STT 자막" }));
    expect(
      screen.getByRole("heading", { name: "STT 자동 자막 생성 작업 영역" }),
    ).toBeInTheDocument();

    // 3) 자막 번역 독립 워크플로우 (편집/STT 없이 단독 진입)
    await user.click(screen.getByRole("tab", { name: "자막 번역" }));
    expect(
      screen.getByRole("heading", { name: "로컬 LLM 자막 번역 작업 영역" }),
    ).toBeInTheDocument();
  });
});
