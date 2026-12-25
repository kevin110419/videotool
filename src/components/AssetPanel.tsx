import { useState } from "react";
import { useAssetStore } from "../stores/assetStore";
import { useJobStore } from "../stores/jobStore";
import { useRuntimeStore } from "../stores/runtimeStore";
import type { AssetStatus, RuntimeComponent } from "../types/runtime";
import { formatSize } from "../utils/size";

const COMPONENT_LABELS: Record<RuntimeComponent, string> = {
  whisper: "STT 엔진",
  llama: "번역 엔진",
  ort: "VAD 실행 환경",
  ffmpeg: "FFmpeg / FFprobe",
  whisper_model: "Whisper 모델",
  llm_model: "번역 모델",
  vision_model: "분석 모델",
};

const BUTTON_CLASS =
  "min-h-7 shrink-0 rounded border border-zinc-700 bg-zinc-800 px-2.5 text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40";

function DeleteButton({
  name,
  disabled,
  onDelete,
}: {
  name: string;
  disabled: boolean;
  onDelete: () => void;
}) {
  const [confirming, setConfirming] = useState(false);

  if (!confirming) {
    return (
      <button
        type="button"
        aria-label={`${name} 삭제`}
        disabled={disabled}
        onClick={() => setConfirming(true)}
        className={BUTTON_CLASS}
      >
        삭제
      </button>
    );
  }
  return (
    <span className="flex items-center gap-1.5">
      <span className="text-amber-300">삭제할까요?</span>
      <button
        type="button"
        disabled={disabled}
        onClick={() => {
          setConfirming(false);
          onDelete();
        }}
        className={BUTTON_CLASS}
      >
        확인
      </button>
      <button
        type="button"
        onClick={() => setConfirming(false)}
        className={BUTTON_CLASS}
      >
        취소
      </button>
    </span>
  );
}

function AssetRow({ asset }: { asset: AssetStatus }) {
  const install = useAssetStore((s) => s.install);
  const remove = useAssetStore((s) => s.remove);
  const isJobRunning = useJobStore((s) => s.job?.status === "running");
  const isFfmpeg = asset.component === "ffmpeg";

  return (
    <li className="flex flex-wrap items-center justify-between gap-2 py-2">
      <div className="min-w-0">
        <p className="text-zinc-200">
          {COMPONENT_LABELS[asset.component]}
          {!isFfmpeg && (
            <span className="ml-2 break-all font-mono text-[11px] text-zinc-400">
              {asset.id}
            </span>
          )}
        </p>
        <p className="mt-0.5 font-mono text-[11px] text-zinc-400">
          {!isFfmpeg && `${asset.installed?.version} · `}
          {formatSize(asset.installed?.diskBytes ?? 0)}
          {asset.updateAvailable && (
            <span className="ml-2 text-blue-300">
              업데이트: {asset.version} ({formatSize(asset.downloadBytes)}{" "}
              다운로드)
            </span>
          )}
        </p>
      </div>
      <div className="flex items-center gap-1.5">
        {(asset.updateAvailable || isFfmpeg) && (
          <button
            type="button"
            disabled={isJobRunning}
            onClick={() => void install(asset.id)}
            className={BUTTON_CLASS}
          >
            {isFfmpeg ? "최신 버전 다시 받기" : "업데이트"}
          </button>
        )}
        <DeleteButton
          name={isFfmpeg ? "FFmpeg" : asset.id}
          disabled={isJobRunning}
          onDelete={() => void remove(asset.id)}
        />
      </div>
    </li>
  );
}

export function AssetPanel() {
  const overview = useAssetStore((s) => s.overview);
  const error = useAssetStore((s) => s.error);
  const removePartialDownloads = useAssetStore((s) => s.removePartialDownloads);
  const isJobRunning = useJobStore((s) => s.job?.status === "running");
  const manifestSource = useRuntimeStore((s) => s.status?.manifestSource);

  const installed = overview?.assets.filter((asset) => asset.installed) ?? [];
  const usedBytes = installed.reduce(
    (sum, asset) => sum + (asset.installed?.diskBytes ?? 0),
    overview?.partialBytes ?? 0,
  );

  return (
    <section
      aria-labelledby="asset-panel-heading"
      className="rounded-xl border border-zinc-800 bg-zinc-900/40 p-6 text-xs"
    >
      <h2
        id="asset-panel-heading"
        className="text-sm font-semibold text-zinc-200"
      >
        다운로드한 실행 파일과 모델
      </h2>
      {error && (
        <div
          role="alert"
          className="mt-4 rounded-lg border border-red-800 bg-red-950/60 px-4 py-3 text-red-200"
        >
          {error}
        </div>
      )}
      {overview ? (
        <>
          <p className="mt-1 text-zinc-400">
            사용 중 {formatSize(usedBytes)}
            {overview.freeBytes !== undefined &&
              ` · 디스크 여유 공간 ${formatSize(overview.freeBytes)}`}
            {manifestSource && ` · 카탈로그 ${manifestSource}`}
          </p>
          {overview.catalogError && (
            <p className="mt-2 text-amber-300">
              카탈로그를 불러오지 못해 업데이트를 확인할 수 없습니다.{" "}
              {overview.catalogError}
            </p>
          )}
          <ul className="mt-3 divide-y divide-zinc-800">
            {installed.map((asset) => (
              <AssetRow key={asset.id} asset={asset} />
            ))}
            {overview.partialBytes > 0 && (
              <li className="flex flex-wrap items-center justify-between gap-2 py-2">
                <div>
                  <p className="text-zinc-200">다운로드가 끝나지 않은 파일</p>
                  <p className="mt-0.5 font-mono text-[11px] text-zinc-400">
                    {formatSize(overview.partialBytes)} · 같은 기능을 다시
                    실행하면 이어받습니다.
                  </p>
                </div>
                <DeleteButton
                  name="다운로드가 끝나지 않은 파일"
                  disabled={isJobRunning}
                  onDelete={() => void removePartialDownloads()}
                />
              </li>
            )}
          </ul>
          {installed.length === 0 && (
            <p className="mt-3 text-zinc-400">
              설치된 파일이 없습니다. 기능을 처음 실행할 때 필요한 파일만
              다운로드합니다.
            </p>
          )}
        </>
      ) : (
        <p className="mt-3 text-zinc-400">설치 상태를 확인하는 중입니다...</p>
      )}
    </section>
  );
}
