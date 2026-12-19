import { useEffect } from "react";
import { subscribeRuntimeFallback } from "../services/runtime";
import { useRuntimeStore } from "../stores/runtimeStore";
import type { BackendFailureKind, BackendKind } from "../types/runtime";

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

function formatSize(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
  }
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
  }
  return `${Math.max(1, Math.round(bytes / 1024))} KiB`;
}

export function RuntimeStatusPanel() {
  const status = useRuntimeStore((s) => s.status);
  const loading = useRuntimeStore((s) => s.loading);
  const error = useRuntimeStore((s) => s.error);
  const loadRuntimeStatus = useRuntimeStore((s) => s.loadRuntimeStatus);
  const refreshHardware = useRuntimeStore((s) => s.refreshHardware);
  const runHealthcheck = useRuntimeStore((s) => s.runHealthcheck);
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

  const fallback = status?.lastFallback;
  const hwGpus = status?.hardware.gpus.filter((gpu) => !gpu.isSoftware) ?? [];

  return (
    <section className="rounded-xl border border-zinc-800 bg-zinc-900/40 p-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-sm font-semibold text-zinc-200">
            하드웨어 가속 백엔드 및 온디맨드 자산 상태
          </h2>
          <p className="mt-1 text-xs text-zinc-400">
            AI 기능 최초 실행 시 시스템 환경에 맞는 백엔드 런타임과 기본 모델만 자동으로 다운로드하며, GPU 실행 실패 시 CPU로 자동 전환합니다.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {/* shortcut: Phase 5 GPU→CPU 폴백 동작 수동 검증용 트리거. Phase 6~7 실제 AI 추론 연결 후 제거 */}
          <button
            type="button"
            onClick={() =>
              void runHealthcheck({
                backend:
                  status?.hardware.recommendedBackend === "cpu"
                    ? "cuda"
                    : status?.hardware.recommendedBackend,
                simulateFailure: "vram_oom",
              })
            }
            disabled={loading || !status}
            className="min-h-7 rounded-md border border-amber-700/80 bg-amber-950/50 px-3 py-1.5 text-xs font-medium text-amber-100 hover:bg-amber-900/60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50"
          >
            CPU 폴백 점검
          </button>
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

      {fallback && (
        <div
          role="alert"
          className="mt-4 rounded-lg border border-amber-700/80 bg-amber-950/40 px-4 py-3 text-xs text-amber-100"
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
      )}

      {status ? (
        <div className="mt-4 space-y-4">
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

            <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
              <dt className="text-zinc-400">
                설치된 온디맨드 자산 ({status.installedAssets.length}건 · 오프라인 준비)
              </dt>
              <dd className="mt-1 text-zinc-200">
                {status.installedAssets.length > 0 ? (
                  <ul className="space-y-1 font-mono text-[11px]">
                    {status.installedAssets.map((asset) => (
                      <li key={asset.assetId} className="truncate">
                        {asset.assetId} ({asset.version},{" "}
                        {formatSize(asset.sizeBytes)})
                      </li>
                    ))}
                  </ul>
                ) : (
                  <span className="text-zinc-400">
                    설치된 런타임/모델 없음 (AI 기능 최초 실행 시 필요 파일만 다운로드)
                  </span>
                )}
              </dd>
              <dd className="mt-1.5 truncate font-mono text-[11px] text-zinc-500">
                카탈로그 소스: {status.manifestSource}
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
