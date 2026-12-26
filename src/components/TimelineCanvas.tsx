import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from "react";
import { buildMediaStreamUrl } from "../services/media";
import type { TimelineStrip } from "../types/media";
import type { SubtitleSegment } from "../types/subtitle";
import {
  computeFrameStepTime,
  computeRulerInterval,
  formatRulerLabel,
  formatDurationMs,
} from "../utils/timecode";
import {
  MIN_VIEW_SEC,
  moveView,
  resolveView,
  revealTime,
  waveformColumns,
  zoomView,
  type TimelineView,
} from "../utils/timelineView";

export interface TimelineCanvasClipOverlay {
  id: string;
  startSec: number;
  endSec: number;
  selected: boolean;
}

export interface TimelineCanvasProps {
  durationSec: number;
  currentTime: number;
  fps: number;
  fileName?: string;
  keyframeTimestampsSec: number[];
  strip?: TimelineStrip | null;
  stripLoading?: boolean;
  markInSec?: number | null;
  markOutSec?: number | null;
  clipOverlays?: TimelineCanvasClipOverlay[];
  subtitleSegments?: SubtitleSegment[];
  selectedSubtitleId?: string | null;
  onSelectSubtitle?: (segmentId: string) => void;
  disabled?: boolean;
  playing?: boolean;
  onSeek: (timeSec: number) => void;
}

const TIMELINE_HEIGHT = 156;
const RULER_HEIGHT = 30;
const VIDEO_TRACK_TOP = 38;
const VIDEO_TRACK_HEIGHT = 38;
const WAVEFORM_TRACK_TOP = 80;
const WAVEFORM_TRACK_HEIGHT = 30;
const SUBTITLE_TRACK_TOP = 114;
const SUBTITLE_TRACK_HEIGHT = 32;
const HORIZONTAL_PADDING = 12;
const FINE_SCRUB_RATIO = 0.1;
const BUTTON_ZOOM_FACTOR = 0.5;
const MAX_KEYFRAME_TICKS = 800;
const MAX_PEAK = 128;

