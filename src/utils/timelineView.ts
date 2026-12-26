/** 타임라인에 보이는 구간. null이면 전체 길이를 표시한다. */
export type TimelineView = { startSec: number; lengthSec: number } | null;

/** 최대로 확대했을 때 보이는 길이. 30fps 기준 한 프레임이 10px 안팎으로 표시된다. */
export const MIN_VIEW_SEC = 2;

export function resolveView(view: TimelineView, durationSec: number) {
  const lengthSec = Math.min(durationSec, view?.lengthSec ?? durationSec);
  const startSec = Math.max(
    0,
    Math.min(durationSec - lengthSec, view?.startSec ?? 0),
  );
  return { startSec, lengthSec, endSec: startSec + lengthSec };
}

/** 보이는 구간의 anchorRatio(0~1) 지점을 고정한 채 길이를 factor배로 바꾼다. */
export function zoomView(
  view: TimelineView,
  durationSec: number,
  factor: number,
  anchorRatio: number,
): TimelineView {
  const { startSec, lengthSec } = resolveView(view, durationSec);
  const nextLength = Math.max(MIN_VIEW_SEC, lengthSec * factor);
  if (nextLength >= durationSec) {
    return null;
  }
  const anchorSec = startSec + lengthSec * anchorRatio;
  return moveView(
    { startSec, lengthSec: nextLength },
    durationSec,
    anchorSec - nextLength * anchorRatio,
  );
}

export function moveView(
  view: TimelineView,
  durationSec: number,
  startSec: number,
): TimelineView {
  if (!view) {
    return null;
  }
  const next = resolveView({ ...view, startSec }, durationSec);
  return { startSec: next.startSec, lengthSec: next.lengthSec };
}

/** 보이는 구간을 columns개의 세로줄로 나누고 줄마다 가장 큰 음량을 고른다. */
export function waveformColumns(
  peaks: readonly number[],
  peaksPerSec: number,
  startSec: number,
  lengthSec: number,
  columns: number,
): number[] {
  const peaksPerColumn = (lengthSec / columns) * peaksPerSec;
  return Array.from({ length: columns }, (_, column) => {
    const from = Math.floor(startSec * peaksPerSec + column * peaksPerColumn);
    const to = Math.floor(
      startSec * peaksPerSec + (column + 1) * peaksPerColumn,
    );
    let max = peaks[from] ?? 0;
    for (let i = from + 1; i < to && i < peaks.length; i += 1) {
      max = Math.max(max, peaks[i]);
    }
    return max;
  });
}

/** 재생 위치가 화면 밖으로 나가면 보이는 구간을 옮긴다. 드래그 중에는 벗어난 만큼만 옮긴다. */
export function revealTime(
  view: TimelineView,
  durationSec: number,
  timeSec: number,
  dragging: boolean,
): TimelineView {
  const { startSec, lengthSec, endSec } = resolveView(view, durationSec);
  if (!view || (timeSec >= startSec && timeSec <= endSec)) {
    return view;
  }
  if (dragging) {
    return moveView(
      view,
      durationSec,
      timeSec < startSec ? timeSec : timeSec - lengthSec,
    );
  }
  return moveView(view, durationSec, timeSec - lengthSec * 0.1);
}
