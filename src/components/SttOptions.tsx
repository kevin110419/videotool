import { useAppStore } from "../stores/appStore";
import {
  ModelDownloadNotice,
  ModelSelect,
  SELECT_CLASS,
} from "./ModelSelect";

const LANGUAGES = [
  ["auto", "자동 인식"],
  ["ko", "한국어"],
  ["en", "영어"],
  ["ja", "일본어"],
  ["zh", "중국어"],
  ["es", "스페인어"],
  ["fr", "프랑스어"],
  ["de", "독일어"],
  ["ru", "러시아어"],
  ["pt", "포르투갈어"],
  ["it", "이탈리아어"],
  ["vi", "베트남어"],
  ["th", "태국어"],
  ["id", "인도네시아어"],
];

/** Whisper 모델과 원본 언어 선택. 바꾸는 즉시 저장하고 다음 STT 실행부터 적용한다. */
export function SttOptions() {
  const config = useAppStore((s) => s.bootstrap?.config);
  const saving = useAppStore((s) => s.loading);
  const saveSttSettings = useAppStore((s) => s.saveSttSettings);

  if (!config) {
    return null;
  }

  const { whisper } = config;

  return (
    <div className="space-y-2 text-xs">
      <div className="grid grid-cols-[repeat(auto-fit,minmax(13rem,1fr))] gap-3">
        <ModelSelect
          label="Whisper 모델"
          component="whisper_model"
          value={whisper.model}
          disabled={saving}
          onChange={(model) => void saveSttSettings({}, { model })}
        />
        <label className="space-y-1.5">
          <span className="block text-zinc-400">원본 언어</span>
          <select
            value={whisper.language}
            disabled={saving}
            onChange={(e) =>
              void saveSttSettings({}, { language: e.target.value })
            }
            className={SELECT_CLASS}
          >
            {LANGUAGES.map(([code, label]) => (
              <option key={code} value={code}>
                {label}
              </option>
            ))}
          </select>
        </label>
      </div>
      <ModelDownloadNotice modelId={whisper.model} jobName="STT" />
    </div>
  );
}
