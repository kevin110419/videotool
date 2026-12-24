import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  RuntimeFallbackNotice,
  RuntimeStatusPanel,
} from "../components/RuntimeStatusPanel";
import { useRuntimeStore } from "../stores/runtimeStore";
import type { FallbackEvent, RuntimeStatusSnapshot } from "../types/runtime";

const invokeMock = vi.fn();
let fallbackListener: ((event: { payload: FallbackEvent }) => void) | null =
  null;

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
      cb: (event: { payload: FallbackEvent }) => void,
    ) => {
      fallbackListener = cb;
      return () => {
        fallbackListener = null;
      };
    },
  ),
}));

const BASE_STATUS: RuntimeStatusSnapshot = {
  hardware: {
    os: "windows",
    arch: "x86_64",
    cpu: {
      brand: "AMD Ryzen 7 7800X3D",
      physicalCores: 8,
      logicalCores: 16,
      simdFeatures: ["AVX2", "AVX-512"],
    },
    totalMemoryBytes: 32 * 1024 * 1024 * 1024,
    gpus: [
      {
        name: "NVIDIA GeForce RTX 4070",
        vendor: "nvidia",
        vendorId: 0x10de,
        vramBytes: 12 * 1024 * 1024 * 1024,
        isSoftware: false,
      },
    ],
    drivers: {
      cudaAvailable: true,
      vulkanAvailable: true,
      rocmAvailable: false,
    },
    availableBackends: ["cuda", "vulkan", "cpu"],
    recommendedBackend: "cuda",
    selectionReason:
      "NVIDIA GPU와 CUDA 드라이버(nvcuda.dll)가 감지되어 CUDA 백엔드를 권장합니다.",
  },
  activeBackend: "cuda",
  installedAssets: [
    {
      assetId: "whisper-cuda-windows-x86_64",
      kind: "runtime",
      component: "whisper",
      backend: "cuda",
      version: "1.7.4",
      sha256: "a".repeat(64),
      sizeBytes: 42 * 1024 * 1024,
      installDir: "C:\\Users\\test\\AppData\\Local\\videotool\\runtimes\\whisper\\cuda",
      entrypointPath:
        "C:\\Users\\test\\AppData\\Local\\videotool\\runtimes\\whisper\\cuda\\whisper-cli.exe",
      installedAt: "2026-12-19T12:00:00Z",
    },
  ],
  manifestSource: "built-in",
};

describe("RuntimeStatusPanel", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    fallbackListener = null;
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    useRuntimeStore.setState({
      status: null,
      loading: false,
      error: null,
    });
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("renders detected hardware, recommended backend, and installed offline assets", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_runtime_status") {
        return Promise.resolve({ ok: true, data: BASE_STATUS });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<RuntimeStatusPanel />);

    await waitFor(() => {
      expect(screen.getByText(/NVIDIA GeForce RTX 4070/)).toBeInTheDocument();
    });

    expect(screen.getByText(/AMD Ryzen 7 7800X3D/)).toBeInTheDocument();
    expect(screen.getByText("CUDA (NVIDIA)")).toBeInTheDocument();
    expect(
      screen.getByText(/whisper-cuda-windows-x86_64/),
    ).toBeInTheDocument();
  });

  it("displays CPU fallback alert with cause details and allows dismissal", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_runtime_status") {
        return Promise.resolve({ ok: true, data: BASE_STATUS });
      }
      if (command === "dismiss_fallback_notice") {
        return Promise.resolve({ ok: true, data: true });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<RuntimeFallbackNotice />);

    await waitFor(() => {
      expect(fallbackListener).not.toBeNull();
    });

    act(() => {
      fallbackListener?.({
        payload: {
          fromBackend: "cuda",
          toBackend: "cpu",
          failureKind: "vram_oom",
          userMessage:
            "CUDA (NVIDIA) 실행 중 VRAM이 부족하여(OOM) CPU 백엔드로 자동 전환했습니다.",
          technicalDetail: "cudaErrorMemoryAllocation: out of memory",
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(
        "CUDA (NVIDIA) 실행 중 VRAM이 부족하여(OOM) CPU 백엔드로 자동 전환했습니다.",
      );
    });

    expect(screen.getByRole("alert")).toHaveTextContent("VRAM 부족 (OOM)");
    expect(
      screen.getByText("cudaErrorMemoryAllocation: out of memory"),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "안내 닫기" }));

    await waitFor(() => {
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    });
    expect(invokeMock).toHaveBeenCalledWith("dismiss_fallback_notice", undefined);
  });

  it("reacts to live runtime://fallback backend events", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_runtime_status") {
        return Promise.resolve({ ok: true, data: BASE_STATUS });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<RuntimeFallbackNotice />);

    await waitFor(() => {
      expect(fallbackListener).not.toBeNull();
    });

    act(() => {
      fallbackListener?.({
        payload: {
          fromBackend: "vulkan",
          toBackend: "cpu",
          failureKind: "driver_incompatible",
          userMessage:
            "Vulkan (GPU) 드라이버가 현재 런타임과 호환되지 않아 CPU 백엔드로 자동 전환했습니다.",
          technicalDetail: "VK_ERROR_INCOMPATIBLE_DRIVER",
        },
      });
    });

    expect(screen.getByRole("alert")).toHaveTextContent("드라이버 미호환");
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Vulkan (GPU) 드라이버가 현재 런타임과 호환되지 않아 CPU 백엔드로 자동 전환했습니다.",
    );
  });

  it.each([
    { failureKind: "runtime_missing" as const, activeBackend: "cuda" },
    { failureKind: "vram_oom" as const, activeBackend: "cpu" },
  ])(
    "shows $activeBackend as the active backend after $failureKind",
    ({ failureKind, activeBackend }) => {
      useRuntimeStore.setState({ status: BASE_STATUS });
      useRuntimeStore.getState().applyFallbackEvent({
        fromBackend: "cuda",
        toBackend: "cpu",
        failureKind,
        userMessage: "",
        technicalDetail: "",
      });
      expect(useRuntimeStore.getState().status?.activeBackend).toBe(activeBackend);
    },
  );
});
