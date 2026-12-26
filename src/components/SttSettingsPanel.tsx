import { useState } from "react";
import { useAppStore } from "../stores/appStore";
import type { AppBootstrap, AppConfig } from "../types/ipc";
import { SttOptions } from "./SttOptions";

type VadConfig = AppConfig["vad"];
type WhisperConfig = AppConfig["whisper"];

interface NumberField<Key> {
  key: Key;
  label: string;
  min: number;
  max: number;
  integer?: boolean;
}

const VAD_FIELDS: NumberField<Exclude<keyof VadConfig, "enabled">>[] = [
  { key: "threshold", label: "발화 판정 임계값", min: 0.05, max: 0.95 },
  { key: "minSpeechMs", label: "최소 발화 길이 (ms)", min: 50, max: 5000, integer: true },
  { key: "minSilenceMs", label: "최소 무음 길이 (ms)", min: 50, max: 10000, integer: true },
  { key: "speechPadMs", label: "발화 전후 여유 (ms)", min: 0, max: 2000, integer: true },
  { key: "maxSpeechS", label: "발화 최대 길이 (초)", min: 5, max: 120 },
];

const WHISPER_FIELDS: NumberField<
  Exclude<keyof WhisperConfig, "model" | "language" | "usePreviousContext">
>[] = [
  { key: "threads", label: "스레드 수 (0: 자동)", min: 0, max: 128, integer: true },
  { key: "beamSize", label: "빔 탐색 크기", min: 1, max: 16, integer: true },
  { key: "bestOf", label: "샘플링 후보 수", min: 1, max: 16, integer: true },
  { key: "temperature", label: "디코딩 온도", min: 0, max: 1 },
  { key: "noSpeechThreshold", label: "무음 판정 임계값", min: 0, max: 1 },
  { key: "entropyThreshold", label: "엔트로피 임계값", min: 0, max: 10 },
  { key: "logprobThreshold", label: "로그 확률 임계값", min: -10, max: 0 },
];

function NumberFields<Key extends string>({
  fields,
  values,
  onChange,
}: {
  fields: NumberField<Key>[];
  values: Record<Key, number>;
  onChange: (key: Key, value: number) => void;
}) {
  return (
    <div className="grid gap-3 sm:grid-cols-3">
      {fields.map(({ key, label, min, max, integer }) => (
        <label key={key} className="space-y-1.5">
          <span className="block text-zinc-400">{label}</span>
          <input
            type="number"
            required
            min={min}
            max={max}
            step={integer ? 1 : "any"}
            // 입력 중인 "-"나 빈 값은 NaN이며, 빈 칸으로 두어 저장할 수 없게 한다.
            value={Number.isNaN(values[key]) ? "" : values[key]}
            onChange={(e) => onChange(key, e.target.valueAsNumber)}
            className="min-h-8 w-full rounded-md border border-zinc-700 bg-zinc-800 px-2 py-1 font-mono text-xs text-zinc-100 invalid:border-red-500 focus:border-blue-400 focus:outline-none"
          />
          <span className="block text-[11px] text-zinc-500">
            {min} ~ {max}
          </span>
        </label>
      ))}
    </div>
  );
}

function changedFields<T extends object>(saved: T, edited: T): Partial<T> {
  return Object.fromEntries(
    Object.entries(edited).filter(
      ([key, value]) => value !== saved[key as keyof T],
    ),
  ) as Partial<T>;
}

function ParameterForm({ bootstrap }: { bootstrap: AppBootstrap }) {
  const saving = useAppStore((s) => s.loading);
  const saveSttSettings = useAppStore((s) => s.saveSttSettings);
  const [vad, setVad] = useState(bootstrap.config.vad);
  const [whisper, setWhisper] = useState(bootstrap.config.whisper);

  // 모델과 언어는 바로 저장되므로 항상 현재 값을 유지한다.
  const saved = bootstrap.config;
  const { model, language } = saved.whisper;
  const buttonClass =
    "rounded-md border px-3 py-1.5 font-medium focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50";

  return (
    <form
      className="space-y-4 text-xs"
      onSubmit={(e) => {
        e.preventDefault();
        void saveSttSettings(
          changedFields(saved.vad, vad),
          changedFields(saved.whisper, { ...whisper, model, language }),
        );
      }}
    >
      <fieldset className="space-y-3 rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
        <legend className="px-1 font-medium text-zinc-200">
          음성 구간 감지 (VAD)
        </legend>
        <label className="flex items-center gap-2 text-zinc-200">
          <input
            type="checkbox"
            checked={vad.enabled}
            onChange={(e) => setVad({ ...vad, enabled: e.target.checked })}
          />
          VAD 사용 (끄면 무음을 제거하지 않고 전체 음성을 인식)
        </label>
        <NumberFields
          fields={VAD_FIELDS}
          values={vad}
          onChange={(key, value) => setVad({ ...vad, [key]: value })}
        />
      </fieldset>
      <fieldset className="space-y-3 rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
        <legend className="px-1 font-medium text-zinc-200">
          Whisper 추론 파라미터
        </legend>
        <label className="flex items-center gap-2 text-zinc-200">
          <input
            type="checkbox"
            checked={whisper.usePreviousContext}
            onChange={(e) =>
              setWhisper({ ...whisper, usePreviousContext: e.target.checked })
            }
          />
          이전 문맥 사용 (같은 문장이 반복되면 끄기)
        </label>
        <NumberFields
          fields={WHISPER_FIELDS}
          values={whisper}
          onChange={(key, value) => setWhisper({ ...whisper, [key]: value })}
        />
      </fieldset>
      <div className="flex items-center justify-end gap-2">
        <button
          type="button"
          onClick={() => {
            setVad(bootstrap.defaultConfig.vad);
            setWhisper(bootstrap.defaultConfig.whisper);
          }}
          disabled={saving}
          className={`${buttonClass} border-zinc-700 bg-zinc-800 text-zinc-100 hover:bg-zinc-700`}
        >
          기본값 입력
        </button>
        <button
          type="submit"
          disabled={saving}
          className={`${buttonClass} border-blue-600/80 bg-blue-950/75 text-blue-100 hover:bg-blue-900/80`}
        >
          파라미터 저장
        </button>
      </div>
    </form>
  );
}

export function SttSettingsPanel() {
  const bootstrap = useAppStore((s) => s.bootstrap);
  if (!bootstrap) {
    return null;
  }

  // 저장되거나 파일에서 다시 불러온 값이 바뀌면 입력란을 새 값으로 시작한다.
  const { vad, whisper } = bootstrap.config;
  const savedParameters = JSON.stringify({
    ...vad,
    ...whisper,
    model: undefined,
    language: undefined,
  });

  return (
    <section
      aria-labelledby="stt-settings-heading"
      className="space-y-4 rounded-xl border border-zinc-800 bg-zinc-900/40 p-6"
    >
      <div>
        <h2
          id="stt-settings-heading"
          className="text-sm font-semibold text-zinc-200"
        >
          STT 설정
        </h2>
        <p className="mt-1 text-xs text-zinc-400">
          `config.toml`에 저장되며 다음 STT 실행부터 적용됩니다.
        </p>
      </div>
      <SttOptions />
      <ParameterForm key={savedParameters} bootstrap={bootstrap} />
    </section>
  );
}
