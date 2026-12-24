import { memo, useCallback, useEffect, useRef, useState } from "react";
import { extractFileName } from "../services/subtitle";
import { useMediaStore } from "../stores/mediaStore";
import {
  findActiveSubtitles,
  useSubtitleStore,
  validateSubtitleSegmentText,
} from "../stores/subtitleStore";
import type { SubtitleSegment } from "../types/subtitle";
import { formatSrtTimecode, parseSrtTimecode } from "../utils/timecode";

interface SubtitleRowProps {
  segment: SubtitleSegment;
  index: number;
  selected: boolean;
  active: boolean;
  onSelect: (segment: SubtitleSegment, forceSeek?: boolean) => void;
  onUpdateText: (id: string, text: string) => void;
  onUpdateTime: (
    id: string,
    startMs: number,
    endMs: number,
  ) => { ok: boolean; error?: string };
}

/** 재생 중에는 현재 시간이 계속 바뀌므로, 값이 바뀐 자막 행만 다시 그린다. */
const SubtitleSegmentRow = memo(function SubtitleSegmentRow({
  segment,
  index,
  selected,
  active,
  onSelect,
  onUpdateText,
  onUpdateTime,
}: SubtitleRowProps) {
  const rowRef = useRef<HTMLLIElement | null>(null);
  const [startDraft, setStartDraft] = useState(() =>
    formatSrtTimecode(segment.startMs),
  );
  const [endDraft, setEndDraft] = useState(() =>
    formatSrtTimecode(segment.endMs),
  );
  const [timeError, setTimeError] = useState<string | null>(null);

  useEffect(() => {
    setStartDraft(formatSrtTimecode(segment.startMs));
    setEndDraft(formatSrtTimecode(segment.endMs));
    setTimeError(null);
  }, [segment.endMs, segment.startMs]);

  useEffect(() => {
    if (selected && typeof rowRef.current?.scrollIntoView === "function") {
      rowRef.current.scrollIntoView({ block: "nearest" });
    }
  }, [selected]);

  const tryApplyTimeDrafts = (
    nextStartRaw: string,
    nextEndRaw: string,
    showFormatError: boolean,
  ) => {
    const parsedStart = parseSrtTimecode(nextStartRaw);
    const parsedEnd = parseSrtTimecode(nextEndRaw);

    if (parsedStart === null || parsedEnd === null) {
      if (showFormatError) {
        setTimeError("타임코드 형식은 HH:MM:SS,mmm 이어야 합니다.");
      }
      return;
    }

    const res = onUpdateTime(segment.id, parsedStart, parsedEnd);
    if (!res.ok) {
      setTimeError(res.error ?? "유효하지 않은 타임코드 구간입니다.");
    } else {
      setTimeError(null);
    }
  };

  const textWarning = validateSubtitleSegmentText(segment.text);
  const durationSec = Math.max(0, (segment.endMs - segment.startMs) / 1000);
  const lineCount = Math.min(5, Math.max(2, segment.text.split("\n").length));

  return (
    <li
      ref={rowRef}
      data-testid={`subtitle-row-${index}`}
      data-selected={selected ? "true" : "false"}
      className={`rounded-md border p-2.5 transition-colors ${
        selected
          ? "border-violet-500 bg-violet-950/35"
          : active
            ? "border-violet-700/70 bg-violet-950/20"
            : "border-zinc-800 bg-zinc-900/60 hover:border-zinc-700"
      }`}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <button
          type="button"
          onClick={() => onSelect(segment, true)}
          aria-pressed={selected}
          className="flex min-h-7 items-center gap-2 rounded px-1.5 py-0.5 text-left text-xs font-medium text-zinc-100 hover:bg-zinc-800/80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-violet-400"
        >
          <span className="rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[11px] text-violet-300">
            #{index + 1}
          </span>
          <span className="font-mono text-[11px] text-zinc-400">
            {durationSec.toFixed(2)}s
          </span>
          {active && (
            <span className="rounded border border-violet-600/80 bg-violet-900/60 px-1.5 py-0.5 text-[10px] text-violet-100">
              현재 재생
            </span>
          )}
        </button>

        <div className="flex flex-wrap items-center gap-1.5 font-mono text-xs">
          <input
            type="text"
            aria-label={`자막 #${index + 1} 시작 타임코드`}
            value={startDraft}
            onFocus={() => onSelect(segment)}
            onChange={(e) => {
              const next = e.target.value;
              setStartDraft(next);
              tryApplyTimeDrafts(next, endDraft, false);
            }}
            onBlur={() => tryApplyTimeDrafts(startDraft, endDraft, true)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                tryApplyTimeDrafts(startDraft, endDraft, true);
              }
            }}
            className="w-28 rounded border border-zinc-700 bg-zinc-950 px-2 py-1 text-xs text-zinc-100 focus:border-violet-400 focus:outline-none"
          />
          <span className="text-zinc-500">→</span>
          <input
            type="text"
            aria-label={`자막 #${index + 1} 종료 타임코드`}
            value={endDraft}
            onFocus={() => onSelect(segment)}
            onChange={(e) => {
              const next = e.target.value;
              setEndDraft(next);
              tryApplyTimeDrafts(startDraft, next, false);
            }}
            onBlur={() => tryApplyTimeDrafts(startDraft, endDraft, true)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                tryApplyTimeDrafts(startDraft, endDraft, true);
              }
            }}
            className="w-28 rounded border border-zinc-700 bg-zinc-950 px-2 py-1 text-xs text-zinc-100 focus:border-violet-400 focus:outline-none"
          />
        </div>
      </div>

      <textarea
        aria-label={`자막 #${index + 1} 텍스트`}
        rows={lineCount}
        value={segment.text}
        onFocus={() => onSelect(segment)}
        onChange={(e) => onUpdateText(segment.id, e.target.value)}
        className="mt-2 w-full resize-y rounded border border-zinc-800 bg-zinc-950/90 px-2.5 py-1.5 text-xs leading-relaxed text-zinc-100 focus:border-violet-400 focus:outline-none"
      />

      {(timeError || textWarning) && (
        <p role="alert" className="mt-1 text-[11px] text-amber-300">
          {timeError ?? textWarning}
        </p>
      )}
    </li>
  );
});

