import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import { useAppStore } from "../stores/appStore";
import { useJobStore } from "../stores/jobStore";
import { useRuntimeStore } from "../stores/runtimeStore";
import type { RuntimeStatusSnapshot } from "../types/runtime";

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

describe("WorkspaceShell and IPC integration", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    useAppStore.setState({
      activeWorkspace: "edit",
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
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("switches between edit, stt, translate, and settings tabs without error", async () => {
    const user = userEvent.setup();
    render(<App />);

    expect(
      screen.getByRole("heading", { name: "동영상 편집 작업 영역" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "STT 자막" }));
    expect(
      screen.getByRole("heading", { name: "STT 자동 자막 생성 작업 영역" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "자막 번역" }));
    expect(
      screen.getByRole("heading", { name: "로컬 LLM 자막 번역 작업 영역" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "동영상 편집" }));
    expect(
      screen.getByRole("heading", { name: "동영상 편집 작업 영역" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { name: "로컬 환경" }),
    ).not.toBeInTheDocument();

    // 사이드바를 접어도 아이콘으로 탭을 바꿀 수 있다.
    await user.click(screen.getByRole("button", { name: "메뉴 접기" }));
    expect(screen.getByRole("button", { name: "메뉴 펼치기" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    await user.click(screen.getByRole("tab", { name: "설정" }));
    expect(
      screen.getByRole("heading", { name: "로컬 환경" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", {
        name: "하드웨어 가속 백엔드",
      }),
    ).toBeInTheDocument();
  });

  it("renders bootstrap paths and config recovery notice from Tauri IPC", async () => {
    const user = userEvent.setup();
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_bootstrap") {
        return Promise.resolve({
          ok: true,
          data: {
            appVersion: "v0.2.0",
            dataDir: "C:\\Users\\test\\AppData\\Local\\videotool",
            dbPath:
              "C:\\Users\\test\\AppData\\Local\\videotool\\db\\videotool.sqlite",
            configPath:
              "C:\\Users\\test\\AppData\\Local\\videotool\\config\\config.toml",
            dbSchemaVersion: 1,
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
            configRecovered: true,
            configRecoveryNotes: [
              "vad.threshold 값이 허용 범위를 벗어나 복구했습니다.",
            ],
          },
        });
      }
      if (command === "get_current_job") {
        return Promise.resolve({ ok: true, data: null });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<App />);

    await waitFor(() => {
      expect(
        screen.getByRole("heading", { name: "STT 자동 자막 생성 작업 영역" }),
      ).toBeInTheDocument();
    });
    expect(screen.getByRole("status")).toHaveTextContent(
      "vad.threshold 값이 허용 범위를 벗어나 복구했습니다.",
    );

    await user.click(screen.getByRole("tab", { name: "설정" }));
    expect(
      screen.getByText("C:\\Users\\test\\AppData\\Local\\videotool"),
    ).toBeInTheDocument();
  });

  it("shows the CPU fallback notice outside the settings tab", () => {
    useRuntimeStore.setState({
      status: {
        lastFallback: {
          fromBackend: "cuda",
          toBackend: "cpu",
          failureKind: "vram_oom",
          userMessage: "CPU 백엔드로 자동 전환했습니다.",
          technicalDetail: "",
        },
      } as RuntimeStatusSnapshot,
    });
    render(<App />);

    expect(
      screen.getByRole("heading", { name: "동영상 편집 작업 영역" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "CPU 백엔드로 자동 전환했습니다.",
    );
  });

  it("surfaces common IPC error responses in an alert region", async () => {
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_bootstrap") {
        return Promise.resolve({
          ok: false,
          error: {
            code: "DB_READ_FAILED",
            message: "데이터베이스 상태를 확인할 수 없습니다.",
          },
        });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<App />);

    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(
        "데이터베이스 상태를 확인할 수 없습니다.",
      );
    });
  });
});
