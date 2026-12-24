const DEFAULT_FPS = 30;

function clampNonNegative(value: number): number {
  return Number.isFinite(value) && value > 0 ? value : 0;
}

export function resolveEffectiveFps(fps: number): number {
  return Number.isFinite(fps) && fps > 0 && fps <= 1000 ? fps : DEFAULT_FPS;
}

/** `HH:MM:SS:FF` 프레임 단위 타임코드 포맷 */
export function formatTimecode(seconds: number, fps = DEFAULT_FPS): string {
  const safeSec = clampNonNegative(seconds);
  const safeFps = resolveEffectiveFps(fps);
  const roundedFps = Math.max(1, Math.round(safeFps));

  const totalFrames = Math.floor(safeSec * safeFps + 1e-6);
  const frames = totalFrames % roundedFps;
  const totalWholeSec = Math.floor(totalFrames / roundedFps);
  const secs = totalWholeSec % 60;
  const mins = Math.floor(totalWholeSec / 60) % 60;
  const hours = Math.floor(totalWholeSec / 3600);

  return `${pad2(hours)}:${pad2(mins)}:${pad2(secs)}:${pad2(frames)}`;
}

/** `HH:MM:SS.mmm` 밀리초 단위 길이 포맷 */
export function formatDurationMs(seconds: number): string {
  const safeSec = clampNonNegative(seconds);
  const totalMs = Math.round(safeSec * 1000);
  const ms = totalMs % 1000;
  const totalWholeSec = Math.floor(totalMs / 1000);
  const secs = totalWholeSec % 60;
  const mins = Math.floor(totalWholeSec / 60) % 60;
  const hours = Math.floor(totalWholeSec / 3600);

  return `${pad2(hours)}:${pad2(mins)}:${pad2(secs)}.${String(ms).padStart(3, "0")}`;
}

export function formatRulerLabel(
  seconds: number,
  includeHours: boolean,
  includeTenths: boolean,
): string {
  const safeSec = clampNonNegative(seconds);
  const wholeSec = Math.floor(safeSec + 1e-6);
  const secs = wholeSec % 60;
  const mins = Math.floor(wholeSec / 60) % 60;
  const hours = Math.floor(wholeSec / 3600);
  const base = includeHours
    ? `${pad2(hours)}:${pad2(mins)}:${pad2(secs)}`
    : `${pad2(mins)}:${pad2(secs)}`;

  if (!includeTenths) {
    return base;
  }
  const tenths = Math.floor((safeSec - wholeSec) * 10 + 1e-6);
  return `${base}.${tenths}`;
}

export function formatFileSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    return "0 B";
  }
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  return `${value.toFixed(value >= 100 ? 1 : 2)} ${units[idx]}`;
}

/** 현재 재생 시각에서 정확히 deltaFrames만큼 이동한 목표 시각(초)을 계산한다. */
export function computeFrameStepTime(
  currentTime: number,
  durationSec: number,
  fps: number,
  deltaFrames: number,
): number {
  const safeDuration = clampNonNegative(durationSec);
  if (safeDuration === 0) {
    return 0;
  }

  const safeFps = resolveEffectiveFps(fps);
  const frameDuration = 1 / safeFps;
  const currentFrame = Math.round(clampNonNegative(currentTime) * safeFps);
  const maxFrame = Math.max(0, Math.floor(safeDuration * safeFps));
  const targetFrame = Math.max(0, Math.min(maxFrame, currentFrame + deltaFrames));

  if (targetFrame === 0) {
    return 0;
  }

  // 부동소수점 경계로 직전 프레임에 걸리지 않도록 프레임 내부로 아주 소량(0.05%) 보정한다.
  const targetSec = (targetFrame + 0.0005) * frameDuration;
  return Math.min(safeDuration, Math.max(0, targetSec));
}

