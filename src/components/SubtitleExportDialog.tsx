import { useId } from "react";
import { useSubtitleStore } from "../stores/subtitleStore";
import type { SubtitleContent } from "../types/subtitle";
import { availableContent, hasTranslation } from "../utils/subtitle";
import { SELECT_CLASS } from "./ModelSelect";
import { useModalDialog } from "./useModalDialog";

export function SubtitleExportDialog({
  open,
  onClose,
  activeMediaFileName,
}: {
  open: boolean;
  onClose: () => void;
  activeMediaFileName: string | null;
}) {
  const titleId = useId();
  const dialogRef = useModalDialog(open);
  const segments = useSubtitleStore((s) => s.segments);
  const options = useSubtitleStore((s) => s.exportOptions);
  const setExportOptions = useSubtitleStore((s) => s.setExportOptions);
  const exportToDialog = useSubtitleStore((s) => s.exportToDialog);

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      onClose={onClose}
      className="m-auto w-full max-w-lg rounded-xl border border-zinc-700 bg-zinc-900 p-5 text-zinc-100 shadow-2xl"
    >
      {open && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            onClose();
            void exportToDialog(activeMediaFileName);
          }}
          className="flex flex-col gap-4 text-xs"
        >
          <h1 id={titleId} className="text-base font-semibold text-zinc-50">
            자막 저장 (SRT)
          </h1>
          <div className="grid grid-cols-2 gap-3">
            <label className="space-y-1.5">
              <span className="block text-zinc-400">내용</span>
              <select
                value={availableContent(segments, options.content)}
                disabled={!hasTranslation(segments)}
                onChange={(e) =>
                  setExportOptions({
                    content: e.target.value as SubtitleContent,
                  })
                }
                className={SELECT_CLASS}
              >
                <option value="original">원문</option>
                <option value="translation">번역문</option>
                <option value="both">이중 자막 (번역문+원문)</option>
              </select>
            </label>
            <label className="space-y-1.5">
              <span className="block text-zinc-400">인코딩</span>
              <select
                value={options.utf8Bom ? "bom" : "utf8"}
                onChange={(e) =>
                  setExportOptions({ utf8Bom: e.target.value === "bom" })
                }
                className={SELECT_CLASS}
              >
                <option value="utf8">UTF-8</option>
                <option value="bom">UTF-8 BOM</option>
              </select>
            </label>
          </div>
          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={onClose}
              className="min-h-9 rounded-md border border-zinc-700 bg-zinc-800 px-3.5 py-1.5 font-medium text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
            >
              취소
            </button>
            <button
              type="submit"
              className="min-h-9 rounded-md border border-blue-600 bg-blue-700 px-3.5 py-1.5 font-medium text-white hover:bg-blue-600 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
            >
              위치 선택 후 저장
            </button>
          </div>
        </form>
      )}
    </dialog>
  );
}
