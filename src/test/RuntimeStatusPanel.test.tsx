import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  RuntimeFallbackNotice,
  RuntimeStatusPanel,
} from "../components/RuntimeStatusPanel";
import { useRuntimeStore } from "../stores/runtimeStore";
import type {
  BackendKind,
  FallbackEvent,
  RuntimeStatusSnapshot,
} from "../types/runtime";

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
    devices: [
      {
        backend: "cuda",
        name: "NVIDIA GeForce RTX 4070",
        index: 0,
        integrated: false,
      },
      {
        backend: "vulkan",
        name: "AMD Radeon Graphics",
        index: 0,
        integrated: true,
      },
      {
        backend: "vulkan",
        name: "NVIDIA GeForce RTX 4070",
        index: 1,
        integrated: false,
      },
    ],
  },
  activeBackend: "cuda",
  manifestSource: "built-in",
  cpuOnly: [{ component: "whisper", backend: "vulkan" }],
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

  it("renders detected hardware and recommended backend", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_runtime_status") {
        return Promise.resolve({ ok: true, data: BASE_STATUS });
      }
      return Promise.resolve({ ok: true, data: null });
    });

    render(<RuntimeStatusPanel />);

    await waitFor(() => {
      expect(
        screen.getByText(/NVIDIA GeForce RTX 4070/, { selector: "li" }),
      ).toBeInTheDocument();
    });

    expect(screen.getByText(/AMD Ryzen 7 7800X3D/)).toBeInTheDocument();
    expect(
      screen.getByText("CUDA (NVIDIA)", { selector: "dd" }),
    ).toBeInTheDocument();
  });

  it("lets the user pick a backend and one of the GPUs that backend can use", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation(
      (
        command: string,
        args?: { backend: BackendKind | null; gpu: string | null },
      ) =>
        Promise.resolve({
          ok: true,
          data:
            command === "set_runtime_selection"
              ? {
                  ...BASE_STATUS,
                  activeBackend: args?.backend ?? "cuda",
                  selectedBackend: args?.backend ?? undefined,
                  selectedGpu: args?.gpu ?? undefined,
                }
              : BASE_STATUS,
        }),
    );

    render(<RuntimeStatusPanel />);
    const backend = await screen.findByLabelText("사용할 백엔드");
    const gpu = screen.getByLabelText("사용할 GPU");
    const lastSelection = () =>
      invokeMock.mock.calls
        .filter(([command]) => command === "set_runtime_selection")
        .at(-1)?.[1];

    expect(backend).toHaveDisplayValue("자동 (권장: CUDA (NVIDIA))");
    expect(
      screen.getByText(/앱에 포함된 Vulkan 실행 파일로 실행됩니다/),
    ).toBeInTheDocument();
    expect(within(gpu).queryByText(/AMD Radeon/)).not.toBeInTheDocument();

    await user.selectOptions(gpu, "NVIDIA GeForce RTX 4070");
    await user.selectOptions(backend, "vulkan");
    expect(lastSelection()).toEqual({
      backend: "vulkan",
      gpu: "NVIDIA GeForce RTX 4070",
    });
    expect(screen.getByText(/STT 기능은 CPU로 실행됩니다/)).toBeInTheDocument();

    await user.selectOptions(gpu, "AMD Radeon Graphics");
    expect(gpu).toHaveDisplayValue("AMD Radeon Graphics (내장)");

    // CUDA에서 쓸 수 없는 GPU는 자동 선택으로 되돌린다.
    await user.selectOptions(backend, "cuda");
    expect(lastSelection()).toEqual({ backend: "cuda", gpu: null });

    await user.selectOptions(backend, "cpu");
    expect(gpu).toBeDisabled();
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
    { failureKind: "runtime_missing", fromBackend: "cuda", activeBackend: "cuda" },
    { failureKind: "vram_oom", fromBackend: "cuda", activeBackend: "cpu" },
    // STT만 Vulkan으로 실행하다 실패한 경우
    { failureKind: "vram_oom", fromBackend: "vulkan", activeBackend: "cuda" },
  ] as const)(
    "shows $activeBackend as the active backend after $failureKind on $fromBackend",
    ({ failureKind, fromBackend, activeBackend }) => {
      useRuntimeStore.setState({ status: BASE_STATUS });
      useRuntimeStore.getState().applyFallbackEvent({
        fromBackend,
        toBackend: "cpu",
        failureKind,
        userMessage: "",
        technicalDetail: "",
      });
      expect(useRuntimeStore.getState().status?.activeBackend).toBe(activeBackend);
    },
  );
});
