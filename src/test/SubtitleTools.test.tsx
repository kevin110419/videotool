import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SubtitlePanel } from "../components/SubtitlePanel";
import { useHistoryStore } from "../stores/historyStore";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { useSubtitleStore } from "../stores/subtitleStore";
import { useTranslateStore } from "../stores/translateStore";
import type { SubtitleSegment } from "../types/subtitle";
import type { TranslateRunResult } from "../types/translate";
import { splitText } from "../utils/subtitle";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
  Channel: class MockChannel {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));

const SOURCE = "C:\\videos\\talk.mp4";
const store = () => useSubtitleStore.getState();
const pairs = () => store().segments.map((s) => [s.text, s.translation]);
const times = () => store().segments.map((s) => [s.startMs, s.endMs]);
const seg = (
  id: string,
  startMs: number,
  text: string,
  translation?: string,
): SubtitleSegment => ({ id, startMs, endMs: startMs + 1_000, text, translation });

const TRANSLATED = [
  seg("a", 0, "one two", "하나 둘"),
  seg("b", 1_000, "three", "셋"),
  seg("c", 2_000, "four", "넷"),
  seg("d", 3_000, "five", "다섯"),
];

beforeEach(() => {
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
  invokeMock.mockReset().mockImplementation(async (command: string) => ({
    ok: true,
    data: command === "start_translate_job" ? { status: "running" } : null,
  }));
  useTranslateStore.getState().reset();
  useJobStore.setState({ job: null, error: null });
  useMediaStore.setState(useMediaStore.getInitialState());
  store().reset();
  store().setSegments(TRANSLATED, SOURCE, "ko");
  useHistoryStore.getState().clear();
});

afterEach(() => {
  delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
});

