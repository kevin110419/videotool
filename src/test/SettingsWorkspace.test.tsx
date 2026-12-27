import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SettingsWorkspace } from "../components/SettingsWorkspace";
import { useAppStore } from "../stores/appStore";
import { useAssetStore } from "../stores/assetStore";
import { useJobStore } from "../stores/jobStore";
import type { AppBootstrap, AppConfig } from "../types/ipc";
import type { AssetOverview } from "../types/runtime";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
  Channel: class MockChannel<T> {
    onmessage: ((message: T) => void) | null = null;
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => undefined),
}));

const GIB = 1024 * 1024 * 1024;

const DEFAULT_CONFIG: AppConfig = {
  schemaVersion: 1,
  general: { defaultWorkspace: "edit", checkUpdatesOnStartup: false },
  media: { ffmpegDir: "" },
  vad: {
    enabled: true,
    threshold: 0.5,
    minSpeechMs: 250,
    minSilenceMs: 500,
    speechPadMs: 200,
    maxSpeechS: 30,
  },
  whisper: {
    model: "turbo",
    language: "auto",
    threads: 0,
    beamSize: 5,
    bestOf: 5,
    temperature: 0,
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
  export: {
    mode: "lossless",
    codec: "h264",
    encoder: "software",
    rateControl: "quality",
    h264Quality: 21,
    av1Quality: 32,
    bitrateMbps: 10,
    fileNamePattern: "{원본명}_cut_{순번}",
  },
  runtime: { manifestUrl: "" },
};

const OVERVIEW: AssetOverview = {
  assets: [
    {
      id: "llama-cuda",
      component: "llama",
      backend: "cuda",
      version: "cuda13.5",
      downloadBytes: 2 * GIB,
      installed: { version: "cuda12.4", diskBytes: GIB },
      updateAvailable: true,
    },
    {
      id: "turbo",
      component: "whisper_model",
      version: "large-v3-turbo-q8_0",
      downloadBytes: GIB,
      installed: { version: "large-v3-turbo-q8_0", diskBytes: GIB },
      updateAvailable: false,
    },
    {
      id: "small",
      component: "whisper_model",
      version: "small-q8_0",
      downloadBytes: GIB / 4,
      updateAvailable: false,
    },
  ],
  partialBytes: 3 * 1024 * 1024,
  freeBytes: 50 * GIB,
};

describe("SettingsWorkspace", () => {
  let config: AppConfig;

  beforeEach(() => {
    invokeMock.mockReset();
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    config = {
      ...DEFAULT_CONFIG,
      vad: { ...DEFAULT_CONFIG.vad, threshold: 0.7 },
    };
    const bootstrap = (): AppBootstrap => ({
      appVersion: "v1.3.0",
      dataDir: "data",
      dbPath: "db",
      configPath: "config.toml",
      dbSchemaVersion: 1,
      config,
      defaultConfig: DEFAULT_CONFIG,
      configRecovered: false,
      configRecoveryNotes: [],
    });
    useAppStore.setState({
      bootstrap: bootstrap(),
      loading: false,
      error: null,
    });
    useAssetStore.setState({ overview: null, error: null });
    useJobStore.setState({ job: null, cancelling: false, error: null });

    invokeMock.mockImplementation(
      (command: string, args?: Record<string, unknown>) => {
        switch (command) {
          case "get_asset_overview":
            return Promise.resolve({ ok: true, data: OVERVIEW });
          case "save_stt_settings":
            config = {
              ...config,
              vad: { ...config.vad, ...(args?.vad as object) },
              whisper: { ...config.whisper, ...(args?.whisper as object) },
            };
            return Promise.resolve({ ok: true, data: bootstrap() });
          case "delete_asset":
            return Promise.resolve({
              ok: true,
              data: {
                ...OVERVIEW,
                assets: OVERVIEW.assets.filter((a) => a.id !== args?.assetId),
              },
            });
          case "start_asset_install":
            return Promise.resolve({
              ok: true,
              data: {
                jobId: "install",
                name: "다운로드",
                kind: "general",
                status: "running",
                progress: 0,
                stage: "시작",
              },
            });
          default:
            return Promise.resolve({ ok: true, data: null });
        }
      },
    );
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  const lastArgs = (command: string) =>
    invokeMock.mock.calls.filter(([name]) => name === command).at(-1)?.[1];

  it("saves the model and language at once and shows what will be downloaded", async () => {
    const user = userEvent.setup();
    render(<SettingsWorkspace />);

    const model = screen.getByLabelText("Whisper 모델");
    await screen.findByRole("option", { name: /large-v3-turbo.*설치됨/ });
    // 저장하지 않은 파라미터는 모델을 바꿔도 저장되지 않고 입력란에 남는다.
    const beam = screen.getByRole("spinbutton", { name: /빔 탐색 크기/ });
    await user.clear(beam);
    await user.type(beam, "8");

    await user.selectOptions(model, "small");
    expect(lastArgs("save_stt_settings")).toEqual({
      vad: {},
      whisper: { model: "small" },
    });
    expect(beam).toHaveValue(8);
    expect(
      screen.getByText(/파일 크기 256.0 MiB, 디스크 여유 공간 50.00 GiB/),
    ).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("원본 언어"), "ko");
    await user.click(screen.getByRole("button", { name: "파라미터 저장" }));
    // 화면에 표시된 이전 값이 직접 편집한 설정 파일을 덮어쓰지 않도록 바꾼 항목만 보낸다.
    expect(lastArgs("save_stt_settings")).toEqual({
      vad: {},
      whisper: { beamSize: 8 },
    });

    await user.click(screen.getByRole("button", { name: "지금 다운로드" }));
    expect(lastArgs("start_asset_install")).toMatchObject({ assetId: "small" });
  });

  it("rejects values outside the allowed range and restores the defaults", async () => {
    const user = userEvent.setup();
    render(<SettingsWorkspace />);
    const threshold = screen.getByRole("spinbutton", {
      name: /발화 판정 임계값/,
    });
    const save = screen.getByRole("button", { name: "파라미터 저장" });

    await user.clear(threshold);
    await user.click(save);
    await user.type(threshold, "2");
    await user.click(save);
    expect(lastArgs("save_stt_settings")).toBeUndefined();

    // VAD를 꺼도 잘못된 입력을 검사한다.
    await user.click(screen.getByRole("checkbox", { name: /VAD 사용/ }));
    await user.click(save);
    expect(lastArgs("save_stt_settings")).toBeUndefined();

    await user.click(screen.getByRole("button", { name: "기본값 입력" }));
    await user.click(screen.getByRole("checkbox", { name: /VAD 사용/ }));
    await user.click(save);
    expect(lastArgs("save_stt_settings")).toEqual({
      vad: { enabled: false, threshold: 0.5 },
      whisper: {},
    });
  });

  it("updates and deletes installed files, but not while a job is running", async () => {
    const user = userEvent.setup();
    render(<SettingsWorkspace />);
    const panel = within(
      screen.getByRole("region", { name: "다운로드한 실행 파일과 모델" }),
    );

    expect(
      await panel.findByText(/사용 중 2.00 GiB · 디스크 여유 공간 50.00 GiB/),
    ).toBeInTheDocument();
    expect(panel.queryByText("small")).not.toBeInTheDocument();

    await user.click(panel.getByRole("button", { name: "turbo 삭제" }));
    expect(lastArgs("delete_asset")).toBeUndefined();
    await user.click(panel.getByRole("button", { name: "확인" }));
    expect(lastArgs("delete_asset")).toEqual({ assetId: "turbo" });
    await waitFor(() => {
      expect(panel.queryByText("turbo")).not.toBeInTheDocument();
    });

    await user.click(panel.getByRole("button", { name: "업데이트" }));
    expect(lastArgs("start_asset_install")).toMatchObject({
      assetId: "llama-cuda",
    });
    await waitFor(() => {
      expect(
        panel.getByRole("button", { name: "llama-cuda 삭제" }),
      ).toBeDisabled();
    });
  });
});
