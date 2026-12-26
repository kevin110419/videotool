import { useEffect } from "react";
import { subscribeRuntimeFallback } from "../services/runtime";
import { useRuntimeStore } from "../stores/runtimeStore";
import type {
  BackendFailureKind,
  BackendKind,
  RuntimeStatusSnapshot,
} from "../types/runtime";
import { SELECT_CLASS } from "./ModelSelect";

const BACKEND_LABELS: Record<BackendKind, string> = {
  cuda: "CUDA (NVIDIA)",
  vulkan: "Vulkan (GPU)",
  rocm: "ROCm (AMD)",
  cpu: "CPU (Fallback)",
};

const FAILURE_LABELS: Record<BackendFailureKind, string> = {
  init_failed: "초기화 실패",
  driver_incompatible: "드라이버 미호환",
  vram_oom: "VRAM 부족 (OOM)",
  runtime_missing: "런타임 미설치",
  process_crash: "프로세스 비정상 종료",
};

function formatGiB(bytes: number): string {
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GiB`;
}

/** GPU 실행 실패를 어느 탭에서든 알 수 있도록 설정 탭 밖에 항상 표시한다. */
export function RuntimeFallbackNotice() {
  const fallback = useRuntimeStore((s) => s.status?.lastFallback);
  const loadRuntimeStatus = useRuntimeStore((s) => s.loadRuntimeStatus);
  const applyFallbackEvent = useRuntimeStore((s) => s.applyFallbackEvent);
  const dismissFallback = useRuntimeStore((s) => s.dismissFallback);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;

    void loadRuntimeStatus();
    void subscribeRuntimeFallback((event) => {
      if (active) {
        applyFallbackEvent(event);
      }
    }).then((fn) => {
      if (active) {
        unlisten = fn;
      } else {
        fn();
      }
    });

    return () => {
      active = false;
      unlisten?.();
    };
  }, [applyFallbackEvent, loadRuntimeStatus]);

  if (!fallback) {
    return null;
  }

  return (
    <div
      role="alert"
      className="rounded-lg border border-amber-700/80 bg-amber-950/40 px-4 py-3 text-xs text-amber-100"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="space-y-1">
          <p className="font-semibold text-amber-200">
            CPU 백엔드 자동 폴백 적용 ({FAILURE_LABELS[fallback.failureKind]})
          </p>
          <p>{fallback.userMessage}</p>
          <p className="text-amber-200/80">
            전환 경로: {BACKEND_LABELS[fallback.fromBackend]} →{" "}
            {BACKEND_LABELS[fallback.toBackend]}
          </p>
        </div>
        <button
          type="button"
          onClick={() => void dismissFallback()}
          className="min-h-7 shrink-0 rounded border border-amber-700/80 bg-amber-900/40 px-2.5 py-1 text-xs font-medium text-amber-100 hover:bg-amber-900/70 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
        >
          안내 닫기
        </button>
      </div>
      {fallback.technicalDetail && (
        <details className="mt-2">
          <summary className="cursor-pointer text-xs text-amber-200/90 hover:text-amber-100">
            상세 오류 정보 보기
          </summary>
          <p className="mt-1.5 break-all rounded bg-zinc-950/70 p-2 font-mono text-[11px] text-amber-100/90">
            {fallback.technicalDetail}
          </p>
        </details>
      )}
    </div>
  );
}

function RuntimeSelection({ status }: { status: RuntimeStatusSnapshot }) {
  const loading = useRuntimeStore((s) => s.loading);
  const selectRuntime = useRuntimeStore((s) => s.selectRuntime);

  const { availableBackends, recommendedBackend, devices } = status.hardware;
  const devicesOf = (backend: BackendKind) =>
    devices.filter((device) => device.backend === backend);
  const selected = status.selectedBackend ?? null;
  const unavailable = selected !== null && !availableBackends.includes(selected);
  const effective =
    selected === null || unavailable ? recommendedBackend : selected;
  const gpus = devicesOf(effective);
  const gpu = gpus.find((device) => device.name === status.selectedGpu);
  const cpuOnly = status.cpuOnly
    .filter((engine) => engine.backend === effective)
    .map((engine) => (engine.component === "whisper" ? "STT" : "자막 번역"));

  const changeBackend = (backend: BackendKind | null) => {
    const keepsGpu = devicesOf(backend ?? recommendedBackend).some(
      (device) => device.name === gpu?.name,
    );
    void selectRuntime(backend, keepsGpu && gpu ? gpu.name : null);
  };

  return (
    <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3 text-xs">
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="space-y-1.5">
          <span className="block text-zinc-400">사용할 백엔드</span>
          <select
            value={selected ?? ""}
            disabled={loading}
            onChange={(e) =>
              changeBackend((e.target.value || null) as BackendKind | null)
            }
            className={SELECT_CLASS}
          >
            <option value="">
              자동 (권장: {BACKEND_LABELS[recommendedBackend]})
            </option>
            {availableBackends.map((backend) => (
              <option key={backend} value={backend}>
                {BACKEND_LABELS[backend]}
              </option>
            ))}
            {unavailable && (
              <option value={selected}>
                {BACKEND_LABELS[selected]} - 이 PC에서 사용할 수 없음
              </option>
            )}
          </select>
        </label>
        <label className="space-y-1.5">
          <span className="block text-zinc-400">사용할 GPU</span>
          <select
            value={gpu?.name ?? ""}
            disabled={loading || gpus.length === 0}
            onChange={(e) =>
              void selectRuntime(selected, e.target.value || null)
            }
            className={SELECT_CLASS}
          >
            <option value="">
              {effective === "cpu" ? "GPU를 사용하지 않음" : "자동"}
            </option>
            {gpus.map((device) => (
              <option key={device.name} value={device.name}>
                {device.name}
                {device.integrated ? " (내장)" : ""}
              </option>
            ))}
          </select>
        </label>
      </div>
      <p className="mt-2 text-zinc-400">
        STT와 자막 번역에 적용되며, 실행 중인 작업에는 다음 실행부터 적용됩니다.
      </p>
      {effective === "cuda" &&
        status.hardware.os === "windows" &&
        !cpuOnly.includes("STT") && (
          <p className="mt-1 text-zinc-400">
            STT는 같은 GPU에서 앱에 포함된 Vulkan 실행 파일로 실행됩니다.
          </p>
        )}
      {cpuOnly.length > 0 && (
        <p className="mt-1 text-amber-300">
          {BACKEND_LABELS[effective]}용 실행 파일이 없어 {cpuOnly.join(", ")}{" "}
          기능은 CPU로 실행됩니다.
        </p>
      )}
    </div>
  );
}

export function RuntimeStatusPanel() {
  const status = useRuntimeStore((s) => s.status);
  const loading = useRuntimeStore((s) => s.loading);
  const error = useRuntimeStore((s) => s.error);
  const loadRuntimeStatus = useRuntimeStore((s) => s.loadRuntimeStatus);
  const refreshHardware = useRuntimeStore((s) => s.refreshHardware);

  useEffect(() => {
    void loadRuntimeStatus();
  }, [loadRuntimeStatus]);

  const hwGpus = status?.hardware.gpus.filter((gpu) => !gpu.isSoftware) ?? [];

  return (
    <section className="rounded-xl border border-zinc-800 bg-zinc-900/40 p-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-sm font-semibold text-zinc-200">
            하드웨어 가속 백엔드
          </h2>
          <p className="mt-1 text-xs text-zinc-400">
            AI 기능 최초 실행 시 시스템 환경에 맞는 백엔드 런타임과 기본 모델만 자동으로 다운로드하며, GPU 실행 실패 시 CPU로 자동 전환합니다.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => void refreshHardware()}
            disabled={loading || !status}
            className="min-h-7 rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1.5 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50"
          >
            하드웨어 다시 감지
          </button>
        </div>
      </div>

      {error && (
        <div
          role="alert"
          className="mt-4 rounded-lg border border-red-800 bg-red-950/60 px-4 py-3 text-xs text-red-200"
        >
          {error}
        </div>
      )}

      {status ? (
        <div className="mt-4 space-y-4">
          <RuntimeSelection status={status} />
          <dl className="grid gap-3 text-xs sm:grid-cols-2">
            <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
              <dt className="text-zinc-400">활성 / 권장 백엔드</dt>
              <dd className="mt-1 font-mono text-zinc-100">
                {BACKEND_LABELS[status.activeBackend]}
                {status.activeBackend !== status.hardware.recommendedBackend && (
                  <span className="ml-2 text-amber-300">
                    (권장: {BACKEND_LABELS[status.hardware.recommendedBackend]})
                  </span>
                )}
              </dd>
              <dd className="mt-1 text-zinc-400">
                {status.hardware.selectionReason}
              </dd>
            </div>

            <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
              <dt className="text-zinc-400">
                시스템 ({status.hardware.os} / {status.hardware.arch})
              </dt>
              <dd className="mt-1 text-zinc-200">
                {status.hardware.cpu.brand} ({status.hardware.cpu.physicalCores}C /{" "}
                {status.hardware.cpu.logicalCores}T)
              </dd>
              <dd className="mt-1 font-mono text-zinc-400">
                RAM {formatGiB(status.hardware.totalMemoryBytes)}
                {status.hardware.cpu.simdFeatures.length > 0 &&
                  ` · SIMD: ${status.hardware.cpu.simdFeatures.join(", ")}`}
              </dd>
            </div>

            <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
              <dt className="text-zinc-400">감지된 GPU 및 사용 가능 백엔드</dt>
              <dd className="mt-1 text-zinc-200">
                {hwGpus.length > 0 ? (
                  <ul className="space-y-1">
                    {hwGpus.map((gpu) => (
                      <li key={`${gpu.vendorId}-${gpu.name}`}>
                        {gpu.name}
                        {gpu.vramBytes ? ` (${formatGiB(gpu.vramBytes)})` : ""}
                      </li>
                    ))}
                  </ul>
                ) : (
                  <span className="text-zinc-400">하드웨어 GPU 미감지</span>
                )}
              </dd>
              <dd className="mt-1.5 font-mono text-zinc-400">
                지원 후보:{" "}
                {status.hardware.availableBackends
                  .map((backend) => BACKEND_LABELS[backend])
                  .join(" · ")}
              </dd>
            </div>
          </dl>
        </div>
      ) : (
        <p className="mt-3 text-xs text-zinc-400">
          {loading
            ? "하드웨어 및 백엔드 상태를 감지하는 중입니다..."
            : "데스크톱 앱(Tauri) 환경에서 실행 시 GPU·드라이버 감지 결과와 온디맨드 자산 상태가 표시됩니다."}
        </p>
      )}
    </section>
  );
}
