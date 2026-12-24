import { useEffect, useState } from "react";
import {
  subscribeExportCompleted,
  subscribeFfmpegReady,
  subscribeMediaUpdated,
  subscribeWindowFileDrop,
} from "../services/media";
import { isSubtitleFilePath } from "../services/subtitle";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { useSubtitleStore } from "../stores/subtitleStore";
import { useTimelineStore } from "../stores/timelineStore";
import type { MediaMetadata } from "../types/media";
import {
  formatDurationMs,
  formatFileSize,
  splitFileNameExtension,
} from "../utils/timecode";
import { CutTimelinePanel } from "./CutTimelinePanel";
import { ExportConfirmDialog } from "./ExportConfirmDialog";
import { SubtitlePanel } from "./SubtitlePanel";
import { VideoPlayer } from "./VideoPlayer";

function formatAudioSummary(media: MediaMetadata): string {
  if (!media.hasAudio || media.audioStreams.length === 0) {
    return "없음";
  }

  return media.audioStreams
    .map((stream) => {
      const parts = [stream.codec.toUpperCase()];
      if (stream.sampleRateHz) {
        parts.push(`${(stream.sampleRateHz / 1000).toFixed(1)}kHz`);
      }
      if (stream.channels) {
        parts.push(`${stream.channels}ch`);
      }
      if (stream.language) {
        parts.push(stream.language);
      }
      return parts.join(" · ");
    })
    .join(" / ");
}

function formatPlaybackBadge(media: MediaMetadata): {
  label: string;
  className: string;
} {
  if (media.playbackStrategy === "proxy_ready") {
    return {
      label: "인코딩 재생",
      className: "border-blue-700/80 bg-blue-950/60 text-blue-200",
    };
  }
  if (media.playbackStrategy === "needs_proxy") {
    return {
      label: "인코딩 필요",
      className: "border-amber-700/80 bg-amber-950/60 text-amber-200",
    };
  }
  return {
    label: "직접 스트리밍",
    className: "border-emerald-700/80 bg-emerald-950/60 text-emerald-200",
  };
}

