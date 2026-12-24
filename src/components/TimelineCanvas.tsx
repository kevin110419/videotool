import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from "react";
import type { SubtitleSegment } from "../types/subtitle";
import {
  computeFrameStepTime,
  computeRulerInterval,
  formatRulerLabel,
  formatTimecode,
} from "../utils/timecode";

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
  markInSec?: number | null;
  markOutSec?: number | null;
  clipOverlays?: TimelineCanvasClipOverlay[];
  subtitleSegments?: SubtitleSegment[];
  selectedSubtitleId?: string | null;
  onSelectSubtitle?: (segmentId: string) => void;
  disabled?: boolean;
  onSeek: (timeSec: number) => void;
}

const TIMELINE_HEIGHT = 124;
const RULER_HEIGHT = 30;
const VIDEO_TRACK_TOP = 38;
const VIDEO_TRACK_HEIGHT = 38;
const SUBTITLE_TRACK_TOP = 82;
const SUBTITLE_TRACK_HEIGHT = 32;
const HORIZONTAL_PADDING = 12;
const FINE_SCRUB_RATIO = 0.1;

export function TimelineCanvas({
  durationSec,
  currentTime,
  fps,
  fileName,
  keyframeTimestampsSec,
  markInSec = null,
  markOutSec = null,
  clipOverlays = [],
  subtitleSegments = [],
  selectedSubtitleId = null,
  onSelectSubtitle,
  disabled = false,
  onSeek,
}: TimelineCanvasProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [canvasWidth, setCanvasWidth] = useState(640);
  const [isScrubbing, setIsScrubbing] = useState(false);

  const pendingSeekRef = useRef<number | null>(null);
  const rafSeekRef = useRef<number | null>(null);
  const scrubRef = useRef({ clientX: 0, timeSec: 0 });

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
      return ratio * durationSec;
    },
    [durationSec],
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

      for (let i = subtitleSegments.length - 1; i >= 0; i -= 1) {
        const seg = subtitleSegments[i];
        const sStart = Math.max(0, Math.min(durationSec, seg.startMs / 1000));
        const sEnd = Math.max(sStart, Math.min(durationSec, seg.endMs / 1000));
        const x1 = trackLeft + (sStart / durationSec) * trackWidth;
        const x2 = Math.max(
          x1 + 6,
          trackLeft + (sEnd / durationSec) * trackWidth,
        );
        if (localX >= x1 && localX <= x2) {
          return seg;
        }
      }
      return null;
    },
    [durationSec, subtitleSegments],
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
    const { majorSec, minorSec } = computeRulerInterval(durationSec, trackWidth);
    const includeHours = durationSec >= 3600;
    const includeTenths = majorSec < 1;

    ctx.strokeStyle = "#3f3f46";
    ctx.lineWidth = 1;
    const minorCount = Math.min(2000, Math.floor(durationSec / minorSec));
    for (let i = 0; i <= minorCount; i += 1) {
      const sec = i * minorSec;
      const x = Math.round(trackLeft + (sec / durationSec) * trackWidth) + 0.5;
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

    const majorCount = Math.min(400, Math.floor(durationSec / majorSec));
    for (let i = 0; i <= majorCount; i += 1) {
      const sec = i * majorSec;
      const x = Math.round(trackLeft + (sec / durationSec) * trackWidth) + 0.5;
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

    // 경과 구간 하이라이트
    const clampedRatio = Math.max(0, Math.min(1, currentTime / durationSec));
    const playheadX = trackLeft + clampedRatio * trackWidth;
    ctx.fillStyle = "rgba(59, 130, 246, 0.22)";
    ctx.fillRect(trackLeft + 1, trackTop + 1, Math.max(0, playheadX - trackLeft - 1), trackHeight - 2);

    // 현재 미디어의 타임라인 컷 클립 구간 표시
    for (const clip of clipOverlays) {
      const cStart = Math.max(0, Math.min(durationSec, clip.startSec));
      const cEnd = Math.max(cStart, Math.min(durationSec, clip.endSec));
      const x1 = trackLeft + (cStart / durationSec) * trackWidth;
      const x2 = trackLeft + (cEnd / durationSec) * trackWidth;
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
        const rx1 = trackLeft + (rangeStart / durationSec) * trackWidth;
        const rx2 = trackLeft + (rangeEnd / durationSec) * trackWidth;
        ctx.fillStyle = "rgba(16, 185, 129, 0.24)";
        ctx.fillRect(rx1, trackTop + 1, Math.max(1, rx2 - rx1), trackHeight - 2);
      }

      if (markInSec !== null) {
        const inX = Math.round(trackLeft + (Math.max(0, Math.min(durationSec, markInSec)) / durationSec) * trackWidth) + 0.5;
        ctx.strokeStyle = "#10b981";
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(inX, trackTop);
        ctx.lineTo(inX, trackTop + trackHeight);
        ctx.stroke();
      }
      if (markOutSec !== null) {
        const outX = Math.round(trackLeft + (Math.max(0, Math.min(durationSec, markOutSec)) / durationSec) * trackWidth) + 0.5;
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
      ctx.fillStyle = "#cbd5e1";
      ctx.font = "12px ui-sans-serif, system-ui, sans-serif";
      ctx.textAlign = "left";
      ctx.textBaseline = "middle";
      ctx.fillText(fileName, trackLeft + 8, trackTop + trackHeight / 2);
      ctx.restore();
    }

    // 키프레임 눈금 (최대 800개 간격 샘플링으로 장시간 영상에서도 60fps 유지)
    if (keyframeTimestampsSec.length > 0) {
      const stride = Math.max(1, Math.ceil(keyframeTimestampsSec.length / 800));
      ctx.strokeStyle = "rgba(250, 204, 21, 0.65)";
      ctx.lineWidth = 1;
      for (let i = 0; i < keyframeTimestampsSec.length; i += stride) {
        const kf = keyframeTimestampsSec[i];
        if (kf < 0 || kf > durationSec) {
          continue;
        }
        const kx = Math.round(trackLeft + (kf / durationSec) * trackWidth) + 0.5;
        ctx.beginPath();
        ctx.moveTo(kx, trackTop + trackHeight - 7);
        ctx.lineTo(kx, trackTop + trackHeight - 1);
        ctx.stroke();
      }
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
      for (const seg of subtitleSegments) {
        const sStart = Math.max(0, Math.min(durationSec, seg.startMs / 1000));
        const sEnd = Math.max(sStart, Math.min(durationSec, seg.endMs / 1000));
        const sx1 = trackLeft + (sStart / durationSec) * trackWidth;
        const sx2 = trackLeft + (sEnd / durationSec) * trackWidth;
        const sw = Math.max(3, sx2 - sx1);
        const isSelected = seg.id === selectedSubtitleId;
        const isActive = seg.startMs <= currentMs && currentMs < seg.endMs;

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
            sx1 + 5,
            SUBTITLE_TRACK_TOP + SUBTITLE_TRACK_HEIGHT / 2,
          );
          ctx.restore();
        }
      }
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

    // 스크러빙 중 플로팅 타임코드 배지
    if (isScrubbing) {
      const tc = formatTimecode(currentTime, fps);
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
      ctx.fillText(tc, badgeX + badgeW / 2, badgeY + badgeH / 2);
    }
  }, [
    canvasWidth,
    clipOverlays,
    currentTime,
    durationSec,
    fileName,
    fps,
    isScrubbing,
    keyframeTimestampsSec,
    markInSec,
    markOutSec,
    selectedSubtitleId,
    subtitleSegments,
  ]);

  const timecodeText = formatTimecode(currentTime, fps);
  const durationText = formatTimecode(durationSec, fps);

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
        aria-valuetext={`${timecodeText} / ${durationText}`}
        aria-disabled={disabled || durationSec <= 0}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerEnd}
        onPointerCancel={handlePointerEnd}
        onKeyDown={handleKeyDown}
        style={{ width: "100%", height: `${TIMELINE_HEIGHT}px`, touchAction: "pan-y" }}
        className="block cursor-ew-resize select-none focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-blue-400"
      />
    </div>
  );
}
