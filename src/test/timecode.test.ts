import { describe, expect, it } from "vitest";
import {
  computeFrameStepTime,
  computeRulerInterval,
  formatDurationMs,
  formatFileSize,
  formatTimecode,
  splitFileNameExtension,
} from "../utils/timecode";

describe("timecode utilities", () => {
  it("formats frame-accurate timecodes and millisecond durations", () => {
    expect(formatTimecode(0, 30)).toBe("00:00:00:00");
    expect(formatTimecode(65.5, 30)).toBe("00:01:05:15");
    expect(formatTimecode(3723.5, 60)).toBe("01:02:03:30");
    expect(formatDurationMs(125.5)).toBe("00:02:05.500");
  });

  it("steps frame by frame without floating-point stalls and clamps bounds", () => {
    const fps = 30;
    const duration = 10;

    const frame1 = computeFrameStepTime(0, duration, fps, 1);
    expect(Math.floor(frame1 * fps)).toBe(1);

    const frame2 = computeFrameStepTime(frame1, duration, fps, 1);
    expect(Math.floor(frame2 * fps)).toBe(2);

    const backTo1 = computeFrameStepTime(frame2, duration, fps, -1);
    expect(Math.floor(backTo1 * fps)).toBe(1);

    expect(computeFrameStepTime(0, duration, fps, -1)).toBe(0);
    expect(computeFrameStepTime(duration, duration, fps, 5)).toBe(duration);
  });

  it("picks non-overlapping ruler intervals across short and multi-hour videos", () => {
    const shortInterval = computeRulerInterval(10, 600);
    expect(shortInterval.majorSec).toBe(2);

    const longInterval = computeRulerInterval(10_800, 600);
    expect(longInterval.majorSec).toBeGreaterThanOrEqual(1800);
  });

  it("formats file sizes and splits extensions cleanly", () => {
    expect(formatFileSize(512)).toBe("512 B");
    expect(formatFileSize(1_073_741_824)).toBe("1.00 GB");
    expect(splitFileNameExtension("stream_2026_final.mkv")).toEqual({
      stem: "stream_2026_final",
      ext: ".mkv",
    });
    expect(splitFileNameExtension("README")).toEqual({
      stem: "README",
      ext: "",
    });
  });
});
