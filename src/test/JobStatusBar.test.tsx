import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { JobStatusBar } from "../components/JobStatusBar";
import { useJobStore } from "../stores/jobStore";
import type { JobSnapshot } from "../types/jobs";

const invokeMock = vi.fn();
let progressListener: ((event: { payload: JobSnapshot }) => void) | null = null;

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
  Channel: class MockChannel<T> {
    onmessage: ((message: T) => void) | null = null;
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(
    async (
      _eventName: string,
      cb: (event: { payload: JobSnapshot }) => void,
    ) => {
      progressListener = cb;
      return () => {
        progressListener = null;
      };
    },
  ),
}));

describe("JobStatusBar", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    progressListener = null;
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    useJobStore.setState({
      job: null,
      cancelling: false,
      error: null,
    });
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("updates progress bar, stage label, and cancel flow from live events", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_current_job") {
        return Promise.resolve({ ok: true, data: null });
      }
      if (command === "cancel_current_job") {
        return Promise.resolve({ ok: true, data: "job-1" });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<JobStatusBar />);

    const cancelButton = screen.getByRole("button", { name: "작업 취소" });
    expect(cancelButton).toBeDisabled();

    await waitFor(() => {
      expect(progressListener).not.toBeNull();
    });

    act(() => {
      progressListener?.({
        payload: {
          jobId: "job-1",
          name: "모의 작업 (하위 프로세스 포함)",
          kind: "general",
          status: "running",
          progress: 45,
          stage: "2단계: 백그라운드 처리 실행 중...",
        },
      });
    });

    expect(screen.getByText("실행 중")).toBeInTheDocument();
    expect(screen.getByText("45%")).toBeInTheDocument();
    expect(
      screen.getByText("2단계: 백그라운드 처리 실행 중..."),
    ).toBeInTheDocument();
    expect(screen.getByRole("progressbar")).toHaveAttribute("value", "45");
    expect(cancelButton).toBeEnabled();

    await user.click(cancelButton);
    expect(invokeMock).toHaveBeenCalledWith("cancel_current_job", undefined);

    act(() => {
      progressListener?.({
        payload: {
          jobId: "job-1",
          name: "모의 작업 (하위 프로세스 포함)",
          kind: "general",
          status: "cancelled",
          progress: 45,
          stage: "작업이 취소되었습니다.",
          message: "임시 파일과 하위 프로세스를 정리했습니다.",
        },
      });
    });

    expect(screen.getByText("취소됨")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent(
      "임시 파일과 하위 프로세스를 정리했습니다.",
    );
    expect(screen.getByRole("button", { name: "작업 취소" })).toBeDisabled();
  });

  it("pauses and resumes only while a file is being downloaded", async () => {
    const user = userEvent.setup();
    invokeMock.mockResolvedValue({ ok: true, data: null });
    render(<JobStatusBar />);
    await waitFor(() => {
      expect(progressListener).not.toBeNull();
    });
    const emit = (downloadPaused?: boolean) =>
      act(() => {
        progressListener?.({
          payload: {
            jobId: "job-3",
            name: "다운로드",
            kind: "general",
            status: "running",
            progress: 30,
            stage: "모델 다운로드 중...",
            downloadPaused,
          },
        });
      });

    emit(undefined);
    expect(
      screen.queryByRole("button", { name: "일시정지" }),
    ).not.toBeInTheDocument();

    emit(false);
    await user.click(screen.getByRole("button", { name: "일시정지" }));
    expect(invokeMock).toHaveBeenLastCalledWith("set_download_paused", {
      paused: true,
    });

    emit(true);
    await user.click(screen.getByRole("button", { name: "이어받기" }));
    expect(invokeMock).toHaveBeenLastCalledWith("set_download_paused", {
      paused: false,
    });
  });

  it("displays an alert when cancellation IPC fails", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_current_job") {
        return Promise.resolve({
          ok: true,
          data: {
            jobId: "job-2",
            name: "AI 추론 작업",
            kind: "ai_inference",
            status: "running",
            progress: 20,
            stage: "추론 중...",
          },
        });
      }
      if (command === "cancel_current_job") {
        return Promise.resolve({
          ok: false,
          error: {
            code: "JOB_NOT_ACTIVE",
            message: "현재 실행 중인 작업이 없습니다.",
          },
        });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<JobStatusBar />);

    await waitFor(() => {
      expect(screen.getByText("AI 추론 작업")).toBeInTheDocument();
    });

    await user.click(screen.getByRole("button", { name: "작업 취소" }));

    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(
        "현재 실행 중인 작업이 없습니다.",
      );
    });
  });
});