/** 현재 시각의 바로 이전(-1) 또는 다음(1) 키프레임 시각(초)을 찾는다. 없으면 null을 반환한다. */
export function findAdjacentKeyframe(
  keyframesSec: number[],
  currentTime: number,
  fps: number,
  direction: number,
): number | null {
  const frameDuration = 1 / resolveEffectiveFps(fps);
  // 현재 화면에 보이는 키프레임이 다시 선택되지 않도록 반 프레임 이내는 제외한다.
  const target =
    direction < 0
      ? keyframesSec
          .filter((sec) => sec < currentTime - frameDuration / 2)
          .at(-1)
      : keyframesSec.find((sec) => sec > currentTime + frameDuration / 2);

  if (target === undefined) {
    return null;
  }
  // computeFrameStepTime과 같은 보정으로 직전 프레임에 걸리지 않게 한다.
  return target === 0 ? 0 : target + 0.0005 * frameDuration;
}

const RULER_STEPS_SEC = [
  0.1, 0.2, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 1200, 1800, 3600,
] as const;

export function computeRulerInterval(
  durationSec: number,
  widthPx: number,
  minMajorSpacingPx = 96,
): { majorSec: number; minorSec: number } {
  const safeDuration = clampNonNegative(durationSec);
  if (safeDuration === 0 || widthPx <= 0) {
    return { majorSec: 1, minorSec: 0.2 };
  }

  const targetSec = (safeDuration * minMajorSpacingPx) / widthPx;
  const majorSec =
    RULER_STEPS_SEC.find((step) => step >= targetSec) ??
    RULER_STEPS_SEC[RULER_STEPS_SEC.length - 1];

  let minorDivisor = 5;
  if (majorSec === 0.2 || majorSec === 2 || majorSec === 120) {
    minorDivisor = 4;
  } else if (majorSec === 15 || majorSec === 30 || majorSec === 60 || majorSec === 600 || majorSec === 1800 || majorSec === 3600) {
    minorDivisor = 6;
  }

  return { majorSec, minorSec: majorSec / minorDivisor };
}

export function splitFileNameExtension(fileName: string): {
  stem: string;
  ext: string;
} {
  const dotIdx = fileName.lastIndexOf(".");
  if (dotIdx <= 0 || dotIdx === fileName.length - 1) {
    return { stem: fileName, ext: "" };
  }
  return {
    stem: fileName.slice(0, dotIdx),
    ext: fileName.slice(dotIdx),
  };
}

/** `HH:MM:SS,mmm` 표준 SRT 타임코드 포맷 */
export function formatSrtTimecode(ms: number): string {
  const safeMs = Number.isFinite(ms) && ms > 0 ? Math.round(ms) : 0;
  const millis = safeMs % 1000;
  const totalWholeSec = Math.floor(safeMs / 1000);
  const secs = totalWholeSec % 60;
  const mins = Math.floor(totalWholeSec / 60) % 60;
  const hours = Math.floor(totalWholeSec / 3600);

  return `${pad2(hours)}:${pad2(mins)}:${pad2(secs)},${String(millis).padStart(3, "0")}`;
}

/** `HH:MM:SS,mmm`(또는 `.`) SRT 타임코드 문자열을 밀리초로 파싱한다. 유효하지 않으면 null 반환. */
export function parseSrtTimecode(raw: string): number | null {
  const match = raw.trim().match(/^(\d{2,}):(\d{2}):(\d{2})[,.](\d{3})$/);
  if (!match) {
    return null;
  }

  const hours = Number.parseInt(match[1], 10);
  const mins = Number.parseInt(match[2], 10);
  const secs = Number.parseInt(match[3], 10);
  const millis = Number.parseInt(match[4], 10);

  if (mins >= 60 || secs >= 60 || millis >= 1000) {
    return null;
  }

  const totalMs = ((hours * 60 + mins) * 60 + secs) * 1000 + millis;
  return Number.isSafeInteger(totalMs) ? totalMs : null;
}

function pad2(value: number): string {
  return String(value).padStart(2, "0");
}
