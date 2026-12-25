import { useEffect, useState } from "react";
import { subscribeWindowFileDrop } from "../services/media";
import { isSubtitleFilePath } from "../services/subtitle";
import { useAppStore } from "../stores/appStore";
import { useAssetOverview } from "../stores/assetStore";
import { useJobStore } from "../stores/jobStore";
import { useMediaStore } from "../stores/mediaStore";
import { useSttStore } from "../stores/sttStore";
import { useSubtitleStore } from "../stores/subtitleStore";
import type { BackendKind } from "../types/runtime";
import { formatDurationMs } from "../utils/timecode";
import { SttOptions } from "./SttOptions";
import { SubtitlePanel } from "./SubtitlePanel";
import { VideoPlayer } from "./VideoPlayer";

function formatBackendName(backend: BackendKind): string {
  switch (backend) {
    case "cuda":
      return "CUDA (NVIDIA)";
    case "vulkan":
      return "Vulkan";
    case "rocm":
      return "ROCm (AMD)";
    case "cpu":
      return "CPU";
  }
}

export function SttWorkspace() {
  const [isDragOver, setIsDragOver] = useState(false);
  const [copiedPath, setCopiedPath] = useState(false);

  const bootstrap = useAppStore((s) => s.bootstrap);
  const reloadConfig = useAppStore((s) => s.reloadConfig);
  const setActiveWorkspace = useAppStore((s) => s.setActiveWorkspace);

  const mediaItems = useMediaStore((s) => s.items);
  const loadMediaPaths = useMediaStore((s) => s.loadPaths);
  const selectMedia = useMediaStore((s) => s.selectMedia);
  const isJobRunning = useJobStore((s) => s.job?.status === "running");

  const selectedMediaPath = useSttStore((s) => s.selectedMediaPath);
  const selectedFileName = useSttStore((s) => s.selectedFileName);
  const running = useSttStore((s) => s.running);
  const lastResult = useSttStore((s) => s.lastResult);
  const error = useSttStore((s) => s.error);
  const pickVideoFile = useSttStore((s) => s.pickVideoFile);
  const selectMediaPath = useSttStore((s) => s.selectMediaPath);
  const runStt = useSttStore((s) => s.runStt);
  const clearError = useSttStore((s) => s.clearError);

  useAssetOverview();

  const matchedMedia =
    mediaItems.find((item) => item.path === selectedMediaPath) ?? null;

  useEffect(() => {
    let active = true;
    let unlistenDrop: (() => void) | undefined;

    void subscribeWindowFileDrop({
      onHover: (hovering) => {
        if (active) {
          setIsDragOver(hovering);
        }
      },
      onDrop: (paths) => {
        if (!active) {
          return;
        }
        const mediaPaths = paths.filter((p) => !isSubtitleFilePath(p));
        const subtitlePaths = paths.filter(isSubtitleFilePath);
        if (mediaPaths.length > 0) {
          selectMediaPath(mediaPaths[0]);
          void loadMediaPaths([mediaPaths[0]]);
        } else if (subtitlePaths.length > 0) {
          void useSubtitleStore.getState().importFromPath(subtitlePaths[0]);
        }
      },
    }).then((fn) => {
      if (active) {
        unlistenDrop = fn;
      } else {
        fn();
      }
    });

    return () => {
      active = false;
      unlistenDrop?.();
    };
  }, [loadMediaPaths, selectMediaPath]);

  const handleCopyConfigPath = async () => {
    const path = bootstrap?.configPath;
    if (!path || !navigator.clipboard?.writeText) {
      return;
    }
    try {
      await navigator.clipboard.writeText(path);
      setCopiedPath(true);
      window.setTimeout(() => setCopiedPath(false), 2000);
    } catch {
      // 클립보드 권한이 제한된 환경에서는 사용자가 경로 텍스트를 직접 선택해 복사한다.
    }
  };

  const vad = bootstrap?.config.vad;
  const whisper = bootstrap?.config.whisper;

  return (
    <section
      onDragOver={(e) => {
        e.preventDefault();
      }}
      onDrop={(e) => {
        e.preventDefault();
      }}
      className={`flex flex-1 flex-col gap-3 rounded-xl border bg-zinc-900/60 p-4 transition-colors ${
        isDragOver
          ? "border-blue-500 ring-2 ring-blue-500/40"
          : "border-zinc-800"
      }`}
    >
      <div className="flex items-center justify-between gap-3">
        <div>
          <h2 className="text-lg font-semibold text-zinc-50">
            STT 자동 자막 생성 작업 영역
          </h2>
          <p className="mt-1 text-xs text-zinc-400">
            Silero VAD(ONNX Runtime CPU) 전처리와 whisper.cpp로 동영상 자막을 생성합니다. 필요 시 실행 파일과 선택한 모델이 온디맨드 다운로드되며 GPU 실패 시 CPU로 자동 폴백됩니다.
          </p>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <button
            type="button"
            onClick={() => void pickVideoFile()}
            disabled={running || isJobRunning}
            className="min-h-9 rounded-md border border-zinc-700 bg-zinc-800 px-3.5 py-1.5 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50"
          >
            동영상 선택
          </button>
          <button
            type="button"
            onClick={() => void runStt()}
            disabled={!selectedMediaPath || running || isJobRunning}
            className="min-h-9 rounded-md border border-blue-600/80 bg-blue-950/75 px-4 py-1.5 text-xs font-medium text-blue-100 hover:bg-blue-900/80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            {running ? "STT 실행 중..." : "STT 자막 생성 실행"}
          </button>
        </div>
      </div>

      {isDragOver && (
        <div
          role="status"
          aria-live="polite"
          className="rounded-lg border border-dashed border-blue-400 bg-blue-950/40 px-4 py-3 text-center text-xs font-medium text-blue-200"
        >
          여기에 동영상 파일을 놓아 STT 입력으로 지정하세요.
        </div>
      )}

      {error && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 rounded-lg border border-red-800 bg-red-950/60 px-4 py-3 text-xs text-red-200"
        >
          <span>{error}</span>
          <button
            type="button"
            onClick={clearError}
            className="min-h-7 shrink-0 rounded border border-red-700/80 px-2.5 text-xs text-red-100 hover:bg-red-900/50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
          >
            닫기
          </button>
        </div>
      )}

      <div className="grid shrink-0 grid-cols-[minmax(0,2fr)_minmax(280px,1fr)] gap-4">
        <VideoPlayer media={matchedMedia} />

        {/* 정보 열은 플레이어 열의 높이를 따르고, 넘치는 내용은 열 안에서 스크롤한다. */}
        <div className="flex flex-col gap-3 overflow-y-auto [contain:size]">
          <div className="flex shrink-0 flex-col gap-3 rounded-lg border border-zinc-800 bg-zinc-950/70 p-3.5">
            <SttOptions />
            <h3 className="text-xs font-semibold text-zinc-200">
              입력 동영상 (읽기 전용)
            </h3>

            {selectedMediaPath ? (
              <div className="rounded-md border border-zinc-800 bg-zinc-900/70 px-3 py-2.5">
                <p className="text-xs font-medium text-zinc-100">
                  {selectedFileName}
                </p>
                <p className="mt-1 break-all font-mono text-[11px] text-zinc-400">
                  <code>{selectedMediaPath}</code>
                </p>
                {matchedMedia && (
                  <p className="mt-1.5 font-mono text-[11px] text-zinc-400">
                    {matchedMedia.width}×{matchedMedia.height} ·{" "}
                    {formatDurationMs(matchedMedia.durationSec)} · 오디오{" "}
                    {matchedMedia.hasAudio ? "있음" : "없음"}
                  </p>
                )}
              </div>
            ) : (
              <p className="rounded border border-dashed border-zinc-800 px-3 py-4 text-center text-xs text-zinc-400">
                STT를 실행할 동영상이 선택되지 않았습니다. 상단 &ldquo;동영상 선택&rdquo; 버튼을 누르거나 파일을 끌어다 놓으세요.
              </p>
            )}

            {mediaItems.length > 0 && (
              <div className="space-y-1.5">
                <p className="text-[11px] text-zinc-400">
                  이미 불러온 미디어에서 바로 선택
                </p>
                <ul className="flex flex-wrap gap-1.5">
                  {mediaItems.map((item) => {
                    const isCurrent = item.path === selectedMediaPath;
                    return (
                      <li key={item.id}>
                        <button
                          type="button"
                          aria-pressed={isCurrent}
                          onClick={() => {
                            selectMediaPath(item.path, item.fileName);
                            selectMedia(item.id);
                          }}
                          className={`min-h-7 rounded border px-2.5 py-1 text-xs transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 ${
                            isCurrent
                              ? "border-blue-500 bg-blue-950/60 text-blue-100"
                              : "border-zinc-800 bg-zinc-900 text-zinc-300 hover:border-zinc-700"
                          }`}
                        >
                          {item.fileName}
                        </button>
                      </li>
                    );
                  })}
                </ul>
              </div>
            )}

            {lastResult && (
              <div
                role="status"
                aria-live="polite"
                className="rounded-lg border border-emerald-800/80 bg-emerald-950/35 p-3.5 text-xs text-emerald-100"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-semibold text-emerald-200">
                      STT 자막 생성 완료
                    </span>
                    <span
                      data-testid="stt-detected-language"
                      className="rounded border border-emerald-600/80 bg-emerald-900/60 px-2 py-0.5 font-mono text-[11px] font-medium text-emerald-100"
                    >
                      감지 언어: {lastResult.detectedLanguageLabel}
                    </span>
                    {lastResult.fellBackToCpu && (
                      <span className="rounded border border-amber-600/80 bg-amber-950/60 px-2 py-0.5 text-[11px] text-amber-200">
                        CPU 자동 폴백 적용
                      </span>
                    )}
                  </div>

                  <button
                    type="button"
                    onClick={() => setActiveWorkspace("edit")}
                    className="min-h-7 rounded border border-emerald-700/80 bg-emerald-900/50 px-2.5 text-[11px] font-medium text-emerald-100 hover:bg-emerald-800/60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
                  >
                    편집 타임라인에서 보기
                  </button>
                </div>

                <dl className="mt-2.5 grid gap-2 text-[11px]">
                  <div>
                    <dt className="text-emerald-300/80">생성 세그먼트</dt>
                    <dd className="font-mono text-emerald-50">
                      {lastResult.segments.length}개
                    </dd>
                  </div>
                  <div>
                    <dt className="text-emerald-300/80">VAD 발화 구간</dt>
                    <dd className="font-mono text-emerald-50">
                      {lastResult.vadEnabled
                        ? `${lastResult.speechWindowsCount}개 (${formatDurationMs(lastResult.speechDurationMs / 1000)} / ${formatDurationMs(lastResult.totalAudioMs / 1000)})`
                        : "VAD 사용 안 함"}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-emerald-300/80">실행 백엔드</dt>
                    <dd className="font-mono text-emerald-50">
                      {formatBackendName(lastResult.usedBackend)}
                    </dd>
                  </div>
                </dl>

                {lastResult.vadEnabled && lastResult.segments.length === 0 && (
                  <p className="mt-2 text-[11px] text-amber-200">
                    VAD 전처리 결과 발화 구간이 감지되지 않아 빈 자막으로 완료되었습니다. 필요 시 설정 화면에서 VAD 발화 판정 임계값을 조정해 주세요.
                  </p>
                )}
              </div>
            )}
          </div>

          <div className="flex shrink-0 flex-col gap-3 rounded-lg border border-zinc-800 bg-zinc-950/70 p-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="text-xs font-semibold text-zinc-200">
                내장 STT 설정 (`config.toml`) 안내
              </h3>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => setActiveWorkspace("settings")}
                  className="min-h-7 rounded border border-zinc-700 bg-zinc-800 px-2.5 text-[11px] text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
                >
                  설정에서 변경
                </button>
                <button
                  type="button"
                  onClick={() => void handleCopyConfigPath()}
                  disabled={!bootstrap?.configPath}
                  className="min-h-7 rounded border border-zinc-700 bg-zinc-800 px-2.5 text-[11px] text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
                >
                  {copiedPath ? "복사됨" : "경로 복사"}
                </button>
                <button
                  type="button"
                  onClick={() => void reloadConfig()}
                  disabled={!bootstrap}
                  className="min-h-7 rounded border border-zinc-700 bg-zinc-800 px-2.5 text-[11px] text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
                >
                  다시 불러오기
                </button>
              </div>
            </div>

            <p className="text-[11px] leading-relaxed text-zinc-400">
              VAD 및 Whisper 추론 파라미터는 설정 화면에서 바꾸거나, 아래 설정 파일을 텍스트 편집기로 직접 수정한 뒤 STT를 재실행하면 반영됩니다. 잘못된 값이 입력되면 기본값으로 자동 복구됩니다.
            </p>

            <div className="rounded border border-zinc-800 bg-zinc-900/70 px-2.5 py-2 font-mono text-[11px] text-zinc-200">
              <code className="break-all">
                {bootstrap?.configPath ?? "데스크톱 앱 실행 시 경로가 표시됩니다."}
              </code>
            </div>

            {vad && whisper && (
              <dl className="grid grid-cols-2 gap-x-3 gap-y-1.5 text-[11px]">
                <div>
                  <dt className="text-zinc-500">vad.enabled</dt>
                  <dd className="font-mono text-zinc-200">
                    {String(vad.enabled)}
                  </dd>
                </div>
                <div>
                  <dt className="text-zinc-500">vad.threshold</dt>
                  <dd className="font-mono text-zinc-200">{vad.threshold}</dd>
                </div>
                <div>
                  <dt className="text-zinc-500">vad.min_speech_ms</dt>
                  <dd className="font-mono text-zinc-200">{vad.minSpeechMs}</dd>
                </div>
                <div>
                  <dt className="text-zinc-500">vad.min_silence_ms</dt>
                  <dd className="font-mono text-zinc-200">{vad.minSilenceMs}</dd>
                </div>
                <div>
                  <dt className="text-zinc-500">vad.speech_pad_ms</dt>
                  <dd className="font-mono text-zinc-200">{vad.speechPadMs}</dd>
                </div>
                <div>
                  <dt className="text-zinc-500">vad.max_speech_s</dt>
                  <dd className="font-mono text-zinc-200">{vad.maxSpeechS}</dd>
                </div>
                <div>
                  <dt className="text-zinc-500">whisper.threads</dt>
                  <dd className="font-mono text-zinc-200">
                    {whisper.threads === 0 ? "0 (자동)" : whisper.threads}
                  </dd>
                </div>
                <div>
                  <dt className="text-zinc-500">whisper.beam_size</dt>
                  <dd className="font-mono text-zinc-200">{whisper.beamSize}</dd>
                </div>
                <div>
                  <dt className="text-zinc-500">whisper.best_of</dt>
                  <dd className="font-mono text-zinc-200">{whisper.bestOf}</dd>
                </div>
                <div>
                  <dt className="text-zinc-500">whisper.temperature</dt>
                  <dd className="font-mono text-zinc-200">
                    {whisper.temperature}
                  </dd>
                </div>
                <div>
                  <dt className="text-zinc-500">whisper.no_speech_threshold</dt>
                  <dd className="font-mono text-zinc-200">
                    {whisper.noSpeechThreshold}
                  </dd>
                </div>
                <div>
                  <dt className="text-zinc-500">whisper.entropy_threshold</dt>
                  <dd className="font-mono text-zinc-200">
                    {whisper.entropyThreshold}
                  </dd>
                </div>
                <div>
                  <dt className="text-zinc-500">whisper.logprob_threshold</dt>
                  <dd className="font-mono text-zinc-200">
                    {whisper.logprobThreshold}
                  </dd>
                </div>
                <div>
                  <dt className="text-zinc-500">whisper.use_previous_context</dt>
                  <dd className="font-mono text-zinc-200">
                    {String(whisper.usePreviousContext)}
                  </dd>
                </div>
              </dl>
            )}
          </div>
        </div>
      </div>

      <div className="flex-[1_0_6rem] overflow-y-auto">
        <SubtitlePanel activeMediaFileName={selectedFileName} />
      </div>
    </section>
  );
}
