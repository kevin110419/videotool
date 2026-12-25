import { useAppStore } from "../stores/appStore";
import { useAssetStore } from "../stores/assetStore";
import { useJobStore } from "../stores/jobStore";
import { formatSize } from "../utils/size";

export const SELECT_CLASS =
  "min-h-8 w-full rounded-md border border-zinc-700 bg-zinc-800 px-2 py-1 text-xs text-zinc-100 focus:border-blue-400 focus:outline-none disabled:cursor-not-allowed disabled:opacity-50";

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
  const overview = useAssetStore((s) => s.overview);
  const install = useAssetStore((s) => s.install);
  const isJobRunning = useJobStore((s) => s.job?.status === "running");

  if (!config) {
    return null;
  }

  const { vad, whisper } = config;
  const models =
    overview?.assets.filter((asset) => asset.component === "whisper_model") ??
    [];
  const selected = models.find((asset) => asset.id === whisper.model);

  return (
    <div className="space-y-2 text-xs">
      <div className="grid grid-cols-[repeat(auto-fit,minmax(13rem,1fr))] gap-3">
        <label className="space-y-1.5">
          <span className="block text-zinc-400">Whisper 모델</span>
          <select
            value={whisper.model}
            disabled={saving}
            onChange={(e) =>
              void saveSttSettings(vad, { ...whisper, model: e.target.value })
            }
            className={SELECT_CLASS}
          >
            {!selected && (
              <option value={whisper.model}>
                {whisper.model}
                {overview && !overview.catalogError ? " - 목록에 없음" : ""}
              </option>
            )}
            {models.map((asset) => (
              <option key={asset.id} value={asset.id}>
                {asset.version} ({formatSize(asset.downloadBytes)}
                {asset.installed ? ", 설치됨" : ""})
              </option>
            ))}
          </select>
        </label>
        <label className="space-y-1.5">
          <span className="block text-zinc-400">원본 언어</span>
          <select
            value={whisper.language}
            disabled={saving}
            onChange={(e) =>
              void saveSttSettings(vad, {
                ...whisper,
                language: e.target.value,
              })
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
      {selected && !selected.installed && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="text-zinc-400">
            다음 STT 실행 시 다운로드합니다. 파일 크기{" "}
            {formatSize(selected.downloadBytes)}
            {overview?.freeBytes !== undefined &&
              `, 디스크 여유 공간 ${formatSize(overview.freeBytes)}`}
          </p>
          <button
            type="button"
            onClick={() => void install(selected.id)}
            disabled={isJobRunning}
            className="min-h-7 rounded border border-zinc-700 bg-zinc-800 px-2.5 text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            지금 다운로드
          </button>
        </div>
      )}
    </div>
  );
}
