import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
} from "react";
import { buildMediaStreamUrl } from "../services/media";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { findActiveSubtitles, useSubtitleStore } from "../stores/subtitleStore";
import type { SubtitleContent } from "../types/subtitle";
import { hasTranslation, subtitleText } from "../utils/subtitle";
import { useTimelineStore } from "../stores/timelineStore";
import type { MediaMetadata } from "../types/media";
import {
  findAdjacentKeyframe,
  formatDurationMs,
  formatTimecode,
  resolveEffectiveFps,
} from "../utils/timecode";
import { TimelineCanvas } from "./TimelineCanvas";
import { isModalDialogOpen } from "./useModalDialog";

const PLAYBACK_RATES = [0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4];

interface VideoPlayerProps {
  media: MediaMetadata | null;
}

type VideoWithFrameCallback = HTMLVideoElement & {
  requestVideoFrameCallback?: (
    callback: (now: DOMHighResTimeStamp, metadata: { mediaTime: number }) => void,
  ) => number;
  cancelVideoFrameCallback?: (handle: number) => void;
};

export function VideoPlayer({ media }: VideoPlayerProps) {
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const [decodeError, setDecodeError] = useState<string | null>(null);

  const currentTime = useMediaStore((s) => s.currentTime);
  const isPlaying = useMediaStore((s) => s.isPlaying);
  const volume = useMediaStore((s) => s.volume);
  const playbackRate = useMediaStore((s) => s.playbackRate);
  const loopEnabled = useMediaStore((s) => s.loopEnabled);
  const proxyAttemptStage = useMediaStore((s) => s.proxyAttemptStage);
  const setCurrentTime = useMediaStore((s) => s.setCurrentTime);
  const setIsPlaying = useMediaStore((s) => s.setIsPlaying);
  const changeVolume = useMediaStore((s) => s.changeVolume);
  const setPlaybackRate = useMediaStore((s) => s.setPlaybackRate);
  const toggleLoop = useMediaStore((s) => s.toggleLoop);
  const stepFrame = useMediaStore((s) => s.stepFrame);
  const requestProxy = useMediaStore((s) => s.requestProxy);
  const strip = useMediaStore((s) => (media ? s.strips[media.id] : null));
  const stripLoading = useMediaStore(
    (s) => media !== null && s.loadingStripId === media.id,
  );
  const loadStrip = useMediaStore((s) => s.loadStrip);
  const job = useJobStore((s) => s.job);
  const timelineClips = useTimelineStore((s) => s.clips);
  const selectedClipId = useTimelineStore((s) => s.selectedClipId);
  const markMediaId = useTimelineStore((s) => s.markMediaId);
  const markInSec = useTimelineStore((s) => s.markInSec);
  const markOutSec = useTimelineStore((s) => s.markOutSec);
  const storedSegments = useSubtitleStore((s) => s.segments);
  const previewContent = useSubtitleStore((s) => s.previewContent);
  const setPreviewContent = useSubtitleStore((s) => s.setPreviewContent);
  const selectedSubtitleId = useSubtitleStore((s) => s.selectedSegmentId);
  const selectSubtitle = useSubtitleStore((s) => s.selectSegment);

  const subtitleSegments = useMemo(
    () =>
      storedSegments.map((seg) => ({
        ...seg,
        text: subtitleText(seg, previewContent),
      })),
    [previewContent, storedSegments],
  );

  const activeSubtitles = useMemo(
    () => findActiveSubtitles(subtitleSegments, currentTime),
    [currentTime, subtitleSegments],
  );

  const subtitleMaxSec = useMemo(
    () =>
      subtitleSegments.reduce(
        (max, seg) => Math.max(max, seg.endMs / 1000),
        0,
      ),
    [subtitleSegments],
  );

  const clipOverlays = useMemo(() => {
    if (!media) {
      return [];
    }
    return timelineClips
      .filter((clip) => clip.mediaId === media.id)
      .map((clip) => ({
        id: clip.id,
        startSec: clip.sourceStartSec,
        endSec: clip.sourceEndSec,
        selected: clip.id === selectedClipId,
      }));
  }, [media, selectedClipId, timelineClips]);

  const activeMarkIn = media && markMediaId === media.id ? markInSec : null;
  const activeMarkOut = media && markMediaId === media.id ? markOutSec : null;

  const streamUrl =
    media && media.playbackStrategy !== "needs_proxy"
      ? buildMediaStreamUrl(media.streamKey)
      : "";

  const effectiveFps = media ? resolveEffectiveFps(media.fps) : 30;
  const durationSec = media?.durationSec ?? 0;
  const timelineDurationSec = durationSec > 0 ? durationSec : subtitleMaxSec;
  const totalFrames = Math.max(0, Math.floor(durationSec * effectiveFps));
  const currentFrame = Math.min(
    totalFrames,
    Math.max(0, Math.round(currentTime * effectiveFps)),
  );
  const isJobRunning = job?.status === "running";

  // 반복 구간: In/Out 지정 구간, 선택한 컷, 영상 전체 순으로 정한다.
  const selectedOverlay = clipOverlays.find((clip) => clip.selected);
  const hasMarks = activeMarkIn !== null || activeMarkOut !== null;
  const loopStartSec = hasMarks
    ? (activeMarkIn ?? 0)
    : (selectedOverlay?.startSec ?? 0);
  const loopEndSec = hasMarks
    ? (activeMarkOut ?? durationSec)
    : (selectedOverlay?.endSec ?? durationSec);

  useEffect(() => {
    if (media) {
      void loadStrip(media.id);
    }
  }, [loadStrip, media]);

  useEffect(() => {
    setDecodeError(null);
  }, [media?.id, media?.streamKey]);

  useEffect(() => {
    if (videoRef.current) {
      videoRef.current.volume = volume / 100;
    }
  }, [streamUrl, volume]);

  useEffect(() => {
    const video = videoRef.current;
    if (video) {
      // 새 영상을 읽기 시작하면 playbackRate가 defaultPlaybackRate로 초기화된다.
      video.defaultPlaybackRate = playbackRate;
      video.playbackRate = playbackRate;
    }
  }, [playbackRate, streamUrl]);

  /** 재생 위치를 상태에 반영하고, 반복 구간의 끝에 닿으면 처음으로 되돌린다. */
  const syncPlaybackTime = useCallback(
    (video: HTMLVideoElement, timeSec: number) => {
      if (loopEnabled && !video.paused) {
        if (video.seeking) {
          return;
        }
        // 시작 지점으로 이동하면 바로 앞 프레임이 표시될 수 있어 시작 쪽에는 여유를 둔다.
        if (
          timeSec >= loopEndSec - 0.5 / effectiveFps ||
          timeSec < loopStartSec - 0.5
        ) {
          video.currentTime = loopStartSec;
          setCurrentTime(loopStartSec);
          return;
        }
      }
      setCurrentTime(timeSec);
    },
    [effectiveFps, loopEnabled, loopEndSec, loopStartSec, setCurrentTime],
  );

  // 클립 선택 등 외부 상태 변경으로 currentTime이 이동했을 때 <video> 위치를 동기화한다.
  useEffect(() => {
    const video = videoRef.current;
    if (!video || !streamUrl || isPlaying) {
      return;
    }
    if (Math.abs(video.currentTime - currentTime) > 0.05) {
      try {
        video.currentTime = currentTime;
      } catch {
        // 메타데이터 로드 전 예외 무시
      }
    }
  }, [currentTime, isPlaying, streamUrl]);

  // 재생 중 60fps에 가깝게 타임코드·타임라인 재생 헤드를 동기화한다.
  useEffect(() => {
    const video = videoRef.current as VideoWithFrameCallback | null;
    if (!video || !isPlaying) {
      return;
    }

    let cancelled = false;
    let vfcHandle: number | null = null;
    let rafHandle: number | null = null;

    if (typeof video.requestVideoFrameCallback === "function") {
      const onFrame = (_now: number, frameMeta: { mediaTime: number }) => {
        if (cancelled) {
          return;
        }
        syncPlaybackTime(
          video,
          Number.isFinite(frameMeta.mediaTime)
            ? frameMeta.mediaTime
            : video.currentTime,
        );
        vfcHandle = video.requestVideoFrameCallback?.(onFrame) ?? null;
      };
      vfcHandle = video.requestVideoFrameCallback(onFrame);
    } else {
      const tick = () => {
        if (cancelled) {
          return;
        }
        syncPlaybackTime(video, video.currentTime);
        rafHandle = requestAnimationFrame(tick);
      };
      rafHandle = requestAnimationFrame(tick);
    }

    return () => {
      cancelled = true;
      if (vfcHandle !== null) {
        video.cancelVideoFrameCallback?.(vfcHandle);
      }
      if (rafHandle !== null) {
        cancelAnimationFrame(rafHandle);
      }
    };
  }, [isPlaying, syncPlaybackTime]);

  const seekTo = useCallback(
    (targetSec: number) => {
      const clamped = Math.max(0, Math.min(timelineDurationSec, targetSec));
      setCurrentTime(clamped);
      const video = videoRef.current;
      if (video && streamUrl) {
        try {
          video.currentTime = clamped;
        } catch {
          // 메타데이터 로드 전 seek 예외는 loadedmetadata 시점에 재동기화한다.
        }
      }
    },
    [setCurrentTime, streamUrl, timelineDurationSec],
  );

  const togglePlayback = useCallback(async () => {
    const video = videoRef.current;
    if (!video || !media || !streamUrl) {
      return;
    }

    if (video.paused || video.ended) {
      try {
        await video.play();
        setIsPlaying(true);
      } catch (err) {
        setIsPlaying(false);
        setDecodeError(
          err instanceof Error
            ? `재생을 시작하지 못했습니다: ${err.message}`
            : "재생을 시작하지 못했습니다.",
        );
      }
    } else {
      video.pause();
      setIsPlaying(false);
    }
  }, [media, setIsPlaying, streamUrl]);

  const handleStepFrame = useCallback(
    (deltaFrames: number) => {
      if (!media) {
        return;
      }
      const video = videoRef.current;
      if (video && !video.paused) {
        video.pause();
      }
      const targetSec = stepFrame(deltaFrames);
      if (video && streamUrl) {
        try {
          video.currentTime = targetSec;
        } catch {
          // 메타데이터 준비 전이면 상태만 갱신
        }
      }
    },
    [media, stepFrame, streamUrl],
  );

  const handleStepKeyframe = useCallback(
    (direction: number) => {
      if (!media?.keyframeTimestampsSec.length) {
        handleStepFrame(direction);
        return;
      }
      const target = findAdjacentKeyframe(
        media.keyframeTimestampsSec,
        useMediaStore.getState().currentTime,
        effectiveFps,
        direction,
      );
      if (target === null) {
        return;
      }
      const video = videoRef.current;
      if (video && !video.paused) {
        video.pause();
      }
      seekTo(target);
    },
    [effectiveFps, handleStepFrame, media, seekTo],
  );

  const handleSeekSubmit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const input = e.currentTarget.elements[0] as HTMLInputElement;
    // 형식은 입력 칸의 pattern 속성이 제출 전에 검사한다.
    const [hours, mins, secs] = input.value.match(/\d{2}/g)!.map(Number);
    seekTo((hours * 60 + mins) * 60 + secs);
    input.value = "";
    input.blur();
  };

  // 플레이어 단축키 (Space: 재생/일시정지, ,/.: 이전/다음 프레임, ←/→: 이전/다음 키프레임, ↑/↓: 볼륨)
  useEffect(() => {
    if (!media) {
      return;
    }

    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const tag = target?.tagName;
      if (
        tag === "INPUT" ||
        tag === "TEXTAREA" ||
        tag === "SELECT" ||
        target?.isContentEditable ||
        e.defaultPrevented ||
        e.ctrlKey ||
        e.metaKey ||
        e.altKey ||
        isModalDialogOpen()
      ) {
        return;
      }

      if (e.key === " " && tag !== "BUTTON" && target?.getAttribute("role") !== "tab") {
        e.preventDefault();
        void togglePlayback();
      } else if (e.key === ",") {
        e.preventDefault();
        handleStepFrame(-1);
      } else if (e.key === ".") {
        e.preventDefault();
        handleStepFrame(1);
      } else if (e.shiftKey) {
        return;
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        handleStepKeyframe(-1);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        handleStepKeyframe(1);
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        changeVolume(5);
      } else if (e.key === "ArrowDown") {
        e.preventDefault();
        changeVolume(-5);
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [changeVolume, handleStepFrame, handleStepKeyframe, media, togglePlayback]);

  const handleVideoError = () => {
    if (!media) {
      return;
    }
    setIsPlaying(false);

    const attempted = proxyAttemptStage[media.id];
    const shouldForceTranscode = media.playbackStrategy === "proxy_ready";

    if (
      !isJobRunning &&
      ((!attempted && media.playbackStrategy === "direct") ||
        (shouldForceTranscode && attempted !== "transcode"))
    ) {
      setDecodeError(
        "WebView에서 원본 코덱을 직접 디코딩하지 못해 FFmpeg 인코딩 변환으로 자동 전환합니다.",
      );
      void requestProxy(media.id, { forceTranscode: shouldForceTranscode });
      return;
    }

    setDecodeError(
      "동영상을 재생하지 못했습니다. H.264 인코딩으로 변환하여 다시 시도해 주세요.",
    );
  };

  const controlsDisabled = !media || !streamUrl;
  const keyframeStepDisabled = !media?.keyframeTimestampsSec.length;

  return (
    <div className="flex flex-col gap-3">
      <div className="relative aspect-video max-h-[calc((100dvh-33rem)*0.55)] w-full overflow-hidden rounded-lg border border-zinc-800 bg-black">
        {media && streamUrl ? (
          <video
            key={media.streamKey}
            ref={videoRef}
            src={streamUrl}
            preload="metadata"
            playsInline
            onPlay={() => setIsPlaying(true)}
            onPause={() => setIsPlaying(false)}
            onEnded={(e) => {
              if (loopEnabled) {
                e.currentTarget.currentTime = loopStartSec;
                void e.currentTarget.play().catch(() => setIsPlaying(false));
                return;
              }
              setIsPlaying(false);
              setCurrentTime(durationSec);
            }}
            onLoadedMetadata={(e) => {
              const video = e.currentTarget;
              if (currentTime > 0 && Math.abs(video.currentTime - currentTime) > 0.05) {
                video.currentTime = Math.min(durationSec, currentTime);
              }
            }}
            onTimeUpdate={(e) => {
              syncPlaybackTime(e.currentTarget, e.currentTarget.currentTime);
            }}
            onSeeked={(e) => {
              setCurrentTime(e.currentTarget.currentTime);
            }}
            onError={handleVideoError}
            className="h-full w-full object-contain"
          />
        ) : (
          <div className="flex h-full w-full flex-col items-center justify-center gap-3 p-6 text-center">
            {media?.playbackStrategy === "needs_proxy" ? (
              <>
                <p className="text-sm font-medium text-zinc-200">
                  {isJobRunning
                    ? "WebView 호환 인코딩 영상을 준비하는 중입니다..."
                    : "WebView 직접 재생이 지원되지 않는 코덱/컨테이너입니다."}
                </p>
                {media.playbackNotice && (
                  <p className="max-w-md text-xs text-zinc-400">
                    {media.playbackNotice}
                  </p>
                )}
                {!isJobRunning && (
                  <button
                    type="button"
                    onClick={() => void requestProxy(media.id)}
                    className="min-h-8 rounded-md border border-blue-700 bg-blue-950/70 px-3 py-1.5 text-xs font-medium text-blue-100 hover:bg-blue-900/80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
                  >
                    인코딩 변환
                  </button>
                )}
              </>
            ) : (
              <p className="text-sm text-zinc-400">
                동영상 파일을 불러오거나 창에 드래그 앤 드롭하면 미리보기가 표시됩니다.
              </p>
            )}
          </div>
        )}

        {activeSubtitles.length > 0 && (
          <div
            data-testid="subtitle-overlay"
            className="pointer-events-none absolute inset-x-4 bottom-4 flex flex-col items-center gap-1"
          >
            {activeSubtitles.map((seg) => (
              <p
                key={seg.id}
                className="max-w-[92%] whitespace-pre-line rounded bg-black/80 px-3 py-1.5 text-center text-sm font-medium leading-snug text-white shadow-md sm:text-base"
              >
                {seg.text}
              </p>
            ))}
          </div>
        )}
      </div>

      {decodeError && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-700/80 bg-amber-950/40 px-3 py-2 text-xs text-amber-200"
        >
          <span>{decodeError}</span>
          {media && !isJobRunning && (
            <button
              type="button"
              onClick={() =>
                void requestProxy(media.id, { forceTranscode: true })
              }
              className="min-h-8 shrink-0 rounded border border-amber-600/80 bg-amber-900/60 px-2.5 py-1 text-xs font-medium text-amber-100 hover:bg-amber-800/70 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
            >
              H.264 인코딩 재생 시도
            </button>
          )}
        </div>
      )}

      {media?.playbackStrategy === "proxy_ready" && media.playbackNotice && (
        <p
          role="status"
          aria-live="polite"
          className="rounded-lg border border-blue-900/80 bg-blue-950/30 px-3 py-2 text-xs text-blue-200"
        >
          {media.playbackNotice}
        </p>
      )}

      <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-zinc-800 bg-zinc-900/70 px-3 py-2">
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => handleStepKeyframe(-1)}
            disabled={keyframeStepDisabled}
            className="min-h-8 min-w-8 rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            이전 키프레임
          </button>
          <button
            type="button"
            onClick={() => handleStepFrame(-1)}
            disabled={!media}
            className="min-h-8 min-w-8 rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            이전 프레임
          </button>
          <button
            type="button"
            onClick={() => void togglePlayback()}
            disabled={controlsDisabled}
            aria-pressed={isPlaying}
            className="min-h-8 min-w-16 rounded-md border border-blue-700/80 bg-blue-950/70 px-3.5 py-1 text-xs font-medium text-blue-100 hover:bg-blue-900/80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            {isPlaying ? "일시정지" : "재생"}
          </button>
          <button
            type="button"
            onClick={() => handleStepFrame(1)}
            disabled={!media}
            className="min-h-8 min-w-8 rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            다음 프레임
          </button>
          <button
            type="button"
            onClick={() => handleStepKeyframe(1)}
            disabled={keyframeStepDisabled}
            className="min-h-8 min-w-8 rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            다음 키프레임
          </button>
          <form onSubmit={handleSeekSubmit} className="flex items-center gap-1">
            <input
              type="text"
              required
              disabled={!media}
              inputMode="numeric"
              maxLength={8}
              pattern="[0-9]{2}:?[0-5][0-9]:?[0-5][0-9]"
              title="HHMMSS 형식으로 입력합니다. 예: 013000"
              placeholder="HHMMSS"
              aria-label="이동할 시간 (HHMMSS)"
              className="min-h-8 w-20 rounded-md border border-zinc-700 bg-zinc-950 px-2 py-1 font-mono text-xs text-zinc-100 focus:border-blue-400 focus:outline-none disabled:cursor-not-allowed disabled:opacity-40"
            />
            <button
              type="submit"
              disabled={!media}
              className="min-h-8 min-w-8 rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
            >
              이동
            </button>
          </form>
        </div>

        <div className="flex flex-wrap items-center gap-2 font-mono text-xs tabular-nums text-zinc-200">
          <select
            aria-label="재생 속도"
            value={playbackRate}
            disabled={!media}
            onChange={(e) => {
              setPlaybackRate(Number(e.target.value));
              // 이어서 재생 단축키를 쓸 수 있게 한다.
              e.target.blur();
            }}
            className="min-h-8 rounded-md border border-zinc-700 bg-zinc-800 px-2 py-1 text-xs text-zinc-100 focus:border-blue-400 focus:outline-none disabled:cursor-not-allowed disabled:opacity-40"
          >
            {PLAYBACK_RATES.map((rate) => (
              <option key={rate} value={rate}>
                {rate}x
              </option>
            ))}
          </select>
          {hasTranslation(storedSegments) && (
            <select
              aria-label="자막 표시"
              value={previewContent}
              title="미리보기에 표시할 자막입니다. 번역문이 없는 자막은 원문을 표시합니다."
              onChange={(e) => {
                setPreviewContent(e.target.value as SubtitleContent);
                e.target.blur();
              }}
              className="min-h-8 w-[4.5rem] rounded-md border border-zinc-700 bg-zinc-800 px-1.5 py-1 font-sans text-xs text-zinc-100 focus:border-blue-400 focus:outline-none"
            >
              <option value="original">원문</option>
              <option value="translation">번역문</option>
              <option value="both">동시</option>
            </select>
          )}
          <button
            type="button"
            aria-pressed={loopEnabled}
            disabled={!media}
            onClick={toggleLoop}
            title="In/Out 구간, 선택한 컷, 영상 전체 순으로 반복 구간을 정합니다."
            className="min-h-8 rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1 font-sans text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40 aria-pressed:border-blue-600 aria-pressed:bg-blue-950/80 aria-pressed:text-blue-200"
          >
            구간 반복
          </button>
          <span data-testid="timecode-readout">
            {formatTimecode(currentTime, effectiveFps)} /{" "}
            {formatTimecode(durationSec, effectiveFps)}
          </span>
          <span className="text-zinc-400" data-testid="duration-ms-readout">
            ({formatDurationMs(currentTime)})
          </span>
          <span className="text-zinc-400" data-testid="frame-counter">
            F {currentFrame} / {totalFrames}
          </span>
          <span
            className="text-zinc-400"
            data-testid="volume-readout"
            title="위/아래 방향키로 조절합니다."
          >
            볼륨 {volume}%
          </span>
        </div>
      </div>

      <TimelineCanvas
        key={media?.id}
        durationSec={timelineDurationSec}
        currentTime={currentTime}
        fps={effectiveFps}
        fileName={media?.fileName}
        keyframeTimestampsSec={media?.keyframeTimestampsSec ?? []}
        strip={strip}
        stripLoading={stripLoading}
        markInSec={activeMarkIn}
        markOutSec={activeMarkOut}
        clipOverlays={clipOverlays}
        subtitleSegments={subtitleSegments}
        selectedSubtitleId={selectedSubtitleId}
        onSelectSubtitle={selectSubtitle}
        disabled={timelineDurationSec <= 0}
        playing={isPlaying}
        onSeek={seekTo}
      />
    </div>
  );
}
