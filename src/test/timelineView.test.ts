import { describe, expect, it } from "vitest";
import {
  MIN_VIEW_SEC,
  moveView,
  resolveView,
  revealTime,
  zoomView,
  waveformColumns,
} from "../utils/timelineView";

const FOUR_HOURS = 14_400;

describe("timeline view", () => {
  it("keeps the time under the cursor in place while zooming", () => {
    const zoomed = zoomView(null, FOUR_HOURS, 0.25, 0.75);
    expect(zoomed).toEqual({ startSec: 8_100, lengthSec: 3_600 });
    expect(zoomed!.startSec + zoomed!.lengthSec * 0.75).toBe(10_800);
  });

  it("stops at the frame-level zoom and returns to the full view", () => {
    let view = zoomView(null, FOUR_HOURS, 1e-9, 1);
    expect(view).toEqual({
      startSec: FOUR_HOURS - MIN_VIEW_SEC,
      lengthSec: MIN_VIEW_SEC,
    });
    view = zoomView(view, FOUR_HOURS, 1e9, 0.5);
    expect(view).toBeNull();
    // 최소 길이보다 짧은 영상은 확대하지 않는다.
    expect(zoomView(null, 1, 0.5, 0.5)).toBeNull();
  });

  it("clamps panning and shrinks with the timeline", () => {
    const view = { startSec: 100, lengthSec: 60 };
    expect(moveView(view, 200, 999)?.startSec).toBe(140);
    expect(moveView(view, 200, -5)?.startSec).toBe(0);
    expect(moveView(null, 200, 50)).toBeNull();
    expect(resolveView(view, 30)).toEqual({
      startSec: 0,
      lengthSec: 30,
      endSec: 30,
    });
  });

  it("follows the playhead only when it leaves the view", () => {
    const view = { startSec: 100, lengthSec: 50 };
    expect(revealTime(view, 1_000, 150, false)).toBe(view);
    expect(revealTime(view, 1_000, 151, false)?.startSec).toBe(146);
    expect(revealTime(view, 1_000, 151, true)?.startSec).toBe(101);
    expect(revealTime(view, 1_000, 90, true)?.startSec).toBe(90);
    expect(revealTime(null, 1_000, 151, false)).toBeNull();
  });
});

describe("waveformColumns", () => {
  // 1초에 4개, 10초 동안 0, 1, 2, ...
  const peaks = Array.from({ length: 40 }, (_, i) => i);

  it("keeps the loudest peak of each column in the visible range", () => {
    expect(waveformColumns(peaks, 4, 0, 10, 5)).toEqual([7, 15, 23, 31, 39]);
    expect(waveformColumns(peaks, 4, 5, 2, 2)).toEqual([23, 27]);
  });

  it("repeats a peak when zoomed in and is silent after the audio ends", () => {
    expect(waveformColumns(peaks, 4, 1, 0.5, 4)).toEqual([4, 4, 5, 5]);
    expect(waveformColumns(peaks, 4, 9, 2, 2)).toEqual([39, 0]);
  });
});