export function EditWorkspace() {
  const [isDragOver, setIsDragOver] = useState(false);

  const items = useMediaStore((s) => s.items);
  const activeMediaId = useMediaStore((s) => s.activeMediaId);
  const loadingFiles = useMediaStore((s) => s.loadingFiles);
  const ffmpegAvailable = useMediaStore((s) => s.ffmpegAvailable);
  const downloadingFfmpeg = useMediaStore((s) => s.downloadingFfmpeg);
  const pendingLoadPaths = useMediaStore((s) => s.pendingLoadPaths);
  const probingKeyframesIds = useMediaStore((s) => s.probingKeyframesIds);
  const error = useMediaStore((s) => s.error);
  const failures = useMediaStore((s) => s.failures);
  const syncMediaItems = useMediaStore((s) => s.syncMediaItems);
  const syncFfmpegStatus = useMediaStore((s) => s.syncFfmpegStatus);
  const handleFfmpegReady = useMediaStore((s) => s.handleFfmpegReady);
  const retryFfmpegDownload = useMediaStore((s) => s.retryFfmpegDownload);
  const openFileDialog = useMediaStore((s) => s.openFileDialog);
  const loadPaths = useMediaStore((s) => s.loadPaths);
  const selectMedia = useMediaStore((s) => s.selectMedia);
  const removeMedia = useMediaStore((s) => s.removeMedia);
  const applyMediaUpdate = useMediaStore((s) => s.applyMediaUpdate);
  const requestProxy = useMediaStore((s) => s.requestProxy);
  const clearError = useMediaStore((s) => s.clearError);
  const addClipFromMedia = useTimelineStore((s) => s.addClipFromMedia);
  const handleExportCompleted = useTimelineStore(
    (s) => s.handleExportCompleted,
  );
  const isJobRunning = useJobStore((s) => s.job?.status === "running");

  const activeMedia =
    items.find((item) => item.id === activeMediaId) ?? null;

  useEffect(() => {
    let active = true;
    let unlistenMedia: (() => void) | undefined;
    let unlistenFfmpeg: (() => void) | undefined;
    let unlistenExport: (() => void) | undefined;
    let unlistenDrop: (() => void) | undefined;

    void syncMediaItems();
    void syncFfmpegStatus();

    void subscribeMediaUpdated((metadata) => {
      if (active) {
        applyMediaUpdate(metadata);
      }
    }).then((fn) => {
      if (active) {
        unlistenMedia = fn;
      } else {
        fn();
      }
    });

    void subscribeFfmpegReady((status) => {
      if (active) {
        handleFfmpegReady(status);
      }
    }).then((fn) => {
      if (active) {
        unlistenFfmpeg = fn;
      } else {
        fn();
      }
    });

    void subscribeExportCompleted((event) => {
      if (active) {
        handleExportCompleted(event);
      }
    }).then((fn) => {
      if (active) {
        unlistenExport = fn;
      } else {
        fn();
      }
    });

    void subscribeWindowFileDrop({
      onHover: (hovering) => {
        if (active) {
          setIsDragOver(hovering);
        }
      },
      onDrop: (paths) => {
        if (!active) {
          return;
        }
        const subtitlePaths = paths.filter(isSubtitleFilePath);
        const mediaPaths = paths.filter((p) => !isSubtitleFilePath(p));
        if (subtitlePaths.length > 0) {
          void useSubtitleStore.getState().importFromPath(subtitlePaths[0]);
        }
        if (mediaPaths.length > 0) {
          void loadPaths(mediaPaths);
        }
      },
    }).then((fn) => {
      if (active) {
        unlistenDrop = fn;
      } else {
        fn();
      }
    });

    return () => {
      active = false;
      unlistenMedia?.();
      unlistenFfmpeg?.();
      unlistenExport?.();
      unlistenDrop?.();
    };
  }, [
    applyMediaUpdate,
    handleExportCompleted,
    handleFfmpegReady,
    loadPaths,
    syncFfmpegStatus,
    syncMediaItems,
  ]);

  return (
    <section
      onDragOver={(e) => {
        e.preventDefault();
      }}
      onDrop={(e) => {
        e.preventDefault();
      }}
      className={`relative flex flex-1 flex-col gap-3 rounded-xl border bg-zinc-900/60 p-4 transition-colors ${
        isDragOver
          ? "border-blue-500 ring-2 ring-blue-500/40"
          : "border-zinc-800"
      }`}
    >
      <div className="flex items-center justify-between gap-3">
        <div>
          <h2 className="text-lg font-semibold text-zinc-50">
            동영상 편집 작업 영역
          </h2>
          <p className="mt-1 text-xs text-zinc-400">
            단일 또는 복수 동영상 파일을 불러와 수동 컷 편집(In/Out, 분할, 삭제, 순서 변경) 및 기본 설정 저장(병합·개별 컷)을 수행합니다. 원본 파일은 항상 읽기 전용으로 유지됩니다.
          </p>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <button
            type="button"
            onClick={() => void openFileDialog()}
            disabled={loadingFiles || downloadingFfmpeg}
            className="min-h-9 rounded-md border border-blue-700/80 bg-blue-950/70 px-3.5 py-1.5 text-xs font-medium text-blue-100 hover:bg-blue-900/80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50"
          >
            {downloadingFfmpeg
              ? "FFmpeg 다운로드 중..."
              : loadingFiles
                ? "불러오는 중..."
                : "동영상 불러오기"}
          </button>
        </div>
      </div>

      {downloadingFfmpeg && (
        <div
          role="status"
          aria-live="polite"
          className="rounded-lg border border-blue-800/80 bg-blue-950/40 px-4 py-3 text-xs text-blue-200"
        >
          최초 실행에 필요한 FFmpeg / FFprobe 런타임을 온디맨드 다운로드 및 SHA-256 검증하는 중입니다. 완료되면 선택한 동영상을 자동으로 불러옵니다.
        </div>
      )}

      {isDragOver && (
        <div
          role="status"
          aria-live="polite"
          className="rounded-lg border border-dashed border-blue-400 bg-blue-950/40 px-4 py-3 text-center text-xs font-medium text-blue-200"
        >
          여기에 동영상 파일을 놓아 불러오기를 시작하세요.
        </div>
      )}

      {(error || failures.length > 0) && (
        <div
          role="alert"
          className="flex flex-col gap-1.5 rounded-lg border border-red-800 bg-red-950/60 px-4 py-3 text-xs text-red-200"
        >
          <div className="flex items-start justify-between gap-3">
            <div className="space-y-1">
              {error && <p>{error}</p>}
              {failures.length > 0 && (
                <ul className="list-disc space-y-1 pl-4">
                  {failures.map((failure) => (
                    <li key={`${failure.path}-${failure.message}`}>
                      <span className="font-mono">{failure.path}</span>:{" "}
                      {failure.message}
                    </li>
                  ))}
                </ul>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-2">
              {ffmpegAvailable === false &&
                !downloadingFfmpeg &&
                pendingLoadPaths.length > 0 && (
                  <button
                    type="button"
                    onClick={() => void retryFfmpegDownload()}
                    className="min-h-7 shrink-0 rounded border border-blue-700/80 bg-blue-950/70 px-2.5 py-0.5 text-xs text-blue-100 hover:bg-blue-900/70 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
                  >
                    FFmpeg 다시 다운로드
                  </button>
                )}
              <button
                type="button"
                onClick={clearError}
                className="min-h-7 shrink-0 rounded border border-red-700/80 px-2 py-0.5 text-xs text-red-100 hover:bg-red-900/50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
              >
                닫기
              </button>
            </div>
          </div>
        </div>
      )}

      <div className="grid shrink-0 grid-cols-[minmax(0,2fr)_minmax(280px,1fr)] gap-4">
        <VideoPlayer media={activeMedia} />

        {/* 정보 열은 플레이어 열의 높이를 따르고, 넘치는 내용은 열 안에서 스크롤한다. */}
        <div className="flex flex-col gap-3 overflow-y-auto [contain:size]">
          <div className="flex min-h-36 flex-1 flex-col rounded-lg border border-zinc-800 bg-zinc-950/70 p-3.5">
            <div className="flex items-center justify-between gap-2">
              <h3 className="text-xs font-semibold text-zinc-200">
                불러온 미디어 ({items.length})
              </h3>
              <span className="text-[11px] text-zinc-500">
                드래그 앤 드롭 지원
              </span>
            </div>

            {items.length === 0 ? (
              <p className="mt-3 rounded border border-dashed border-zinc-800 px-3 py-5 text-center text-xs text-zinc-400">
                불러온 동영상이 없습니다. 상단 버튼으로 파일을 선택하거나 창에 끌어다 놓으세요.
              </p>
            ) : (
              <ul className="mt-3 min-h-0 space-y-1.5 overflow-y-auto pr-1">
                {items.map((item) => {
                  const isActive = item.id === activeMedia?.id;
                  const { stem, ext } = splitFileNameExtension(item.fileName);
                  return (
                    <li
                      key={item.id}
                      className={`flex items-center gap-1.5 rounded-md border px-2 py-1.5 transition-colors ${
                        isActive
                          ? "border-blue-600/80 bg-blue-950/40"
                          : "border-zinc-800 bg-zinc-900/60 hover:border-zinc-700"
                      }`}
                    >
                      <button
                        type="button"
                        onClick={() => selectMedia(item.id)}
                        aria-current={isActive ? "true" : undefined}
                        className="flex min-h-8 min-w-0 flex-1 flex-col items-start justify-center text-left focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-blue-400"
                      >
                        <span className="filename-ellipsis w-full text-xs font-medium text-zinc-100">
                          <span>{stem}</span>
                          {ext}
                        </span>
                        <span className="mt-0.5 font-mono text-[11px] text-zinc-400">
                          {item.width}×{item.height} ·{" "}
                          {item.fps > 0 ? `${item.fps.toFixed(2)}fps` : "N/A"} ·{" "}
                          {formatDurationMs(item.durationSec)}
                        </span>
                      </button>

                      <button
                        type="button"
                        onClick={() => addClipFromMedia(item)}
                        aria-label={`${item.fileName} 타임라인에 추가`}
                        className="min-h-7 shrink-0 rounded border border-blue-800/80 bg-blue-950/60 px-2 text-xs text-blue-200 hover:bg-blue-900/70 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
                      >
                        + 트랙
                      </button>

                      <button
                        type="button"
                        onClick={() => void removeMedia(item.id)}
                        aria-label={`${item.fileName} 목록에서 제거`}
                        className="min-h-7 min-w-7 shrink-0 rounded border border-zinc-700/80 bg-zinc-800/80 px-2 text-xs text-zinc-300 hover:border-red-700 hover:bg-red-950/60 hover:text-red-200 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
                      >
                        제거
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
          </div>

          <div className="shrink-0 rounded-lg border border-zinc-800 bg-zinc-950/70 p-3.5">
            <div className="flex items-center justify-between gap-2">
              <h3 className="text-xs font-semibold text-zinc-200">
                미디어 메타데이터
              </h3>
              {activeMedia && (
                <span
                  className={`rounded border px-2 py-0.5 text-[11px] font-medium ${formatPlaybackBadge(activeMedia).className}`}
                >
                  {formatPlaybackBadge(activeMedia).label}
                </span>
              )}
            </div>

            {activeMedia ? (
              <dl className="mt-3 space-y-1 text-xs">
                <div className="flex justify-between gap-3">
                  <dt className="shrink-0 text-zinc-400">컨테이너</dt>
                  <dd className="truncate font-mono text-zinc-200">
                    {activeMedia.containerFormat}
                  </dd>
                </div>
                <div className="flex justify-between gap-3">
                  <dt className="shrink-0 text-zinc-400">해상도</dt>
                  <dd className="font-mono text-zinc-200">
                    {activeMedia.width} × {activeMedia.height}
                  </dd>
                </div>
                <div className="flex justify-between gap-3">
                  <dt className="shrink-0 text-zinc-400">프레임레이트</dt>
                  <dd className="font-mono text-zinc-200">
                    {activeMedia.fps > 0
                      ? `${activeMedia.fps.toFixed(2)} fps (${activeMedia.fpsRational})`
                      : "알 수 없음"}
                  </dd>
                </div>
                <div className="flex justify-between gap-3">
                  <dt className="shrink-0 text-zinc-400">비디오 코덱</dt>
                  <dd className="font-mono text-zinc-200">
                    {activeMedia.videoCodec.toUpperCase()}
                    {activeMedia.pixelFormat
                      ? ` (${activeMedia.pixelFormat})`
                      : ""}
                  </dd>
                </div>
                <div className="flex justify-between gap-3">
                  <dt className="shrink-0 text-zinc-400">재생 시간</dt>
                  <dd className="font-mono text-zinc-200">
                    {formatDurationMs(activeMedia.durationSec)}
                  </dd>
                </div>
                <div className="flex justify-between gap-3">
                  <dt className="shrink-0 text-zinc-400">오디오</dt>
                  <dd className="text-right font-mono text-zinc-200">
                    {activeMedia.hasAudio
                      ? `있음 · ${formatAudioSummary(activeMedia)}`
                      : "없음"}
                  </dd>
                </div>
                <div className="flex justify-between gap-3">
                  <dt className="shrink-0 text-zinc-400">키프레임</dt>
                  <dd className="font-mono text-zinc-200">
                    {activeMedia.keyframesLoaded
                      ? `${activeMedia.keyframeTimestampsSec.length.toLocaleString()}개`
                      : probingKeyframesIds[activeMedia.id]
                        ? "분석 중..."
                        : "대기 중"}
                  </dd>
                </div>
                <div className="flex justify-between gap-3">
                  <dt className="shrink-0 text-zinc-400">파일 크기</dt>
                  <dd className="font-mono text-zinc-200">
                    {formatFileSize(activeMedia.fileSizeBytes)}
                  </dd>
                </div>

                {activeMedia.playbackStrategy !== "proxy_ready" && (
                  <div className="pt-2">
                    <button
                      type="button"
                      disabled={isJobRunning}
                      onClick={() =>
                        void requestProxy(activeMedia.id, {
                          forceTranscode:
                            activeMedia.playbackStrategy === "direct",
                        })
                      }
                      className="min-h-8 w-full rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1.5 text-xs font-medium text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
                    >
                      {activeMedia.playbackStrategy === "needs_proxy"
                        ? "인코딩 변환"
                        : "H.264 인코딩으로 전환"}
                    </button>
                  </div>
                )}
              </dl>
            ) : (
              <p className="mt-3 text-xs text-zinc-400">
                미디어를 선택하면 해상도, FPS, 코덱, 재생 시간, 오디오 및 키프레임 정보가 표시됩니다.
              </p>
            )}
          </div>
        </div>
      </div>

      <div className="flex flex-[1_0_6rem] flex-col gap-3 overflow-y-auto">
        <CutTimelinePanel activeMedia={activeMedia} />
        <SubtitlePanel activeMediaFileName={activeMedia?.fileName ?? null} />
      </div>

      <ExportConfirmDialog />
    </section>
  );
}
