import { useEffect, useId, useRef } from "react";
import { useTimelineStore } from "../stores/timelineStore";

export function ExportConfirmDialog() {
  const titleId = useId();
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const pending = useTimelineStore((s) => s.pendingReencodeConfirm);
  const confirmReencodeExport = useTimelineStore(
    (s) => s.confirmReencodeExport,
  );
  const cancelReencodeExport = useTimelineStore((s) => s.cancelReencodeExport);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) {
      return;
    }

    if (pending) {
      if (!dialog.open) {
        if (typeof dialog.showModal === "function") {
          dialog.showModal();
        } else {
          // jsdom 등 showModal 미구현 환경용 폴백
          dialog.setAttribute("open", "");
        }
      }
    } else if (dialog.open) {
      if (typeof dialog.close === "function") {
        dialog.close();
      } else {
        dialog.removeAttribute("open");
      }
    }
  }, [pending]);

  const handleClose = () => {
    const dialog = dialogRef.current;
    const action = dialog?.returnValue ?? "";
    if (dialog) {
      dialog.returnValue = "";
    }

    if (action === "confirm") {
      void confirmReencodeExport();
    } else if (useTimelineStore.getState().pendingReencodeConfirm) {
      cancelReencodeExport();
    }
  };

  const handleFallbackAction = (
    e: React.MouseEvent<HTMLButtonElement>,
    action: "cancel" | "confirm",
  ) => {
    const dialog = dialogRef.current;
    if (!dialog || typeof dialog.showModal === "function") {
      return;
    }
    e.preventDefault();
    dialog.removeAttribute("open");
    if (action === "confirm") {
      void confirmReencodeExport();
    } else {
      cancelReencodeExport();
    }
  };

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      onClose={handleClose}
      className="m-auto w-full max-w-lg rounded-xl border border-zinc-700 bg-zinc-900 p-5 text-zinc-100 shadow-2xl"
    >
      {pending && (
        <div className="flex flex-col gap-4">
          <div>
            <h1 id={titleId} className="text-base font-semibold text-zinc-50">
              무손실 저장 불가 — 정밀 재인코딩 전환 확인
            </h1>
            <p className="mt-1.5 text-xs leading-relaxed text-zinc-300">
              {pending.report.summary}
            </p>
          </div>

          <div className="max-h-48 overflow-y-auto rounded-lg border border-zinc-800 bg-zinc-950/80 p-3">
            <ul className="space-y-2 text-xs">
              {pending.report.mismatches.map((item, idx) => (
                <li
                  key={`${item.clipIndex}-${item.field}-${idx}`}
                  className="flex flex-col gap-0.5 border-b border-zinc-800/80 pb-2 last:border-b-0 last:pb-0"
                >
                  <span className="font-medium text-amber-200">
                    클립 #{item.clipIndex + 1} ({item.fileName}) · {item.field}
                  </span>
                  <span className="font-mono text-[11px] text-zinc-400">
                    기준: {item.expected} → 현재: {item.actual}
                  </span>
                </li>
              ))}
            </ul>
          </div>

          <div className="rounded-lg border border-blue-900/70 bg-blue-950/30 px-3 py-2.5 text-xs text-blue-200">
            정밀 재인코딩 기본 프리셋: MKV 컨테이너 · H.264 (libx264, CRF 21,
            fast, yuv420p) · Opus 96k · 출력 파일명:{" "}
            <span className="font-mono">
              {pending.mode === "merge"
                ? "{첫번째원본명}_merged.mkv"
                : "{원본명}_cut_{순번}.mkv"}
            </span>
            {pending.mode === "individual_cuts" &&
              " · 위 목록의 클립만 재인코딩하고 나머지는 무손실로 저장합니다."}
          </div>

          <form
            method="dialog"
            className="flex flex-wrap items-center justify-end gap-2 pt-1"
          >
            <button
              type="submit"
              value="cancel"
              autoFocus
              onClick={(e) => handleFallbackAction(e, "cancel")}
              className="min-h-9 rounded-md border border-zinc-700 bg-zinc-800 px-3.5 py-1.5 text-xs font-medium text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
            >
              취소
            </button>
            <button
              type="submit"
              value="confirm"
              onClick={(e) => handleFallbackAction(e, "confirm")}
              className="min-h-9 rounded-md border border-blue-600 bg-blue-700 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-blue-600 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
            >
              정밀 재인코딩으로 저장
            </button>
          </form>
        </div>
      )}
    </dialog>
  );
}