export function TimelineCanvas({
  durationSec,
  currentTime,
  fps,
  fileName,
  keyframeTimestampsSec,
  strip = null,
  stripLoading = false,
  markInSec = null,
  markOutSec = null,
  clipOverlays = [],
  subtitleSegments = [],
  selectedSubtitleId = null,
  onSelectSubtitle,
  disabled = false,
  playing = false,
  onSeek,
}: TimelineCanvasProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [canvasWidth, setCanvasWidth] = useState(640);
  const [isScrubbing, setIsScrubbing] = useState(false);
  const [view, setView] = useState<TimelineView>(null);
  const {
    startSec: viewStart,
    lengthSec: viewLength,
    endSec: viewEnd,
  } = resolveView(view, durationSec);

  const [thumbnails, setThumbnails] = useState<HTMLImageElement | null>(null);
  const thumbnailsKey = strip?.thumbnailsKey;
  useEffect(() => {
    setThumbnails(null);
    const url = thumbnailsKey ? buildMediaStreamUrl(thumbnailsKey) : "";
    if (!url) {
      return;
    }
    const image = new Image();
    image.onload = () => setThumbnails(image);
    image.src = url;
    return () => {
      image.onload = null;
    };
  }, [thumbnailsKey]);

  // 재생 중 매 프레임 다시 계산하지 않도록 보이는 구간이 바뀔 때만 구한다.
  const waveform = useMemo(
    () =>
      strip && viewLength > 0
        ? waveformColumns(
            strip.peaks,
            strip.peaksPerSec,
            viewStart,
            viewLength,
            Math.max(1, canvasWidth - HORIZONTAL_PADDING * 2),
          )
        : [],
    [canvasWidth, strip, viewLength, viewStart],
  );

  const pendingSeekRef = useRef<number | null>(null);
  const rafSeekRef = useRef<number | null>(null);
  const scrubRef = useRef({ clientX: 0, timeSec: 0 });
  const previousTimeRef = useRef(currentTime);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) {
      return;
    }

    const updateWidth = () => {
      const next = Math.max(240, Math.floor(el.clientWidth));
      setCanvasWidth((prev) => (prev === next ? prev : next));
    };

    updateWidth();
    if (typeof ResizeObserver === "undefined") {
      return;
    }

    const observer = new ResizeObserver(updateWidth);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    return () => {
      if (rafSeekRef.current !== null) {
        cancelAnimationFrame(rafSeekRef.current);
      }
    };
  }, []);

  // 재생 위치가 보이는 구간을 벗어나면 따라간다. 재생 중 다른 곳을 보고 있으면 그대로 둔다.
  useEffect(() => {
    const previous = previousTimeRef.current;
    previousTimeRef.current = currentTime;
    if (currentTime === previous) {
      return;
    }
    setView((prev) => {
      const { startSec, endSec } = resolveView(prev, durationSec);
      const wasVisible = previous >= startSec && previous <= endSec;
      return playing && !wasVisible
        ? prev
        : revealTime(prev, durationSec, currentTime, isScrubbing);
    });
  }, [currentTime, durationSec, isScrubbing, playing]);

  // React의 onWheel은 passive로 등록되어 WebView의 화면 확대를 막지 못하므로 직접 등록한다.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || disabled || durationSec <= 0) {
      return;
    }
    const onWheel = (e: WheelEvent) => {
      const rect = canvas.getBoundingClientRect();
      const trackWidth = Math.max(1, rect.width - HORIZONTAL_PADDING * 2);
      if (e.ctrlKey || e.metaKey) {
        e.preventDefault();
        const ratio = (e.clientX - rect.left - HORIZONTAL_PADDING) / trackWidth;
        const anchor = Math.max(0, Math.min(1, ratio));
        const factor = Math.exp(e.deltaY * 0.002);
        setView((prev) => zoomView(prev, durationSec, factor, anchor));
        return;
      }
      const deltaPx = e.deltaX || (e.shiftKey ? e.deltaY : 0);
      if (deltaPx !== 0) {
        e.preventDefault();
        setView((prev) => {
          const { startSec, lengthSec } = resolveView(prev, durationSec);
          const movedSec = (deltaPx / trackWidth) * lengthSec;
          return moveView(prev, durationSec, startSec + movedSec);
        });
      }
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, [disabled, durationSec]);

  const zoomByButton = (factor: number) => {
    const ratio = (currentTime - viewStart) / viewLength;
    const anchor = ratio >= 0 && ratio <= 1 ? ratio : 0.5;
    setView((prev) => zoomView(prev, durationSec, factor, anchor));
  };

  const scheduleSeek = useCallback(
    (timeSec: number, immediate = false) => {
      const safeDuration = durationSec > 0 ? durationSec : 0;
      const clamped = Math.max(0, Math.min(safeDuration, timeSec));

      if (immediate) {
        pendingSeekRef.current = null;
        if (rafSeekRef.current !== null) {
          cancelAnimationFrame(rafSeekRef.current);
          rafSeekRef.current = null;
        }
        onSeek(clamped);
        return;
      }

      pendingSeekRef.current = clamped;
      if (rafSeekRef.current === null) {
        rafSeekRef.current = requestAnimationFrame(() => {
          rafSeekRef.current = null;
          if (pendingSeekRef.current !== null) {
            const target = pendingSeekRef.current;
            pendingSeekRef.current = null;
            onSeek(target);
          }
        });
      }
    },
    [durationSec, onSeek],
  );

  const clientXToTime = useCallback(
    (clientX: number): number => {
      const canvas = canvasRef.current;
      if (!canvas || durationSec <= 0) {
        return 0;
      }
      const rect = canvas.getBoundingClientRect();
      const trackWidth = Math.max(1, rect.width - HORIZONTAL_PADDING * 2);
      const ratio = (clientX - rect.left - HORIZONTAL_PADDING) / trackWidth;
      return viewStart + ratio * viewLength;
    },
    [durationSec, viewLength, viewStart],
  );

  const hitTestSubtitle = useCallback(
    (clientX: number, clientY: number): SubtitleSegment | null => {
      const canvas = canvasRef.current;
      if (!canvas || durationSec <= 0 || subtitleSegments.length === 0) {
        return null;
      }
      const rect = canvas.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) {
        return null;
      }
      const scaleY = TIMELINE_HEIGHT / rect.height;
      const localY = (clientY - rect.top) * scaleY;
      if (
        localY < SUBTITLE_TRACK_TOP ||
        localY > SUBTITLE_TRACK_TOP + SUBTITLE_TRACK_HEIGHT
      ) {
        return null;
      }

      const localX = clientX - rect.left;
      const trackLeft = HORIZONTAL_PADDING;
      const trackWidth = Math.max(1, rect.width - HORIZONTAL_PADDING * 2);

      const toX = (sec: number) =>
        trackLeft + ((sec - viewStart) / viewLength) * trackWidth;

      for (let i = subtitleSegments.length - 1; i >= 0; i -= 1) {
        const seg = subtitleSegments[i];
        const x1 = toX(seg.startMs / 1000);
        const x2 = Math.max(x1 + 6, toX(seg.endMs / 1000));
        if (localX >= x1 && localX <= x2) {
          return seg;
        }
      }
      return null;
    },
    [durationSec, subtitleSegments, viewLength, viewStart],
  );

  const handlePointerDown = (e: PointerEvent<HTMLCanvasElement>) => {
    if (disabled || durationSec <= 0) {
      return;
    }
    e.currentTarget.focus();

    const hitSub = e.shiftKey ? null : hitTestSubtitle(e.clientX, e.clientY);
    if (hitSub) {
      onSelectSubtitle?.(hitSub.id);
      scheduleSeek(hitSub.startMs / 1000, true);
      return;
    }

    if (typeof e.currentTarget.setPointerCapture === "function") {
      try {
        e.currentTarget.setPointerCapture(e.pointerId);
      } catch {
        // 합성 이벤트(테스트 환경)에서는 포인터 캡처 생략
      }
    }
    setIsScrubbing(true);
    // Shift를 누른 채 잡으면 재생 위치를 옮기지 않고 그 자리에서 미세 조정을 시작한다.
    scrubRef.current = {
      clientX: e.clientX,
      timeSec: e.shiftKey ? currentTime : clientXToTime(e.clientX),
    };
    scheduleSeek(scrubRef.current.timeSec, true);
  };

  const scrubTo = (e: PointerEvent<HTMLCanvasElement>, immediate: boolean) => {
    const scrub = scrubRef.current;
    const movedSec = clientXToTime(e.clientX) - clientXToTime(scrub.clientX);
    scrub.timeSec += movedSec * (e.shiftKey ? FINE_SCRUB_RATIO : 1);
    scrub.clientX = e.clientX;
    scheduleSeek(scrub.timeSec, immediate);
  };

  const handlePointerMove = (e: PointerEvent<HTMLCanvasElement>) => {
    if (!isScrubbing || disabled || durationSec <= 0) {
      return;
    }
    scrubTo(e, false);
  };

  const handlePointerEnd = (e: PointerEvent<HTMLCanvasElement>) => {
    if (!isScrubbing) {
      return;
    }
    if (typeof e.currentTarget.releasePointerCapture === "function") {
      try {
        if (e.currentTarget.hasPointerCapture(e.pointerId)) {
          e.currentTarget.releasePointerCapture(e.pointerId);
        }
      } catch {
        // 무시
      }
    }
    setIsScrubbing(false);
    scrubTo(e, true);
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLCanvasElement>) => {
    if (disabled || durationSec <= 0) {
      return;
    }
    // 키프레임이 있으면 Shift 없는 방향키는 플레이어의 키프레임 이동 단축키로 처리한다.
    if (
      !e.shiftKey &&
      keyframeTimestampsSec.length > 0 &&
      (e.key === "ArrowLeft" || e.key === "ArrowRight")
    ) {
      return;
    }

    let nextTime: number | null = null;
    if (e.key === "ArrowLeft") {
      nextTime = e.shiftKey
        ? Math.max(0, currentTime - 1)
        : computeFrameStepTime(currentTime, durationSec, fps, -1);
    } else if (e.key === "ArrowRight") {
      nextTime = e.shiftKey
        ? Math.min(durationSec, currentTime + 1)
        : computeFrameStepTime(currentTime, durationSec, fps, 1);
    } else if (e.key === "PageDown") {
      nextTime = Math.max(0, currentTime - 5);
    } else if (e.key === "PageUp") {
      nextTime = Math.min(durationSec, currentTime + 5);
    } else if (e.key === "Home") {
      nextTime = 0;
    } else if (e.key === "End") {
      nextTime = durationSec;
    }

    if (nextTime !== null) {
      e.preventDefault();
      scheduleSeek(nextTime, true);
    }
  };

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      return;
    }

    const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;
    const width = canvasWidth;
    const height = TIMELINE_HEIGHT;

    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    // 배경
    ctx.fillStyle = "#09090b";
    ctx.fillRect(0, 0, width, height);

    // 눈금 헤더 배경
    ctx.fillStyle = "#18181b";
    ctx.fillRect(0, 0, width, RULER_HEIGHT);

    // 헤더 하단 구분선
    ctx.strokeStyle = "#27272a";
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, RULER_HEIGHT + 0.5);
    ctx.lineTo(width, RULER_HEIGHT + 0.5);
    ctx.stroke();

    const trackLeft = HORIZONTAL_PADDING;
    const trackWidth = Math.max(1, width - HORIZONTAL_PADDING * 2);
    const toX = (sec: number) =>
      trackLeft + ((sec - viewStart) / viewLength) * trackWidth;
    // 보이는 구간 밖의 끝점은 트랙 바로 바깥으로 당겨 그린다. 트랙 밖은 clip으로 잘린다.
    const overscan = viewLength * 0.05;
    const toVisibleX = (sec: number) =>
      toX(Math.max(viewStart - overscan, Math.min(viewEnd + overscan, sec)));
    const isVisible = (startSec: number, endSec: number) =>
      endSec >= viewStart && startSec <= viewEnd;

    if (durationSec <= 0) {
      ctx.fillStyle = "#71717a";
      ctx.font = "12px ui-sans-serif, system-ui, sans-serif";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(
        "동영상 또는 SRT 자막을 불러오면 타임라인 눈금과 트랙이 표시됩니다.",
        width / 2,
        RULER_HEIGHT + (height - RULER_HEIGHT) / 2,
      );
      return;
    }

    // 시간 눈금(Major / Minor)
    const { majorSec, minorSec } = computeRulerInterval(viewLength, trackWidth);
    const includeHours = durationSec >= 3600;
    const includeTenths = majorSec < 1;

    ctx.strokeStyle = "#3f3f46";
    ctx.lineWidth = 1;
    const firstMinor = Math.ceil(viewStart / minorSec);
    const lastMinor = Math.min(
      firstMinor + 2000,
      Math.floor(viewEnd / minorSec),
    );
    for (let i = firstMinor; i <= lastMinor; i += 1) {
      const x = Math.round(toX(i * minorSec)) + 0.5;
      ctx.beginPath();
      ctx.moveTo(x, RULER_HEIGHT - 6);
      ctx.lineTo(x, RULER_HEIGHT);
      ctx.stroke();
    }

    ctx.strokeStyle = "#71717a";
    ctx.fillStyle = "#a1a1aa";
    ctx.font = "11px ui-monospace, SFMono-Regular, Menlo, monospace";
    ctx.textAlign = "left";
    ctx.textBaseline = "top";

    const firstMajor = Math.ceil(viewStart / majorSec);
    const lastMajor = Math.min(
      firstMajor + 400,
      Math.floor(viewEnd / majorSec),
    );
    for (let i = firstMajor; i <= lastMajor; i += 1) {
      const sec = i * majorSec;
      const x = Math.round(toX(sec)) + 0.5;
      ctx.beginPath();
      ctx.moveTo(x, RULER_HEIGHT - 12);
      ctx.lineTo(x, RULER_HEIGHT);
      ctx.stroke();

      const label = formatRulerLabel(sec, includeHours, includeTenths);
      const labelX = Math.min(width - 56, Math.max(4, x + 3));
      ctx.fillText(label, labelX, 4);
    }

    // 비디오 클립 트랙 바
    const trackTop = VIDEO_TRACK_TOP;
    const trackHeight = VIDEO_TRACK_HEIGHT;
    ctx.fillStyle = "#1e293b";
    ctx.fillRect(trackLeft, trackTop, trackWidth, trackHeight);
    ctx.strokeStyle = "#334155";
    ctx.strokeRect(trackLeft + 0.5, trackTop + 0.5, trackWidth - 1, trackHeight - 1);

    ctx.save();
    ctx.beginPath();
    ctx.rect(trackLeft, trackTop, trackWidth, height - trackTop);
    ctx.clip();

    // 썸네일 스트립. 칸을 시간에 고정해 가로로 이동해도 그림이 바뀌지 않게 한다.
    if (strip && thumbnails) {
      const tileW = (strip.tileWidth / strip.tileHeight) * trackHeight;
      const slotSec = (tileW / trackWidth) * viewLength;
      const lastIndex = Math.ceil(durationSec / strip.intervalSec) - 1;
      const firstSlot = Math.floor(viewStart / slotSec);
      for (let slot = firstSlot; slot * slotSec < viewEnd; slot += 1) {
        const centerSec = (slot + 0.5) * slotSec;
        const index = Math.max(
          0,
          Math.min(lastIndex, Math.floor(centerSec / strip.intervalSec)),
        );
        ctx.drawImage(
          thumbnails,
          (index % strip.columns) * strip.tileWidth,
          Math.floor(index / strip.columns) * strip.tileHeight,
          strip.tileWidth,
          strip.tileHeight,
          toX(slot * slotSec),
          trackTop,
          tileW,
          trackHeight,
        );
      }
    }

    // 경과 구간 하이라이트
    const playheadSec = Math.max(0, Math.min(durationSec, currentTime));
    const playheadX = toVisibleX(playheadSec);
    ctx.fillStyle = "rgba(59, 130, 246, 0.22)";
    ctx.fillRect(trackLeft + 1, trackTop + 1, Math.max(0, playheadX - trackLeft - 1), trackHeight - 2);

    // 현재 미디어의 타임라인 컷 클립 구간 표시
    for (const clip of clipOverlays) {
      const cStart = Math.max(0, Math.min(durationSec, clip.startSec));
      const cEnd = Math.max(cStart, Math.min(durationSec, clip.endSec));
      if (!isVisible(cStart, cEnd)) {
        continue;
      }
      const x1 = toVisibleX(cStart);
      const x2 = toVisibleX(cEnd);
      const w = Math.max(2, x2 - x1);
      ctx.fillStyle = clip.selected
        ? "rgba(37, 99, 235, 0.35)"
        : "rgba(100, 116, 139, 0.22)";
      ctx.fillRect(x1, trackTop + 1, w, trackHeight - 2);
      ctx.strokeStyle = clip.selected ? "#60a5fa" : "#64748b";
      ctx.lineWidth = clip.selected ? 1.5 : 1;
      ctx.strokeRect(x1 + 0.5, trackTop + 1.5, Math.max(1, w - 1), trackHeight - 3);
    }

    // In / Out 지정 구간 및 마커 표시
    if (markInSec !== null || markOutSec !== null) {
      const rangeStart = Math.max(0, Math.min(durationSec, markInSec ?? 0));
      const rangeEnd = Math.max(0, Math.min(durationSec, markOutSec ?? durationSec));
      if (rangeEnd > rangeStart) {
        const rx1 = toVisibleX(rangeStart);
        const rx2 = toVisibleX(rangeEnd);
        ctx.fillStyle = "rgba(16, 185, 129, 0.24)";
        ctx.fillRect(rx1, trackTop + 1, Math.max(1, rx2 - rx1), trackHeight - 2);
      }

      if (markInSec !== null) {
        const inX = Math.round(toVisibleX(markInSec)) + 0.5;
        ctx.strokeStyle = "#10b981";
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(inX, trackTop);
        ctx.lineTo(inX, trackTop + trackHeight);
        ctx.stroke();
      }
      if (markOutSec !== null) {
        const outX = Math.round(toVisibleX(markOutSec)) + 0.5;
        ctx.strokeStyle = "#f59e0b";
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(outX, trackTop);
        ctx.lineTo(outX, trackTop + trackHeight);
        ctx.stroke();
      }
    }

    // 트랙 라벨
    if (fileName) {
      ctx.save();
      ctx.beginPath();
      ctx.rect(trackLeft + 6, trackTop, Math.max(0, trackWidth - 12), trackHeight);
      ctx.clip();
      ctx.shadowColor = "#000000";
      ctx.shadowBlur = 4;
      ctx.fillStyle = "#f1f5f9";
      ctx.font = "12px ui-sans-serif, system-ui, sans-serif";
      ctx.textAlign = "left";
      ctx.textBaseline = "middle";
      ctx.fillText(fileName, trackLeft + 8, trackTop + trackHeight / 2);
      ctx.restore();
    }

    // 보이는 구간의 키프레임 눈금 (최대 800개 간격 샘플링으로 장시간 영상에서도 60fps 유지)
    const visibleKeyframes = keyframeTimestampsSec.filter(
      (kf) => kf >= viewStart && kf <= viewEnd,
    );
    if (visibleKeyframes.length > 0) {
      const stride = Math.ceil(visibleKeyframes.length / MAX_KEYFRAME_TICKS);
      ctx.strokeStyle = "rgba(250, 204, 21, 0.65)";
      ctx.lineWidth = 1;
      for (let i = 0; i < visibleKeyframes.length; i += stride) {
        const kx = Math.round(toX(visibleKeyframes[i])) + 0.5;
        ctx.beginPath();
        ctx.moveTo(kx, trackTop + trackHeight - 7);
        ctx.lineTo(kx, trackTop + trackHeight - 1);
        ctx.stroke();
      }
    }

    // 오디오 파형 레인
    ctx.fillStyle = "#0f1a1c";
    ctx.fillRect(trackLeft, WAVEFORM_TRACK_TOP, trackWidth, WAVEFORM_TRACK_HEIGHT);
    const waveformMiddle = WAVEFORM_TRACK_TOP + WAVEFORM_TRACK_HEIGHT / 2;
    if (strip && strip.peaks.length > 0) {
      ctx.fillStyle = "#2dd4bf";
      waveform.forEach((peak, column) => {
        const barHeight = Math.max(1, (peak / MAX_PEAK) * WAVEFORM_TRACK_HEIGHT);
        ctx.fillRect(trackLeft + column, waveformMiddle - barHeight / 2, 1, barHeight);
      });
    } else if (stripLoading || strip) {
      ctx.fillStyle = "#71717a";
      ctx.font = "11px ui-sans-serif, system-ui, sans-serif";
      ctx.textAlign = "left";
      ctx.textBaseline = "middle";
      ctx.fillText(
        strip ? "오디오 없음" : "썸네일과 오디오 파형을 만드는 중...",
        trackLeft + 8,
        waveformMiddle,
      );
    }

    // 자막 트랙 레인
    ctx.fillStyle = "#14121f";
    ctx.fillRect(trackLeft, SUBTITLE_TRACK_TOP, trackWidth, SUBTITLE_TRACK_HEIGHT);
    ctx.strokeStyle = "#27272a";
    ctx.lineWidth = 1;
    ctx.strokeRect(
      trackLeft + 0.5,
      SUBTITLE_TRACK_TOP + 0.5,
      trackWidth - 1,
      SUBTITLE_TRACK_HEIGHT - 1,
    );

    if (subtitleSegments.length === 0) {
      ctx.fillStyle = "#52525b";
      ctx.font = "11px ui-sans-serif, system-ui, sans-serif";
      ctx.textAlign = "left";
      ctx.textBaseline = "middle";
      ctx.fillText(
        "자막 트랙 (SRT 불러오기 시 표시)",
        trackLeft + 8,
        SUBTITLE_TRACK_TOP + SUBTITLE_TRACK_HEIGHT / 2,
      );
    } else {
      const currentMs = Math.round(currentTime * 1000);
      let lastX1 = Number.POSITIVE_INFINITY;
      let lastX2 = Number.NEGATIVE_INFINITY;
      for (const seg of subtitleSegments) {
        const sStart = Math.max(0, Math.min(durationSec, seg.startMs / 1000));
        const sEnd = Math.max(sStart, Math.min(durationSec, seg.endMs / 1000));
        if (!isVisible(sStart, sEnd)) {
          continue;
        }
        const sx1 = toVisibleX(sStart);
        const sx2 = toVisibleX(sEnd);
        const sw = Math.max(3, sx2 - sx1);
        const isSelected = seg.id === selectedSubtitleId;
        const isActive = seg.startMs <= currentMs && currentMs < seg.endMs;
        // 축소해 한 픽셀에 여러 자막이 겹치면 직전에 그린 자리와 같은 자막은 건너뛴다.
        if (
          !isSelected &&
          !isActive &&
          sx1 >= lastX1 &&
          sx1 + sw <= lastX2 + 1
        ) {
          continue;
        }
        lastX1 = sx1;
        lastX2 = sx1 + sw;

        ctx.fillStyle = isSelected
          ? "rgba(168, 85, 247, 0.48)"
          : isActive
            ? "rgba(139, 92, 246, 0.34)"
            : "rgba(139, 92, 246, 0.18)";
        ctx.fillRect(sx1, SUBTITLE_TRACK_TOP + 2, sw, SUBTITLE_TRACK_HEIGHT - 4);

        ctx.strokeStyle = isSelected
          ? "#d8b4fe"
          : isActive
            ? "#a78bfa"
            : "#6d28d9";
        ctx.lineWidth = isSelected ? 1.5 : 1;
        ctx.strokeRect(
          sx1 + 0.5,
          SUBTITLE_TRACK_TOP + 2.5,
          Math.max(1, sw - 1),
          SUBTITLE_TRACK_HEIGHT - 5,
        );

        if (sw >= 28) {
          ctx.save();
          ctx.beginPath();
          ctx.rect(
            sx1 + 4,
            SUBTITLE_TRACK_TOP + 2,
            Math.max(0, sw - 8),
            SUBTITLE_TRACK_HEIGHT - 4,
          );
          ctx.clip();
          ctx.fillStyle = isSelected ? "#faf5ff" : "#ddd6fe";
          ctx.font = "11px ui-sans-serif, system-ui, sans-serif";
          ctx.textAlign = "left";
          ctx.textBaseline = "middle";
          const singleLine = seg.text.replace(/\r?\n/g, " / ");
          ctx.fillText(
            singleLine,
            Math.max(sx1, trackLeft) + 5,
            SUBTITLE_TRACK_TOP + SUBTITLE_TRACK_HEIGHT / 2,
          );
          ctx.restore();
        }
      }
    }

    ctx.restore();

    if (!isVisible(playheadSec, playheadSec)) {
      return;
    }

    // 재생 헤드 라인 + 상단 핸들
    const headX = Math.round(playheadX) + 0.5;
    ctx.strokeStyle = "#60a5fa";
    ctx.lineWidth = 2;
    ctx.beginPath();
    ctx.moveTo(headX, RULER_HEIGHT - 4);
    ctx.lineTo(headX, height - 4);
    ctx.stroke();

    ctx.fillStyle = "#3b82f6";
    ctx.beginPath();
    ctx.moveTo(headX - 6, RULER_HEIGHT - 12);
    ctx.lineTo(headX + 6, RULER_HEIGHT - 12);
    ctx.lineTo(headX, RULER_HEIGHT - 2);
    ctx.closePath();
    ctx.fill();

    // 스크러빙 중 플로팅 시간 배지
    if (isScrubbing) {
      const timeLabel = formatDurationMs(currentTime);
      ctx.font = "11px ui-monospace, SFMono-Regular, Menlo, monospace";
      const badgeW = 88;
      const badgeH = 20;
      const badgeX = Math.max(4, Math.min(width - badgeW - 4, headX - badgeW / 2));
      const badgeY = 4;
      ctx.fillStyle = "#1d4ed8";
      ctx.fillRect(badgeX, badgeY, badgeW, badgeH);
      ctx.fillStyle = "#eff6ff";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(timeLabel, badgeX + badgeW / 2, badgeY + badgeH / 2);
    }
  }, [
    canvasWidth,
    clipOverlays,
    currentTime,
    durationSec,
    fileName,
    isScrubbing,
    keyframeTimestampsSec,
    markInSec,
    markOutSec,
    selectedSubtitleId,
    strip,
    stripLoading,
    subtitleSegments,
    thumbnails,
    viewEnd,
    viewLength,
    viewStart,
    waveform,
  ]);

  const currentTimeText = formatDurationMs(currentTime);
  const durationText = formatDurationMs(durationSec);

  const zoomButtonClass =
    "min-h-7 min-w-8 rounded border border-zinc-700 bg-zinc-800 px-2 text-xs text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40";

  return (
    <div
      ref={containerRef}
      className="timeline-surface overflow-hidden rounded-lg border border-zinc-800 bg-zinc-950"
    >
      <canvas
        ref={canvasRef}
        role="slider"
        tabIndex={disabled || durationSec <= 0 ? -1 : 0}
        aria-label="타임라인 재생 위치"
        aria-valuemin={0}
        aria-valuemax={Number(durationSec.toFixed(3))}
        aria-valuenow={Number(currentTime.toFixed(3))}
        aria-valuetext={`${currentTimeText} / ${durationText}`}
        aria-disabled={disabled || durationSec <= 0}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerEnd}
        onPointerCancel={handlePointerEnd}
        onKeyDown={handleKeyDown}
        style={{ width: "100%", height: `${TIMELINE_HEIGHT}px`, touchAction: "pan-y" }}
        className="block cursor-ew-resize select-none focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-blue-400"
      />
      <div className="flex items-center gap-1.5 border-t border-zinc-800 px-3 py-1">
        <button
          type="button"
          aria-label="타임라인 축소"
          title="축소 (Ctrl+휠)"
          disabled={disabled || view === null}
          onClick={() => zoomByButton(1 / BUTTON_ZOOM_FACTOR)}
          className={zoomButtonClass}
        >
          −
        </button>
        <button
          type="button"
          aria-label="타임라인 확대"
          title="확대 (Ctrl+휠)"
          disabled={disabled || viewLength <= MIN_VIEW_SEC}
          onClick={() => zoomByButton(BUTTON_ZOOM_FACTOR)}
          className={zoomButtonClass}
        >
          +
        </button>
        <button
          type="button"
          aria-label="타임라인 전체 보기"
          disabled={disabled || view === null}
          onClick={() => setView(null)}
          className={zoomButtonClass}
        >
          전체
        </button>
        <input
          type="range"
          aria-label="타임라인 가로 이동"
          title="가로 이동 (Shift+휠)"
          min={0}
          max={Math.max(0, durationSec - viewLength)}
          step="any"
          value={viewStart}
          disabled={disabled || view === null}
          onChange={(e) => {
            const startSec = e.target.valueAsNumber;
            setView((prev) => moveView(prev, durationSec, startSec));
          }}
          className="h-5 min-w-0 flex-1 disabled:opacity-40"
        />
      </div>
    </div>
  );
}
