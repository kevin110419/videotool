import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import { useAppStore } from "../stores/appStore";
import { useJobStore } from "../stores/jobStore";
import { useRuntimeStore } from "../stores/runtimeStore";
import { useSttStore } from "../stores/sttStore";
import { useSubtitleStore } from "../stores/subtitleStore";
import { useTranslateStore } from "../stores/translateStore";
import type { SttRunResult } from "../types/stt";
import type { TranslateRunResult } from "../types/translate";

const invokeMock = vi.fn();
const saveDialogMock = vi.hoisted(() => vi.fn());
const listenCallbacks = new Map<string, (event: { payload: unknown }) => void>();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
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
  open: vi.fn().mockResolvedValue("C:\\subtitles\\english_sample.srt"),
  save: saveDialogMock,
}));

describe("TranslateWorkspace independent workflow (Phase 7)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    saveDialogMock.mockReset().mockResolvedValue(null);
    listenCallbacks.clear();
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};

    useAppStore.setState({
      activeWorkspace: "translate",
      bootstrap: null,
      loading: false,
      error: null,
    });
    useJobStore.setState({
      job: null,
      cancelling: false,
      error: null,
    });
    useRuntimeStore.setState({
      status: null,
      loading: false,
      error: null,
    });
    useSttStore.getState().reset();
    useSubtitleStore.getState().reset();
    useTranslateStore.getState().reset();

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_bootstrap" || command === "reload_config") {
        return Promise.resolve({
          ok: true,
          data: {
            appVersion: "v0.7.0",
            dataDir: "C:\\Users\\test\\AppData\\Local\\videotool",
            dbPath:
              "C:\\Users\\test\\AppData\\Local\\videotool\\db\\videotool.sqlite",
            configPath:
              "C:\\Users\\test\\AppData\\Local\\videotool\\config\\config.toml",
            dbSchemaVersion: 2,
            config: {
              schemaVersion: 1,
              general: { defaultWorkspace: "translate", checkUpdatesOnStartup: false },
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
      if (command === "import_subtitle_file") {
        return Promise.resolve({
          ok: true,
          data: {
            format: "srt",
            sourcePath: "C:\\subtitles\\english_sample.srt",
            segments: [
              {
                id: "seg-1",
                startMs: 1000,
                endMs: 3200,
                text: "Hello world.",
              },
              {
                id: "seg-2",
                startMs: 3600,
                endMs: 6000,
                text: "Local LLM translation works.",
              },
            ],
          },
        });
      }
      if (command === "start_translate_job") {
        return Promise.resolve({
          ok: true,
          data: {
            jobId: "translate-job-1",
            name: "로컬 LLM 자막 번역 (english_sample.srt)",
            kind: "ai_inference",
            status: "running",
            progress: 15,
            stage: "로컬 LLM 서버(CPU)를 기동하고 모델을 적재하는 중...",
          },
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

  it("translates a standalone external SRT file, reflects translated segments in editor, and enables SRT export", async () => {
    const user = userEvent.setup();
    render(<App />);

    expect(
      screen.getByRole("heading", { name: "로컬 LLM 자막 번역 작업 영역" }),
    ).toBeInTheDocument();
    expect(screen.getByText("8192")).toBeInTheDocument();

    // 외부 SRT 불러오기 -> 원본 세그먼트 로드 확인
    await user.click(screen.getByRole("button", { name: "외부 SRT 불러오기" }));
    await waitFor(() => {
      expect(screen.getAllByText("english_sample.srt").length).toBeGreaterThanOrEqual(1);
    });

    const runBtn = screen.getByRole("button", { name: "로컬 LLM 번역 실행" });
    expect(runBtn).toBeEnabled();
    await user.click(runBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "start_translate_job",
        expect.objectContaining({
          source: "external_file",
          filePath: "C:\\subtitles\\english_sample.srt",
        }),
      );
    });

    const completed: TranslateRunResult = {
      source: "external_file",
      sourcePath: "C:\\subtitles\\english_sample.srt",
      targetLanguage: "ko",
      targetLanguageLabel: "한국어 (ko)",
      segments: [
        {
          id: "seg-1",
          startMs: 1000,
          endMs: 3200,
          text: "안녕하세요, 세상.",
        },
        {
          id: "seg-2",
          startMs: 3600,
          endMs: 6000,
          text: "로컬 LLM 번역이 동작합니다.",
        },
      ],
      originalCount: 2,
      chunkCount: 1,
      splitRetryCount: 1,
      usedBackend: "cpu",
      fellBackToCpu: true,
      modelId: "llm-qwen3.5-9b-q4_k_m",
    };

    const handler = listenCallbacks.get("translate://completed");
    expect(handler).toBeDefined();
    act(() => {
      handler?.({ payload: completed });
    });

    await waitFor(() => {
      expect(
        screen.getByTestId("translate-target-language"),
      ).toHaveTextContent("대상 언어: 한국어 (ko)");
    });

    expect(screen.getByText("CPU 자동 폴백 적용")).toBeInTheDocument();
    // 원문은 그대로 두고 번역문을 나란히 표시한다.
    expect(screen.getByLabelText("자막 #1 텍스트")).toHaveValue("Hello world.");
    expect(screen.getByLabelText("자막 #1 번역문")).toHaveValue(
      "안녕하세요, 세상.",
    );
    expect(
      screen.getByDisplayValue("로컬 LLM 번역이 동작합니다."),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "자막 저장" }),
    ).toBeEnabled();
  });

  it("translates STT-generated subtitles via the independent STT input path", async () => {
    const user = userEvent.setup();
    useSttStore.setState({
      lastResult: {
        mediaPath: "C:\\videos\\talk.mp4",
        detectedLanguage: "en",
        detectedLanguageLabel: "영어 (en)",
        segments: [
          {
            id: "stt-1",
            startMs: 400,
            endMs: 2100,
            text: "Generated by Whisper STT.",
          },
        ],
        vadEnabled: true,
        speechWindowsCount: 1,
        speechDurationMs: 1700,
        totalAudioMs: 5000,
        usedBackend: "cuda",
        fellBackToCpu: false,
        modelId: "whisper-large-v3-turbo-q8_0",
        configRecovered: false,
        configRecoveryNotes: [],
      },
    });

    render(<App />);

    await user.click(screen.getByRole("button", { name: "STT 생성 자막" }));
    expect(screen.getByText("STT 생성 자막 (영어 (en))")).toBeInTheDocument();

    const runBtn = screen.getByRole("button", { name: "로컬 LLM 번역 실행" });
    expect(runBtn).toBeEnabled();
    await user.click(runBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "start_translate_job",
        expect.objectContaining({
          source: "stt_subtitles",
          segments: [
            {
              id: "stt-1",
              startMs: 400,
              endMs: 2100,
              text: "Generated by Whisper STT.",
            },
          ],
        }),
      );
    });
  });

  it.each([
    {
      source: "stt_subtitles" as const,
      path: "C:\\videos\\talk.mp4",
      originalName: "talk.srt",
      translatedName: "talk_ko.srt",
    },
    {
      source: "external_file" as const,
      path: "C:\\subs\\talk.srt",
      originalName: "talk_edited.srt",
      translatedName: "talk_ko.srt",
    },
  ])(
    "translates the corrected text of $source, also on a second run, and suggests matching file names",
    async ({ source, path, originalName, translatedName }) => {
      const original = [{ id: "s1", startMs: 0, endMs: 900, text: "Helo." }];
      const corrected = [{ ...original[0], text: "Hello." }];
      const translated = [{ ...original[0], text: "안녕하세요." }];
      if (source === "stt_subtitles") {
        useSttStore.setState({
          lastResult: {
            mediaPath: path,
            segments: original,
          } as unknown as SttRunResult,
        });
      } else {
        useTranslateStore.setState({
          externalFilePath: path,
          externalSegments: original,
        });
      }
      useTranslateStore.getState().setInputSource(source);
      useSubtitleStore.getState().setSegments(original, path);
      useSubtitleStore.getState().updateSegmentText("s1", "Hello.");

      const sentSegments = () =>
        invokeMock.mock.calls
          .filter(([command]) => command === "start_translate_job")
          .map(([, args]) => (args as { segments: unknown }).segments);

      await useSubtitleStore.getState().exportToDialog();
      expect(saveDialogMock.mock.lastCall?.[0].defaultPath).toBe(originalName);

      await useTranslateStore.getState().runTranslate();
      expect(sentSegments()).toEqual([corrected]);

      useTranslateStore.getState().handleTranslateCompleted({
        source,
        sourcePath: path,
        targetLanguage: "ko",
        segments: translated,
      } as TranslateRunResult);
      const done = [{ ...corrected[0], translation: "안녕하세요." }];
      expect(useSubtitleStore.getState().segments).toEqual(done);
      await useSubtitleStore.getState().exportToDialog();
      expect(saveDialogMock.mock.lastCall?.[0].defaultPath).toBe(translatedName);

      // 두 번째 실행도 고친 원문을 번역해야 한다.
      await useTranslateStore.getState().runTranslate();
      expect(sentSegments()).toEqual([corrected, done]);
    },
  );

  it("saves each option at once and shows the size of a model that is not installed", async () => {
    const user = userEvent.setup();
    const answer = invokeMock.getMockImplementation()!;
    const asset = (id: string, version: string, installed: boolean) => ({
      id,
      component: "llm_model",
      version,
      downloadBytes: 2 * 1024 ** 3,
      installed: installed ? { version, diskBytes: 1 } : undefined,
      updateAvailable: false,
    });
    let bootstrap: { config: { translate: Record<string, unknown> } };
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "get_asset_overview") {
        return {
          ok: true,
          data: {
            assets: [
              asset("llm-qwen3.5-9b-q4_k_m", "9B", true),
              asset("llm-qwen3.5-4b-q4_k_m", "4B", false),
            ],
            partialBytes: 0,
          },
        };
      }
      if (command === "save_translate_settings") {
        Object.assign(bootstrap.config.translate, args.translate);
        return { ok: true, data: structuredClone(bootstrap) };
      }
      const response = await answer(command, args);
      if (command === "get_app_bootstrap") {
        bootstrap = structuredClone(response.data);
      }
      return response;
    });
    render(<App />);

    await user.selectOptions(await screen.findByLabelText("번역 모델"), "4B (2.00 GiB)");
    expect(await screen.findByText(/다음 번역 실행 시 다운로드합니다/)).toBeInTheDocument();
    await user.selectOptions(screen.getByLabelText("대상 언어"), "일본어");
    await user.selectOptions(screen.getByLabelText("번역 스타일"), "격식체");
    const lineChars = () => screen.getByLabelText(/한 줄 권장 글자 수/);
    await user.type(lineChars(), "5");
    await user.tab();
    await user.clear(lineChars());
    await user.type(lineChars(), "13");
    await user.tab();

    expect(
      invokeMock.mock.calls
        .filter(([command]) => command === "save_translate_settings")
        .map(([, args]) => args.translate),
    ).toEqual([
      { model: "llm-qwen3.5-4b-q4_k_m" },
      { targetLanguage: "ja" },
      { style: "formal" },
      { maxLineChars: 13 },
    ]);
  });

  it("does not start a translation when a subtitle text is empty", async () => {
    const segments = [{ id: "s1", startMs: 0, endMs: 900, text: "Hello." }];
    useTranslateStore.setState({
      externalFilePath: "C:\\subs\\talk.srt",
      externalSegments: segments,
    });
    useSubtitleStore.getState().setSegments(segments, "C:\\subs\\talk.srt");
    useSubtitleStore.getState().updateSegmentText("s1", " ");

    await useTranslateStore.getState().runTranslate();

    expect(useTranslateStore.getState().error).toContain("자막 #1");
    expect(
      invokeMock.mock.calls.some(([command]) => command === "start_translate_job"),
    ).toBe(false);
  });
});
