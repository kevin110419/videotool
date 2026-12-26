import { useId, useState } from "react";
import { useAppStore } from "../stores/appStore";
import { useTimelineStore } from "../stores/timelineStore";
import type { ExportConfig } from "../types/ipc";
import type { ExportMode } from "../types/media";
import { SELECT_CLASS } from "./ModelSelect";
import { useModalDialog } from "./useModalDialog";

const CODECS: [ExportConfig["codec"], string][] = [
  ["h264", "H.264"],
  ["av1", "AV1"],
];

const ENCODERS: [ExportConfig["encoder"], string][] = [
  ["software", "소프트웨어"],
  ["nvenc", "NVIDIA NVENC"],
  ["amf", "AMD AMF"],
  ["qsv", "Intel QSV"],
];

const QUALITY_FIELDS = {
  h264: { key: "h264Quality", min: 16, max: 30 },
  av1: { key: "av1Quality", min: 22, max: 50 },
} as const;

export function describeReencode(options: ExportConfig): string {
  const quality =
    options.rateControl === "bitrate"
      ? `평균 ${options.bitrateMbps} Mbps`
      : `품질값 ${options[QUALITY_FIELDS[options.codec].key]}`;
  return [
    "MKV",
    new Map(CODECS).get(options.codec),
    `${new Map(ENCODERS).get(options.encoder)} 인코더`,
    quality,
    "Opus 96k",
  ].join(" · ");
}

/** 저장 방식과 재인코딩 옵션을 정한 뒤 저장을 시작한다. mode가 null이면 닫혀 있다. */
export function ExportSettingsDialog({
  mode,
  onClose,
}: {
  mode: ExportMode | null;
  onClose: () => void;
}) {
  const titleId = useId();
  const dialogRef = useModalDialog(mode !== null);
  const saved = useAppStore((s) => s.bootstrap?.config.export);

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      onClose={onClose}
      className="m-auto w-full max-w-lg rounded-xl border border-zinc-700 bg-zinc-900 p-5 text-zinc-100 shadow-2xl"
    >
      {mode && saved && (
        <ExportSettingsForm
          titleId={titleId}
          mode={mode}
          saved={saved}
          onClose={onClose}
        />
      )}
    </dialog>
  );
}

function ExportSettingsForm({
  titleId,
  mode,
  saved,
  onClose,
}: {
  titleId: string;
  mode: ExportMode;
  saved: ExportConfig;
  onClose: () => void;
}) {
  const [draft, setDraft] = useState(saved);
  const exportWithSettings = useTimelineStore((s) => s.exportWithSettings);
  const change = (changes: Partial<ExportConfig>) =>
    setDraft((prev) => ({ ...prev, ...changes }));

  const amount =
    draft.rateControl === "bitrate"
      ? ({ key: "bitrateMbps", min: 1, max: 100 } as const)
      : QUALITY_FIELDS[draft.codec];

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        onClose();
        void exportWithSettings(mode, draft);
      }}
      className="flex flex-col gap-4 text-xs"
    >
      <h1 id={titleId} className="text-base font-semibold text-zinc-50">
        {mode === "merge" ? "병합 저장 설정" : "개별 컷 저장 설정"}
      </h1>

      <label className="space-y-1.5">
        <span className="block text-zinc-400">저장 방식</span>
        <select
          value={draft.mode}
          onChange={(e) =>
            change({ mode: e.target.value as ExportConfig["mode"] })
          }
          className={SELECT_CLASS}
        >
          <option value="lossless">무손실 (원본 화질 유지, 빠름)</option>
          <option value="reencode_mkv">정밀 재인코딩 (모든 컷)</option>
        </select>
      </label>

      <fieldset className="space-y-3 rounded-lg border border-zinc-800 p-3">
        <legend className="px-1 text-zinc-300">재인코딩 설정</legend>
        {draft.mode === "lossless" && (
          <p className="text-zinc-400">
            무손실로 저장할 수 없는 컷이 있으면 확인을 거쳐 이 설정으로
            재인코딩합니다.
          </p>
        )}
        <div className="grid grid-cols-2 gap-3">
          <label className="space-y-1.5">
            <span className="block text-zinc-400">비디오 코덱</span>
            <select
              value={draft.codec}
              onChange={(e) =>
                change({ codec: e.target.value as ExportConfig["codec"] })
              }
              className={SELECT_CLASS}
            >
              {CODECS.map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </select>
          </label>
          <label className="space-y-1.5">
            <span className="block text-zinc-400">인코더</span>
            <select
              value={draft.encoder}
              onChange={(e) =>
                change({ encoder: e.target.value as ExportConfig["encoder"] })
              }
              className={SELECT_CLASS}
            >
              {ENCODERS.map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </select>
          </label>
          <label className="space-y-1.5">
            <span className="block text-zinc-400">품질 지정</span>
            <select
              value={draft.rateControl}
              onChange={(e) =>
                change({
                  rateControl: e.target.value as ExportConfig["rateControl"],
                })
              }
              className={SELECT_CLASS}
            >
              <option value="quality">품질값 (낮을수록 고화질)</option>
              <option value="bitrate">평균 비트레이트</option>
            </select>
          </label>
          <label className="space-y-1.5">
            <span className="block text-zinc-400">
              {draft.rateControl === "bitrate" ? "비트레이트 Mbps" : "품질값"} (
              {amount.min}~{amount.max})
            </span>
            <input
              key={amount.key}
              type="number"
              required
              min={amount.min}
              max={amount.max}
              step={1}
              defaultValue={draft[amount.key]}
              onChange={(e) => {
                if (e.target.validity.valid) {
                  change({ [amount.key]: Number(e.target.value) });
                }
              }}
              className={`${SELECT_CLASS} invalid:border-red-500`}
            />
          </label>
        </div>
        {draft.encoder !== "software" && (
          <p className="text-zinc-400">
            이 PC에서 선택한 인코더를 사용할 수 없으면 소프트웨어 인코더로
            저장합니다.
          </p>
        )}
      </fieldset>

      {mode === "individual_cuts" && (
        <label className="space-y-1.5">
          <span className="block text-zinc-400">파일명 패턴</span>
          <input
            type="text"
            required
            pattern=".*\S.*"
            value={draft.fileNamePattern}
            onChange={(e) => change({ fileNamePattern: e.target.value })}
            className={`${SELECT_CLASS} invalid:border-red-500`}
          />
          <span className="block text-zinc-400">
            사용할 수 있는 변수: {"{원본명} {순번} {시작} {종료}"}. 확장자는
            자동으로 붙습니다.
          </span>
        </label>
      )}

      <div className="flex justify-end gap-2">
        <button
          type="button"
          onClick={onClose}
          className="min-h-9 rounded-md border border-zinc-700 bg-zinc-800 px-3.5 py-1.5 font-medium text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
        >
          취소
        </button>
        <button
          type="submit"
          className="min-h-9 rounded-md border border-blue-600 bg-blue-700 px-3.5 py-1.5 font-medium text-white hover:bg-blue-600 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
        >
          폴더 선택 후 저장
        </button>
      </div>
    </form>
  );
}