interface SubtitlePanelProps {
  activeMediaFileName?: string | null;
}

export function SubtitlePanel({
  activeMediaFileName = null,
}: SubtitlePanelProps) {
  const setCurrentTime = useMediaStore((s) => s.setCurrentTime);

  const segments = useSubtitleStore((s) => s.segments);
  const selectedSegmentId = useSubtitleStore((s) => s.selectedSegmentId);
  const sourcePath = useSubtitleStore((s) => s.sourcePath);
  const loading = useSubtitleStore((s) => s.loading);
  const exporting = useSubtitleStore((s) => s.exporting);
  const lastExportResult = useSubtitleStore((s) => s.lastExportResult);
  const error = useSubtitleStore((s) => s.error);

  const importFromDialog = useSubtitleStore((s) => s.importFromDialog);
  const exportToDialog = useSubtitleStore((s) => s.exportToDialog);
  const selectSegment = useSubtitleStore((s) => s.selectSegment);
  const updateSegmentText = useSubtitleStore((s) => s.updateSegmentText);
  const updateSegmentTime = useSubtitleStore((s) => s.updateSegmentTime);
  const clearNotice = useSubtitleStore((s) => s.clearNotice);

  // 재생 중 매 프레임이 아니라 현재 자막이 바뀔 때만 목록을 다시 그린다.
  const activeIds = useMediaStore((s) =>
    findActiveSubtitles(segments, s.currentTime)
      .map((seg) => seg.id)
      .join("\n"),
  ).split("\n");

  const handleSelectRow = useCallback(
    (segment: SubtitleSegment, forceSeek = false) => {
      selectSegment(segment.id);
      const nowMs = Math.round(useMediaStore.getState().currentTime * 1000);
      const insideRange = segment.startMs <= nowMs && nowMs < segment.endMs;
      if (forceSeek || !insideRange) {
        setCurrentTime(segment.startMs / 1000);
      }
    },
    [selectSegment, setCurrentTime],
  );

  return (
    <div className="flex flex-col gap-3 rounded-lg border border-zinc-800 bg-zinc-950/70 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <h3 className="text-xs font-semibold text-zinc-100">
            자막 편집 ({segments.length}개 세그먼트)
          </h3>
          {sourcePath && (
            <span
              title={sourcePath}
              className="rounded border border-zinc-800 bg-zinc-900 px-2 py-0.5 font-mono text-[11px] text-zinc-300"
            >
              {extractFileName(sourcePath)}
            </span>
          )}
          <span className="font-mono text-[11px] text-zinc-500">
            SRT · UTF-8
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            disabled={loading}
            onClick={() => void importFromDialog()}
            className="min-h-8 rounded-md border border-violet-700/80 bg-violet-950/60 px-3 py-1 text-xs font-medium text-violet-100 hover:bg-violet-900/70 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-violet-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            {loading ? "불러오는 중..." : "SRT 불러오기"}
          </button>
          <button
            type="button"
            disabled={segments.length === 0 || exporting}
            onClick={() => void exportToDialog(activeMediaFileName)}
            className="min-h-8 rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-violet-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            {exporting ? "저장 중..." : "SRT 저장"}
          </button>
        </div>
      </div>

      {error && (
        <div
          role="alert"
          className="flex items-center justify-between gap-2 rounded-md border border-red-800 bg-red-950/60 px-3 py-2 text-xs text-red-200"
        >
          <span>{error}</span>
          <button
            type="button"
            onClick={clearNotice}
            className="min-h-6 shrink-0 rounded border border-red-700/80 px-2 text-[11px] text-red-100 hover:bg-red-900/50"
          >
            닫기
          </button>
        </div>
      )}

      {lastExportResult && (
        <div
          role="status"
          aria-live="polite"
          className="flex items-start justify-between gap-2 rounded-md border border-emerald-800/80 bg-emerald-950/40 px-3 py-2 text-xs text-emerald-200"
        >
          <div className="space-y-0.5">
            <p className="font-medium">
              자막 {lastExportResult.segmentCount}개 세그먼트를 SRT(UTF-8)로 저장했습니다.
            </p>
            <p className="break-all font-mono text-[11px] text-emerald-100/90">
              {lastExportResult.path}
            </p>
          </div>
          <button
            type="button"
            onClick={clearNotice}
            className="min-h-6 shrink-0 rounded border border-emerald-700/80 px-2 text-[11px] text-emerald-100 hover:bg-emerald-900/50"
          >
            닫기
          </button>
        </div>
      )}

      {segments.length === 0 ? (
        <p className="rounded border border-dashed border-zinc-800 px-3 py-4 text-center text-xs text-zinc-400">
          불러온 자막이 없습니다. 외부 SRT 파일을 불러오면 타임라인 자막 트랙과 영상 미리보기 오버레이에 표시됩니다.
        </p>
      ) : (
        <ol
          aria-label="자막 세그먼트 목록"
          className="max-h-72 space-y-2 overflow-y-auto pr-1 contain-content"
        >
          {segments.map((segment, index) => {
            const isSelected = segment.id === selectedSegmentId;
            const isActive = activeIds.includes(segment.id);
            return (
              <SubtitleSegmentRow
                key={segment.id}
                segment={segment}
                index={index}
                selected={isSelected}
                active={isActive}
                onSelect={handleSelectRow}
                onUpdateText={updateSegmentText}
                onUpdateTime={updateSegmentTime}
              />
            );
          })}
        </ol>
      )}
    </div>
  );
}
