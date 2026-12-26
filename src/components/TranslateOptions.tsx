import { useAppStore } from "../stores/appStore";
import type { TranslateStyle } from "../types/ipc";
import {
  ModelDownloadNotice,
  ModelSelect,
  SELECT_CLASS,
} from "./ModelSelect";

const LANGUAGES = [
  ["ko", "한국어"],
  ["en", "영어"],
  ["ja", "일본어"],
  ["zh-Hans", "중국어 간체"],
  ["zh-Hant", "중국어 번체"],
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

const STYLES: [TranslateStyle, string][] = [
  ["conversational", "구어체/방송 자막체"],
  ["formal", "격식체"],
  ["literal", "직역 중심"],
];

/** 번역 설정. 바꾸는 즉시 저장하고 다음 번역부터 적용한다. */
export function TranslateOptions() {
  const translate = useAppStore((s) => s.bootstrap?.config.translate);
  const saving = useAppStore((s) => s.loading);
  const save = useAppStore((s) => s.saveTranslateSettings);

  if (!translate) {
    return null;
  }

  return (
    <div className="space-y-2 text-xs">
      <div className="grid grid-cols-2 gap-3">
        <ModelSelect
          label="번역 모델"
          component="llm_model"
          value={translate.model}
          disabled={saving}
          onChange={(model) => void save({ model })}
        />
        <label className="space-y-1.5">
          <span className="block text-zinc-400">대상 언어</span>
          <select
            value={translate.targetLanguage}
            disabled={saving}
            onChange={(e) => void save({ targetLanguage: e.target.value })}
            className={SELECT_CLASS}
          >
            {LANGUAGES.map(([code, label]) => (
              <option key={code} value={code}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <label className="space-y-1.5">
          <span className="block text-zinc-400">번역 스타일</span>
          <select
            value={translate.style}
            disabled={saving}
            onChange={(e) =>
              void save({ style: e.target.value as TranslateStyle })
            }
            className={SELECT_CLASS}
          >
            {STYLES.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <label className="space-y-1.5">
          <span className="block text-zinc-400">
            한 줄 권장 글자 수 (10~60)
          </span>
          <input
            key={translate.maxLineChars}
            type="number"
            min={10}
            max={60}
            step={1}
            placeholder="제한 없음"
            defaultValue={translate.maxLineChars || ""}
            disabled={saving}
            onBlur={(e) => {
              const maxLineChars = Number(e.target.value);
              if (
                e.target.validity.valid &&
                maxLineChars !== translate.maxLineChars
              ) {
                void save({ maxLineChars });
              }
            }}
            className={`${SELECT_CLASS} invalid:border-red-500`}
          />
        </label>
      </div>
      <ModelDownloadNotice modelId={translate.model} jobName="번역" />
    </div>
  );
}
