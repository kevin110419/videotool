import { useEffect, type CSSProperties } from "react";
import { subscribeJobProgress } from "../services/jobs";
import { useJobStore } from "../stores/jobStore";
import type { JobStatus } from "../types/jobs";

const STATUS_LABELS: Record<JobStatus, string> = {
  running: "실행 중",
  completed: "완료",
  failed: "실패",
  cancelled: "취소됨",
};

const STATUS_BADGE_STYLES: Record<JobStatus, string> = {
  running: "border-blue-700/80 bg-blue-950/60 text-blue-200",
  completed: "border-emerald-700/80 bg-emerald-950/60 text-emerald-200",
  failed: "border-red-700/80 bg-red-950/60 text-red-200",
  cancelled: "border-amber-700/80 bg-amber-950/60 text-amber-200",
};

const PROGRESS_FILL_COLORS: Record<JobStatus, string> = {
  running: "#3b82f6",
  completed: "#10b981",
  failed: "#ef4444",
  cancelled: "#f59e0b",
};

export function JobStatusBar() {
  const job = useJobStore((s) => s.job);
  const cancelling = useJobStore((s) => s.cancelling);
  const error = useJobStore((s) => s.error);
  const applySnapshot = useJobStore((s) => s.applySnapshot);
  const syncCurrentJob = useJobStore((s) => s.syncCurrentJob);
  const cancelJob = useJobStore((s) => s.cancelJob);
  const setPaused = useJobStore((s) => s.setPaused);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;

    void syncCurrentJob();
    void subscribeJobProgress((snapshot) => {
      if (active) {
        applySnapshot(snapshot);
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
  }, [applySnapshot, syncCurrentJob]);

  const isRunning = job?.status === "running";
  const progressValue = job ? Math.max(0, Math.min(100, job.progress)) : 0;
  const fillStyle = job
    ? ({
        "--progress-bar-fill": PROGRESS_FILL_COLORS[job.status],
      } as CSSProperties)
    : undefined;

  return (
    <footer
      aria-label="작업 실행 상태"
      className="sticky bottom-0 z-30 border-t border-zinc-800 bg-zinc-900/95 px-6 py-3 shadow-[0_-4px_16px_rgba(0,0,0,0.45)] backdrop-blur-sm"
    >
      <div className="mx-auto flex w-full max-w-5xl flex-col gap-2">
        {error && (
          <div
            role="alert"
            className="rounded border border-red-800 bg-red-950/60 px-3 py-1.5 text-xs text-red-200"
          >
            {error}
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex min-w-0 flex-1 items-center gap-3">
            {job ? (
              <>
                <span
                  className={`shrink-0 rounded border px-2 py-0.5 text-xs font-medium ${STATUS_BADGE_STYLES[job.status]}`}
                >
                  {STATUS_LABELS[job.status]}
                </span>
                <span
                  id="active-job-label"
                  className="truncate text-xs font-medium text-zinc-100"
                >
                  {job.name}
                </span>
                <span className="truncate text-xs text-zinc-400">
                  {job.stage}
                </span>
              </>
            ) : (
              <span className="text-xs text-zinc-400">
                대기 중 — 실행 중인 백그라운드 작업이 없습니다.
              </span>
            )}
          </div>

          <div className="flex items-center gap-3">
            {job && (
              <span className="w-10 text-right font-mono text-xs text-zinc-300">
                {progressValue}%
              </span>
            )}
            {isRunning && job.downloadPaused !== undefined && (
              <button
                type="button"
                onClick={() => void setPaused(!job.downloadPaused)}
                className="rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
              >
                {job.downloadPaused ? "이어받기" : "일시정지"}
              </button>
            )}
            <button
              type="button"
              onClick={() => void cancelJob()}
              disabled={!isRunning || cancelling}
              className="rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
            >
              {cancelling ? "취소 중..." : "작업 취소"}
            </button>
          </div>
        </div>

        {job && (
          <div className="flex flex-col gap-1">
            <progress
              className="job-progress"
              style={fillStyle}
              max={100}
              value={progressValue}
              aria-labelledby="active-job-label"
            />
            {job.status !== "running" && (
              <p
                role="status"
                aria-live="polite"
                className="text-xs text-zinc-400"
              >
                {STATUS_LABELS[job.status]}: {job.message ?? job.stage}
              </p>
            )}
          </div>
        )}
      </div>
    </footer>
  );
}
