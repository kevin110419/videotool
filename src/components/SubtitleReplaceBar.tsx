import { useState } from "react";
import { useSubtitleStore, type TextField } from "../stores/subtitleStore";
import type { SubtitleSegment } from "../types/subtitle";
import { searchPattern } from "../utils/subtitle";

const TARGETS: { label: string; fields: TextField[] }[] = [
  { label: "원문과 번역문", fields: ["text", "translation"] },
  { label: "원문", fields: ["text"] },
  { label: "번역문", fields: ["translation"] },
];

const INPUT_CLASS =
  "min-h-7 rounded border border-zinc-700 bg-zinc-950 px-2 py-1 text-xs text-zinc-100 focus:border-violet-400 focus:outline-none";
const BUTTON_CLASS =
  "min-h-7 rounded border border-zinc-700 bg-zinc-800 px-2.5 text-xs text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-violet-400 disabled:cursor-not-allowed disabled:opacity-40";

export function SubtitleReplaceBar({
  onFound,
}: {
  onFound: (segment: SubtitleSegment, forceSeek: boolean) => void;
}) {
  const [query, setQuery] = useState("");
  const [replacement, setReplacement] = useState("");
  const [target, setTarget] = useState(0);
  const [matchCase, setMatchCase] = useState(false);
  const [message, setMessage] = useState("");
  const replaceText = useSubtitleStore((s) => s.replaceText);
  const { fields } = TARGETS[target];

  /** 선택한 자막의 다음부터 찾고, 끝까지 없으면 처음부터 찾는다. */
  const findNext = () => {
    const { segments, selectedSegmentId } = useSubtitleStore.getState();
    const from = segments.findIndex((seg) => seg.id === selectedSegmentId) + 1;
    const found = [...segments.slice(from), ...segments.slice(0, from)].find(
      (seg) =>
        fields.some(
          (field) =>
            (seg[field] ?? "").search(searchPattern(query, matchCase)) >= 0,
        ),
    );
    if (found) {
      onFound(found, true);
    }
    return found !== undefined;
  };

  const replaceSelected = () => {
    const onlyId = useSubtitleStore.getState().selectedSegmentId;
    const count = onlyId
      ? replaceText(query, replacement, { fields, matchCase, onlyId })
      : 0;
    const found = findNext();
    setMessage(
      count > 0
        ? `${count}개를 바꿨습니다.`
        : found
          ? ""
          : "찾는 내용이 없습니다.",
    );
  };

  return (
    <form
      aria-label="찾기 및 바꾸기"
      onSubmit={(e) => {
        e.preventDefault();
        setMessage(findNext() ? "" : "찾는 내용이 없습니다.");
      }}
      className="flex flex-wrap items-center gap-2 rounded-md border border-zinc-800 bg-zinc-900/60 p-2 text-xs text-zinc-200"
    >
      <input
        type="text"
        aria-label="찾을 내용"
        placeholder="찾을 내용"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        className={INPUT_CLASS}
      />
      <input
        type="text"
        aria-label="바꿀 내용"
        placeholder="바꿀 내용"
        value={replacement}
        onChange={(e) => setReplacement(e.target.value)}
        className={INPUT_CLASS}
      />
      <select
        aria-label="찾을 대상"
        value={target}
        onChange={(e) => setTarget(Number(e.target.value))}
        className={INPUT_CLASS}
      >
        {TARGETS.map(({ label }, i) => (
          <option key={label} value={i}>
            {label}
          </option>
        ))}
      </select>
      <label className="flex items-center gap-1.5">
        <input
          type="checkbox"
          checked={matchCase}
          onChange={(e) => setMatchCase(e.target.checked)}
        />
        대소문자 구분
      </label>
      <button type="submit" disabled={!query} className={BUTTON_CLASS}>
        다음 찾기
      </button>
      <button
        type="button"
        disabled={!query}
        onClick={replaceSelected}
        title="선택한 자막에서 바꾸고 다음 위치를 찾습니다."
        className={BUTTON_CLASS}
      >
        바꾸기
      </button>
      <button
        type="button"
        disabled={!query}
        onClick={() => {
          const count = replaceText(query, replacement, { fields, matchCase });
          setMessage(
            count > 0 ? `${count}개를 바꿨습니다.` : "찾는 내용이 없습니다.",
          );
        }}
        className={BUTTON_CLASS}
      >
        모두 바꾸기
      </button>
      <span role="status">{message}</span>
    </form>
  );
}
