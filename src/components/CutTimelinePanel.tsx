import { useEffect, useState } from "react";
import { useAppStore } from "../stores/appStore";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { useSttStore } from "../stores/sttStore";
import { useTimelineStore } from "../stores/timelineStore";
import type {
  ExportMode,
  MediaMetadata,
  TimelineClip,
} from "../types/media";
import {
  formatDurationMs,
  formatTimecode,
  resolveEffectiveFps,
  splitFileNameExtension,
} from "../utils/timecode";
import { ExportSettingsDialog } from "./ExportSettingsDialog";
import { isModalDialogOpen } from "./useModalDialog";

interface CutTimelinePanelProps {
  activeMedia: MediaMetadata | null;
}

/** 컷 목록은 스크롤되므로 저장 결과와 오류가 나타나면 보이는 곳으로 옮긴다. */
const revealNotice = (element: HTMLElement | null) =>
  element?.scrollIntoView?.({ block: "nearest" });

export function CutTimelinePanel({ activeMedia }: CutTimelinePanelProps) {
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const [dragOverIndex, setDragOverIndex] = useState<number | null>(null);
  const [exportMode, setExportMode] = useState<ExportMode | null>(null);

  const currentTime = useMediaStore((s) => s.currentTime);
  const selectMedia = useMediaStore((s) => s.selectMedia);
  const setCurrentTime = useMediaStore((s) => s.setCurrentTime);

  const clips = useTimelineStore((s) => s.clips);
  const selectedClipId = useTimelineStore((s) => s.selectedClipId);
  const markMediaId = useTimelineStore((s) => s.markMediaId);
  const markInSec = useTimelineStore((s) => s.markInSec);
  const markOutSec = useTimelineStore((s) => s.markOutSec);
  const checkingCompatibility = useTimelineStore(
    (s) => s.checkingCompatibility,
  );
  const lastExportResult = useTimelineStore((s) => s.lastExportResult);
  const exportError = useTimelineStore((s) => s.exportError);

  const selectClip = useTimelineStore((s) => s.selectClip);
  const setMarkIn = useTimelineStore((s) => s.setMarkIn);
  const setMarkOut = useTimelineStore((s) => s.setMarkOut);
  const clearMarks = useTimelineStore((s) => s.clearMarks);
  const addClipFromInOut = useTimelineStore((s) => s.addClipFromInOut);
  const splitClipAt = useTimelineStore((s) => s.splitClipAt);
  const deleteClip = useTimelineStore((s) => s.deleteClip);
  const reorderClip = useTimelineStore((s) => s.reorderClip);
  const moveClipBy = useTimelineStore((s) => s.moveClipBy);
  const reloadConfig = useAppStore((s) => s.reloadConfig);
  const sendMergedFile = useSttStore((s) => s.sendMergedFile);
  const clearExportNotice = useTimelineStore((s) => s.clearExportNotice);

  const isJobRunning = useJobStore((s) => s.job?.status === "running");

  const selectedIndex = clips.findIndex((clip) => clip.id === selectedClipId);
  const selectedClip = selectedIndex >= 0 ? clips[selectedIndex] : null;

  const isMarkForActive =
    activeMedia !== null && markMediaId === activeMedia.id;
  const activeMarkIn = isMarkForActive ? markInSec : null;
  const activeMarkOut = isMarkForActive ? markOutSec : null;
  const hasValidMarks =
    activeMedia !== null &&
    isMarkForActive &&
    (activeMarkIn !== null || activeMarkOut !== null) &&
    (activeMarkOut ?? activeMedia.durationSec) - (activeMarkIn ?? 0) >= 0.05;

  const canSplitSelected =
    activeMedia !== null &&
    selectedClip !== null &&
    selectedClip.mediaId === activeMedia.id &&
    currentTime - selectedClip.sourceStartSec >= 0.05 &&
    selectedClip.sourceEndSec - currentTime >= 0.05;

  const totalTimelineSec = clips.reduce(
    (sum, clip) => sum + Math.max(0, clip.sourceEndSec - clip.sourceStartSec),
    0,
  );

  // 컷 편집 단축키: I (In 지정), O (Out 지정), S (분할), Delete (선택 클립 삭제)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const tag = target?.tagName;
      if (
        tag === "INPUT" ||
        tag === "TEXTAREA" ||
        tag === "SELECT" ||
        target?.isContentEditable ||
        isModalDialogOpen()
      ) {
        return;
      }

      if (e.ctrlKey || e.metaKey || e.altKey) {
        return;
      }

      const key = e.key.toLowerCase();
      if (key === "i" && activeMedia) {
        e.preventDefault();
        setMarkIn(activeMedia.id, useMediaStore.getState().currentTime);
      } else if (key === "o" && activeMedia) {
        e.preventDefault();
        setMarkOut(activeMedia.id, useMediaStore.getState().currentTime);
      } else if (key === "s" && activeMedia && selectedClip) {
        if (selectedClip.mediaId === activeMedia.id) {
          e.preventDefault();
          splitClipAt(selectedClip.id, useMediaStore.getState().currentTime);
        }
      } else if (e.key === "Delete" && selectedClip) {
        e.preventDefault();
        deleteClip(selectedClip.id);
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [activeMedia, deleteClip, selectedClip, setMarkIn, setMarkOut, splitClipAt]);

  const handleSelectClip = (clip: TimelineClip) => {
    selectClip(clip.id);
    if (!clip.mediaId) {
      return;
    }
    if (activeMedia?.id !== clip.mediaId) {
      selectMedia(clip.mediaId);
    }
    setCurrentTime(clip.sourceStartSec);
  };

  // 텍스트 편집기로 바꾼 저장 옵션이 창에 보이도록 설정 파일을 다시 읽는다.
  const openExportSettings = (mode: ExportMode) =>
    void reloadConfig().then(() => setExportMode(mode));

  const effectiveFps = activeMedia ? resolveEffectiveFps(activeMedia.fps) : 30;
  const exportDisabled =
    clips.length === 0 || isJobRunning || checkingCompatibility;

  return (
    <div className="flex flex-col gap-3 rounded-lg border border-zinc-800 bg-zinc-950/70 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <h3 className="text-xs font-semibold text-zinc-100">
            단일 트랙 컷 편집 ({clips.length}개 클립)
          </h3>
          <span
            data-testid="timeline-total-duration"
            className="font-mono text-[11px] text-zinc-400"
          >
            총 출력 길이 {formatDurationMs(totalTimelineSec)}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            disabled={exportDisabled}
            onClick={() => openExportSettings("merge")}
            className="min-h-8 rounded-md border border-blue-700/80 bg-blue-950/70 px-3 py-1 text-xs font-medium text-blue-100 hover:bg-blue-900/80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            {checkingCompatibility ? "호환성 검증 중..." : "병합 저장"}
          </button>
          <button
            type="button"
            disabled={exportDisabled}
            onClick={() => openExportSettings("individual_cuts")}
            className="min-h-8 rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            개별 컷 저장
          </button>
        </div>
      </div>

      <ExportSettingsDialog
        mode={exportMode}
        onClose={() => setExportMode(null)}
      />

      {/* 컷 편집 툴바 */}
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-zinc-800/90 bg-zinc-900/70 px-3 py-2">
        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            disabled={!activeMedia}
            onClick={() => activeMedia && setMarkIn(activeMedia.id, currentTime)}
            className="min-h-7 rounded border border-emerald-700/80 bg-emerald-950/50 px-2.5 py-1 text-xs font-medium text-emerald-200 hover:bg-emerald-900/60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            In 지정
          </button>
          <button
            type="button"
            disabled={!activeMedia}
            onClick={() => activeMedia && setMarkOut(activeMedia.id, currentTime)}
            className="min-h-7 rounded border border-amber-700/80 bg-amber-950/50 px-2.5 py-1 text-xs font-medium text-amber-200 hover:bg-amber-900/60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            Out 지정
          </button>
          <button
            type="button"
            disabled={!hasValidMarks}
            onClick={() => activeMedia && addClipFromInOut(activeMedia)}
            className="min-h-7 rounded border border-zinc-700 bg-zinc-800 px-2.5 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            구간 컷 추가
          </button>
          {(activeMarkIn !== null || activeMarkOut !== null) && (
            <button
              type="button"
              onClick={clearMarks}
              className="min-h-7 rounded border border-zinc-700 px-2 py-1 text-xs text-zinc-300 hover:bg-zinc-800 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
            >
              In/Out 초기화
            </button>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            disabled={!canSplitSelected}
            onClick={() =>
              selectedClip && splitClipAt(selectedClip.id, currentTime)
            }
            className="min-h-7 rounded border border-zinc-700 bg-zinc-800 px-2.5 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            분할
          </button>
          <button
            type="button"
            disabled={!selectedClip || selectedIndex <= 0}
            onClick={() => selectedClip && moveClipBy(selectedClip.id, -1)}
            className="min-h-7 rounded border border-zinc-700 bg-zinc-800 px-2 py-1 text-xs text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            앞으로
          </button>
          <button
            type="button"
            disabled={!selectedClip || selectedIndex >= clips.length - 1}
            onClick={() => selectedClip && moveClipBy(selectedClip.id, 1)}
            className="min-h-7 rounded border border-zinc-700 bg-zinc-800 px-2 py-1 text-xs text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            뒤로
          </button>
          <button
            type="button"
            disabled={!selectedClip}
            onClick={() => selectedClip && deleteClip(selectedClip.id)}
            className="min-h-7 rounded border border-red-800/80 bg-red-950/50 px-2.5 py-1 text-xs font-medium text-red-200 hover:bg-red-900/60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            클립 삭제
          </button>
        </div>
      </div>

      {/* 현재 In / Out 상태 요약 */}
      {(activeMarkIn !== null || activeMarkOut !== null) && activeMedia && (
        <div
          data-testid="inout-readout"
          className="flex flex-wrap items-center gap-3 text-[11px] font-mono text-zinc-300"
        >
          <span className="text-emerald-300">
            In: {formatTimecode(activeMarkIn ?? 0, effectiveFps)}
          </span>
          <span className="text-amber-300">
            Out:{" "}
            {formatTimecode(
              activeMarkOut ?? activeMedia.durationSec,
              effectiveFps,
            )}
          </span>
          <span className="text-zinc-400">
            구간 길이:{" "}
            {formatDurationMs(
              Math.max(
                0,
                (activeMarkOut ?? activeMedia.durationSec) -
                  (activeMarkIn ?? 0),
              ),
            )}
          </span>
        </div>
      )}

      {/* 저장 오류 / 완료 안내 */}
      {exportError && (
        <div
          ref={revealNotice}
          role="alert"
          className="flex items-center justify-between gap-2 rounded-md border border-red-800 bg-red-950/60 px-3 py-2 text-xs text-red-200"
        >
          <span>{exportError}</span>
          <button
            type="button"
            onClick={clearExportNotice}
            className="min-h-6 shrink-0 rounded border border-red-700/80 px-2 text-[11px] text-red-100 hover:bg-red-900/50"
          >
            닫기
          </button>
        </div>
      )}

      {lastExportResult && (
        <div
          ref={revealNotice}
          role="status"
          aria-live="polite"
          className="flex items-start justify-between gap-2 rounded-md border border-emerald-800/80 bg-emerald-950/40 px-3 py-2 text-xs text-emerald-200"
        >
          <div className="space-y-1">
            <p className="font-medium">
              {lastExportResult.mode === "merge"
                ? lastExportResult.usedReencode
                  ? "정밀 재인코딩 병합(MKV)이 완료되었습니다."
                  : "무손실 영상 병합이 완료되었습니다."
                : `개별 컷 ${lastExportResult.outputPaths.length}건 저장이 완료되었습니다.`}
            </p>
            <ul className="space-y-0.5 font-mono text-[11px] text-emerald-100/90">
              {lastExportResult.outputPaths.map((path) => (
                <li key={path} className="break-all">
                  {path}
                </li>
              ))}
            </ul>
            {lastExportResult.fallbackNotice && (
              <p className="break-all text-amber-200">
                {lastExportResult.fallbackNotice}
              </p>
            )}
            {lastExportResult.mode === "merge" && (
              <button
                type="button"
                disabled={isJobRunning}
                onClick={() =>
                  void sendMergedFile(lastExportResult.outputPaths[0])
                }
                className="min-h-7 rounded border border-emerald-600 bg-emerald-900/60 px-2.5 font-medium text-emerald-50 hover:bg-emerald-800/70 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
              >
                STT 자막 생성으로 보내기
              </button>
            )}
          </div>
          <button
            type="button"
            onClick={clearExportNotice}
            className="min-h-6 shrink-0 rounded border border-emerald-700/80 px-2 text-[11px] text-emerald-100 hover:bg-emerald-900/50"
          >
            닫기
          </button>
        </div>
      )}

      {/* 단일 트랙 클립 시퀀스 레인 (드래그 앤 드롭 순서 변경) */}
      {clips.length === 0 ? (
        <p className="rounded border border-dashed border-zinc-800 px-3 py-4 text-center text-xs text-zinc-400">
          타임라인에 배치된 컷 클립이 없습니다. 동영상을 불러오거나 미디어 목록에서 타임라인에 추가하세요.
        </p>
      ) : (
        <ol
          aria-label="단일 트랙 컷 클립 순서"
          className="flex gap-2 overflow-x-auto pb-1"
        >
          {clips.map((clip, index) => {
            const isSelected = clip.id === selectedClipId;
            const clipDuration = Math.max(0, clip.sourceEndSec - clip.sourceStartSec);
            const { stem, ext } = splitFileNameExtension(clip.fileName);
            const isDropTarget = dragOverIndex === index && dragIndex !== index;

            return (
              <li
                key={clip.id}
                draggable
                data-testid={`timeline-clip-${index}`}
                onDragStart={(e) => {
                  setDragIndex(index);
                  e.dataTransfer.effectAllowed = "move";
                  e.dataTransfer.setData("text/plain", String(index));
                }}
                onDragOver={(e) => {
                  e.preventDefault();
                  e.dataTransfer.dropEffect = "move";
                  if (dragOverIndex !== index) {
                    setDragOverIndex(index);
                  }
                }}
                onDragLeave={() => {
                  if (dragOverIndex === index) {
                    setDragOverIndex(null);
                  }
                }}
                onDrop={(e) => {
                  e.preventDefault();
                  const fromRaw =
                    dragIndex ??
                    Number.parseInt(e.dataTransfer.getData("text/plain"), 10);
                  if (Number.isInteger(fromRaw) && fromRaw !== index) {
                    reorderClip(fromRaw, index);
                  }
                  setDragIndex(null);
                  setDragOverIndex(null);
                }}
                onDragEnd={() => {
                  setDragIndex(null);
                  setDragOverIndex(null);
                }}
                className={`min-w-44 max-w-64 shrink-0 rounded-md border transition-colors ${
                  isDropTarget
                    ? "border-emerald-400 bg-emerald-950/40 ring-1 ring-emerald-400"
                    : isSelected
                      ? "border-blue-500 bg-blue-950/50"
                      : "border-zinc-800 bg-zinc-900/80 hover:border-zinc-700"
                }`}
              >
                <button
                  type="button"
                  onClick={() => handleSelectClip(clip)}
                  aria-current={isSelected ? "true" : undefined}
                  className="flex w-full cursor-grab flex-col items-start gap-1 px-2.5 py-2 text-left active:cursor-grabbing focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-blue-400"
                >
                  <div className="flex w-full items-center justify-between gap-2">
                    <span className="rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[10px] text-zinc-300">
                      #{index + 1}
                    </span>
                    <span className="font-mono text-[10px] text-zinc-400">
                      {formatDurationMs(clipDuration)}
                    </span>
                  </div>
                  <span className="filename-ellipsis w-full text-xs font-medium text-zinc-100">
                    <span>{stem}</span>
                    {ext}
                  </span>
                  <span className="font-mono text-[10px] text-zinc-400">
                    {formatDurationMs(clip.sourceStartSec)} ~{" "}
                    {formatDurationMs(clip.sourceEndSec)}
                  </span>
                  {!clip.mediaId && (
                    <span className="text-[10px] font-medium text-amber-300">
                      원본 파일 없음 · 다시 불러오면 연결됩니다
                    </span>
                  )}
                </button>
              </li>
            );
          })}
        </ol>
      )}
    </div>
  );
}
