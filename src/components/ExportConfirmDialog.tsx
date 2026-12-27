import { useId } from "react";
import { useAppStore } from "../stores/appStore";
import { useTimelineStore } from "../stores/timelineStore";
import { describeReencode } from "./ExportSettingsDialog";
import { useModalDialog } from "./useModalDialog";

export function ExportConfirmDialog() {
  const titleId = useId();
  const simpleNoteId = useId();
  const pending = useTimelineStore((s) => s.pendingReencodeConfirm);
  const options = useAppStore((s) => s.bootstrap?.config.export);
  const dialogRef = useModalDialog(pending !== null);
  const confirmReencodeExport = useTimelineStore(
    (s) => s.confirmReencodeExport,
  );
  const cancelReencodeExport = useTimelineStore((s) => s.cancelReencodeExport);

  const canSimple = pending?.report.mismatches.every(
    (item) => item.keyframeRange,
  );
  const formatDiffers = pending?.report.mismatches.some(
    (item) => item.field !== "시작 지점",
  );

  const handleClose = () => {
    const dialog = dialogRef.current;
    const action = dialog?.returnValue ?? "";
    if (dialog) {
      dialog.returnValue = "";
    }

    if (action === "simple" || action === "precise") {
      void confirmReencodeExport(action);
    } else if (useTimelineStore.getState().pendingReencodeConfirm) {
      cancelReencodeExport();
    }
  };

  const handleFallbackAction = (
    e: React.MouseEvent<HTMLButtonElement>,
    action: "cancel" | "simple" | "precise",
  ) => {
    const dialog = dialogRef.current;
    if (!dialog || typeof dialog.showModal === "function") {
      return;
    }
    e.preventDefault();
    dialog.removeAttribute("open");
    if (action !== "cancel") {
      void confirmReencodeExport(action);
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
              무손실 저장 불가 — 저장 방식 선택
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

          <div className="space-y-1.5 rounded-lg border border-blue-900/70 bg-blue-950/30 px-3 py-2.5 text-xs text-blue-200">
            <p id={simpleNoteId}>
              단순:{" "}
              {canSimple
                ? "위 목록의 클립을 구간 바깥쪽의 가장 가까운 키프레임까지 넓혀 무손실로 저장합니다. 타임라인의 컷도 함께 바뀝니다."
                : formatDiffers
                  ? "영상의 형식이 서로 달라 사용할 수 없습니다. 재인코딩이 필요합니다."
                  : "키프레임 정보를 읽지 못해 사용할 수 없습니다."}
            </p>
            <p>
              정밀: 지정한 구간 그대로 재인코딩합니다.{" "}
              {options && describeReencode(options)}
              {pending.mode === "individual_cuts" &&
                " · 위 목록의 클립만 재인코딩하고 나머지는 무손실로 저장합니다."}
            </p>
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
              value="simple"
              disabled={!canSimple}
              aria-describedby={simpleNoteId}
              onClick={(e) => handleFallbackAction(e, "simple")}
              className="min-h-9 rounded-md border border-blue-600 bg-blue-700 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-blue-600 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
            >
              단순(키프레임 기반)
            </button>
            <button
              type="submit"
              value="precise"
              onClick={(e) => handleFallbackAction(e, "precise")}
              className="min-h-9 rounded-md border border-blue-600 bg-blue-700 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-blue-600 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
            >
              정밀(재인코딩)
            </button>
          </form>
        </div>
      )}
    </dialog>
  );
}
