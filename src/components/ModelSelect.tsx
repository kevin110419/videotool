import { useAssetStore } from "../stores/assetStore";
import { useJobStore } from "../stores/jobStore";
import type { RuntimeComponent } from "../types/runtime";
import { formatSize } from "../utils/size";

export const SELECT_CLASS =
  "min-h-8 w-full rounded-md border border-zinc-700 bg-zinc-800 px-2 py-1 text-xs text-zinc-100 focus:border-blue-400 focus:outline-none disabled:cursor-not-allowed disabled:opacity-50";

export function ModelSelect({
  label,
  component,
  value,
  disabled,
  onChange,
}: {
  label: string;
  component: RuntimeComponent;
  value: string;
  disabled: boolean;
  onChange: (modelId: string) => void;
}) {
  const overview = useAssetStore((s) => s.overview);
  const models =
    overview?.assets.filter((asset) => asset.component === component) ?? [];

  return (
    <label className="space-y-1.5">
      <span className="block text-zinc-400">{label}</span>
      <select
        value={value}
        disabled={disabled}
        onChange={(e) => onChange(e.target.value)}
        className={SELECT_CLASS}
      >
        {!models.some((asset) => asset.id === value) && (
          <option value={value}>
            {value}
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
  );
}

/** 선택한 모델이 설치되어 있지 않으면 크기를 안내하고 다운로드 버튼을 표시한다. */
export function ModelDownloadNotice({
  modelId,
  jobName,
}: {
  modelId: string;
  jobName: string;
}) {
  const overview = useAssetStore((s) => s.overview);
  const install = useAssetStore((s) => s.install);
  const isJobRunning = useJobStore((s) => s.job?.status === "running");
  const selected = overview?.assets.find((asset) => asset.id === modelId);

  if (!selected || selected.installed) {
    return null;
  }

  return (
    <div className="flex flex-wrap items-center justify-between gap-2">
      <p className="text-zinc-400">
        다음 {jobName} 실행 시 다운로드합니다. 파일 크기{" "}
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
  );
}