describe("subtitle editing tools", () => {
  it("keeps the original and the translation together through split, merge, delete and add, and undoes each step", () => {
    const states = [store().segments];
    const step = (edit: () => void) => {
      edit();
      states.push(store().segments);
    };

    step(() => store().splitSelected(400));
    expect(pairs().slice(0, 3)).toEqual([
      ["one", "하나"],
      ["two", "둘"],
      ["three", "셋"],
    ]);
    expect(times().slice(0, 2)).toEqual([
      [0, 400],
      [400, 1_000],
    ]);

    step(() => {
      store().selectSegment("b");
      store().selectSegment("d", true);
      store().mergeSelected();
    });
    expect(pairs()).toEqual([
      ["one", "하나"],
      ["two", "둘"],
      ["three\nfour\nfive", "셋\n넷\n다섯"],
    ]);
    expect(times()[2]).toEqual([1_000, 4_000]);

    step(() => {
      store().selectSegment("a");
      store().deleteSelected();
    });
    expect(pairs()[0]).toEqual(["two", "둘"]);
    expect(store().selectedSegmentId).toBe(store().segments[0].id);

    step(() => store().addSegment(100));
    expect(times()[0]).toEqual([100, 400]);
    expect(pairs()[0]).toEqual(["", undefined]);

    step(() =>
      store().replaceText("T", "$&", {
        fields: ["text", "translation"],
        matchCase: false,
      }),
    );
    expect(pairs().map(([text]) => text)).toEqual(["", "$&wo", "$&hree\nfour\nfive"]);

    expect(new Set(store().segments.map((s) => s.id)).size).toBe(3);
    for (const expected of states.slice(0, -1).reverse()) {
      useHistoryStore.getState().undo();
      expect(store().segments).toEqual(expected);
    }
    expect(useHistoryStore.getState().past).toHaveLength(0);
  });

  it("splits text at line breaks, then spaces, then characters", () => {
    expect(splitText("a b\nc d e f g", 0.9)).toEqual(["a b", "c d e f g"]);
    expect(splitText("one two three", 0.6)).toEqual(["one two", "three"]);
    expect(splitText("字幕😀分割", 0.5)).toEqual(["字幕😀", "分割"]);
    expect(splitText("가", 0.5)).toEqual(["가", "가"]);
  });

  it("does nothing when there is no subtitle to merge with", () => {
    store().selectSegment("d");
    store().mergeSelected();
    expect(store().segments).toHaveLength(4);
    expect(useHistoryStore.getState().past).toHaveLength(0);
  });

  it("selects a range with Shift and finds and replaces in the chosen text only", async () => {
    const user = userEvent.setup();
    render(<SubtitlePanel />);

    await user.click(screen.getByRole("button", { name: /^#2/ }));
    await user.keyboard("{Shift>}");
    await user.click(screen.getByRole("button", { name: /^#4/ }));
    await user.keyboard("{/Shift}");
    expect(screen.getByText("#2~#4 선택 (3개)")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "자막 분할" })).toBeDisabled();

    await user.click(screen.getByRole("button", { name: "찾기/바꾸기" }));
    await user.type(screen.getByLabelText("찾을 내용"), "FOUR");
    await user.type(screen.getByLabelText("바꿀 내용"), "4");
    await user.click(screen.getByRole("button", { name: "다음 찾기" }));
    expect(store().selectedSegmentId).toBe("c");
    expect(useMediaStore.getState().currentTime).toBe(2);

    await user.selectOptions(screen.getByLabelText("찾을 대상"), "번역문");
    await user.click(screen.getByRole("button", { name: "모두 바꾸기" }));
    expect(screen.getByText("찾는 내용이 없습니다.")).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("찾을 대상"), "원문");
    await user.click(screen.getByRole("button", { name: "바꾸기" }));
    expect(screen.getByText("1개를 바꿨습니다.")).toBeInTheDocument();
    expect(pairs()[2]).toEqual(["4", "넷"]);
  });
});

describe("translating part of the subtitles", () => {
  const complete = (segments: SubtitleSegment[], targetLanguage = "ko") =>
    act(() =>
      useTranslateStore.getState().handleTranslateCompleted({
        targetLanguage,
        segments,
      } as TranslateRunResult),
    );

  it("requests and changes only the selected range", async () => {
    store().selectSegment("b");
    store().selectSegment("c", true);
    await useTranslateStore.getState().runTranslate(true);

    const request = invokeMock.mock.calls.find(
      ([command]) => command === "start_translate_job",
    )?.[1];
    expect(request).toMatchObject({ targetRange: { start: 1, end: 3 } });
    expect(request.segments).toHaveLength(4);

    const before = times();
    complete([seg("b", 1_000, "새 셋"), seg("c", 2_000, "새 넷")]);
    expect(pairs()).toEqual([
      ["one two", "하나 둘"],
      ["three", "새 셋"],
      ["four", "새 넷"],
      ["five", "다섯"],
    ]);
    expect(times()).toEqual(before);
    useHistoryStore.getState().undo();
    expect(store().segments).toEqual(TRANSLATED);
  });

  it("ignores empty subtitles outside the range but not inside it", async () => {
    store().updateSegmentText("a", "");
    store().selectSegment("b");
    await useTranslateStore.getState().runTranslate(true);
    expect(useTranslateStore.getState().error).toBeNull();
    useTranslateStore.setState({ running: false });

    store().selectSegment("a");
    await useTranslateStore.getState().runTranslate(true);
    expect(useTranslateStore.getState().error).toContain("자막 #1");
  });

  it("does not attach a translation to text that changed while translating", async () => {
    useTranslateStore.setState({ inputSource: "stt_subtitles" });
    await useTranslateStore.getState().runTranslate();
    store().selectSegment("a");
    store().splitSelected(500);
    store().selectSegment("d");
    store().deleteSelected();

    complete(TRANSLATED.map((s) => ({ ...s, text: `새 ${s.id}` })));
    expect(pairs()).toEqual([
      ["one", "하나"],
      ["two", "둘"],
      ["three", "새 b"],
      ["four", "새 c"],
    ]);
    expect(useTranslateStore.getState().skippedCount).toBe(2);
  });

  it("brings back the translated subtitles if others were opened meanwhile", async () => {
    useTranslateStore.setState({ inputSource: "stt_subtitles" });
    await useTranslateStore.getState().runTranslate();
    store().setSegments([seg("a", 0, "other")], "C:\\subs\\other.srt");

    complete([seg("a", 0, "새 a")], "en");
    expect(store()).toMatchObject({
      sourcePath: SOURCE,
      translationLanguage: "en",
    });
    expect(pairs()[0]).toEqual(["one two", "새 a"]);
    expect(pairs()).toHaveLength(4);
  });
});
