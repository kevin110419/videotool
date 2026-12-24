import { useId } from "react";
import { useProjectStore } from "../stores/projectStore";
import { useModalDialog } from "./useModalDialog";

const DIALOG_CLASS =
  "m-auto w-full max-w-lg rounded-xl border border-zinc-700 bg-zinc-900 p-5 text-zinc-100 shadow-2xl";
const BUTTON_CLASS =
  "min-h-9 rounded-md border border-zinc-700 bg-zinc-800 px-3.5 py-1.5 text-xs font-medium text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400";
const PRIMARY_BUTTON_CLASS =
  "min-h-9 rounded-md border border-blue-600 bg-blue-700 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-blue-600 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400";

function UnsavedChangesDialog() {
  const titleId = useId();
  const open = useProjectStore((s) => s.pendingAction !== null);
  const resolvePending = useProjectStore((s) => s.resolvePending);
  const dialogRef = useModalDialog(open);

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      onClose={() => void resolvePending("cancel")}
      className={DIALOG_CLASS}
    >
      {open && (
        <div className="flex flex-col gap-4">
          <div>
            <h1 id={titleId} className="text-base font-semibold text-zinc-50">
              저장하지 않은 변경이 있습니다
            </h1>
            <p className="mt-1.5 text-xs leading-relaxed text-zinc-300">
              계속하기 전에 현재 작업을 프로젝트 파일로 저장할 수 있습니다.
              저장하지 않으면 변경 내용은 복구할 수 없습니다.
            </p>
          </div>
          <div className="flex flex-wrap items-center justify-end gap-2">
            <button
              type="button"
              onClick={() => void resolvePending("cancel")}
              className={BUTTON_CLASS}
            >
              취소
            </button>
            <button
              type="button"
              onClick={() => void resolvePending("discard")}
              className={BUTTON_CLASS}
            >
              저장하지 않고 계속
            </button>
            <button
              type="button"
              onClick={() => void resolvePending("save")}
              className={PRIMARY_BUTTON_CLASS}
            >
              저장 후 계속
            </button>
          </div>
        </div>
      )}
    </dialog>
  );
}

function RecoveryDialog() {
  const titleId = useId();
  const recoverable = useProjectStore((s) => s.recoverable);
  const recover = useProjectStore((s) => s.recover);
  const deleteRecoverable = useProjectStore((s) => s.deleteRecoverable);
  const dismissRecoverable = useProjectStore((s) => s.dismissRecoverable);
  const open = recoverable.length > 0;
  const dialogRef = useModalDialog(open);

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      onClose={dismissRecoverable}
      className={DIALOG_CLASS}
    >
      {open && (
        <div className="flex flex-col gap-4">
          <div>
            <h1 id={titleId} className="text-base font-semibold text-zinc-50">
              자동 저장된 작업 복구
            </h1>
            <p className="mt-1.5 text-xs leading-relaxed text-zinc-300">
              앱이 정상적으로 종료되지 않아 저장하지 않은 작업이 남아 있습니다.
              복구해도 프로젝트 파일은 직접 저장하기 전까지 변경되지 않습니다.
            </p>
          </div>
          <ul className="max-h-64 space-y-2 overflow-y-auto">
            {recoverable.map((item) => (
              <li
                key={item.id}
                className="flex items-center justify-between gap-3 rounded-lg border border-zinc-800 bg-zinc-950/80 p-3"
              >
                <div className="min-w-0 text-xs">
                  <p className="break-all text-zinc-100">
                    {item.projectPath ?? "저장하지 않은 프로젝트"}
                  </p>
                  <p className="mt-0.5 text-zinc-400">
                    자동 저장: {new Date(item.savedAtMs).toLocaleString("ko-KR")}
                  </p>
                </div>
                <div className="flex shrink-0 gap-2">
                  <button
                    type="button"
                    onClick={() => void recover(item.id)}
                    className={PRIMARY_BUTTON_CLASS}
                  >
                    복구
                  </button>
                  <button
                    type="button"
                    onClick={() => void deleteRecoverable(item.id)}
                    className={BUTTON_CLASS}
                  >
                    삭제
                  </button>
                </div>
              </li>
            ))}
          </ul>
          <div className="flex justify-end">
            <button
              type="button"
              onClick={dismissRecoverable}
              className={BUTTON_CLASS}
            >
              다음 실행 때 다시 확인
            </button>
          </div>
        </div>
      )}
    </dialog>
  );
}

export function ProjectDialogs() {
  return (
    <>
      <RecoveryDialog />
      <UnsavedChangesDialog />
    </>
  );
}

export function ProjectNoticeBanner() {
  const notice = useProjectStore((s) => s.notice);
  const clearNotice = useProjectStore((s) => s.clearNotice);
  if (!notice) {
    return null;
  }

  const isError = notice.kind === "error";
  return (
    <div
      role={isError ? "alert" : "status"}
      className={`flex items-start justify-between gap-3 rounded-lg border px-4 py-3 text-sm ${
        isError
          ? "border-red-800 bg-red-950/60 text-red-200"
          : "border-emerald-800/80 bg-emerald-950/40 text-emerald-200"
      }`}
    >
      <div className="min-w-0">
        <p>{notice.text}</p>
        {notice.files && (
          <ul className="mt-1 max-h-32 space-y-0.5 overflow-y-auto font-mono text-xs">
            {notice.files.map((file) => (
              <li key={file} className="break-all">
                {file}
              </li>
            ))}
          </ul>
        )}
      </div>
      <button
        type="button"
        onClick={clearNotice}
        className="min-h-6 shrink-0 rounded border border-current px-2 text-xs"
      >
        닫기
      </button>
    </div>
  );
}
