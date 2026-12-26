import { useEffect, useState } from "react";
import { subscribeWindowFileDrop } from "../services/media";
import { isSubtitleFilePath } from "../services/subtitle";
import { useAppStore } from "../stores/appStore";
import { useAssetOverview } from "../stores/assetStore";
import { useJobStore } from "../stores/jobStore";
import { useSttStore } from "../stores/sttStore";
import { selectedRange, useSubtitleStore } from "../stores/subtitleStore";
import { getTranslateInput, useTranslateStore } from "../stores/translateStore";
import type { BackendKind } from "../types/runtime";
import { SubtitlePanel } from "./SubtitlePanel";
import { TranslateOptions } from "./TranslateOptions";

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

export function TranslateWorkspace() {
  const [isDragOver, setIsDragOver] = useState(false);

  useAssetOverview();
  const setActiveWorkspace = useAppStore((s) => s.setActiveWorkspace);
  const isJobRunning = useJobStore((s) => s.job?.status === "running");

  const sttLastResult = useSttStore((s) => s.lastResult);
  const editorSegments = useSubtitleStore((s) => s.segments);
  const editorSourcePath = useSubtitleStore((s) => s.sourcePath);
  const selectedSegmentId = useSubtitleStore((s) => s.selectedSegmentId);
  const rangeEndId = useSubtitleStore((s) => s.rangeEndId);

  const inputSource = useTranslateStore((s) => s.inputSource);
  const externalFilePath = useTranslateStore((s) => s.externalFilePath);
  const externalFileName = useTranslateStore((s) => s.externalFileName);
  // getTranslateInput()의 결과가 바뀔 때 다시 그린다.
  useTranslateStore((s) => s.externalSegments);
  const loadingFile = useTranslateStore((s) => s.loadingFile);
  const running = useTranslateStore((s) => s.running);
  const lastResult = useTranslateStore((s) => s.lastResult);
  const skippedCount = useTranslateStore((s) => s.skippedCount);
  const error = useTranslateStore((s) => s.error);

  const setInputSource = useTranslateStore((s) => s.setInputSource);
  const pickExternalSubtitleFile = useTranslateStore(
    (s) => s.pickExternalSubtitleFile,
  );
  const loadExternalSubtitleFromPath = useTranslateStore(
    (s) => s.loadExternalSubtitleFromPath,
  );
  const runTranslate = useTranslateStore((s) => s.runTranslate);
  const clearError = useTranslateStore((s) => s.clearError);

  const inputSegments = getTranslateInput().segments;
  const range = selectedRange({
    segments: editorSegments,
    selectedSegmentId,
    rangeEndId,
  });

  const canRunTranslate =
    !running && !isJobRunning && inputSegments.length > 0;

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
        const subtitlePaths = paths.filter(isSubtitleFilePath);
        if (subtitlePaths.length > 0) {
          void loadExternalSubtitleFromPath(subtitlePaths[0]);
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
  }, [loadExternalSubtitleFromPath]);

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
            로컬 LLM 자막 번역 작업 영역
          </h2>
          <p className="mt-1 text-xs text-zinc-400">
            외부 SRT 자막 파일 또는 STT 생성 자막을 로컬 llama.cpp로 문맥 유지 번역하고 타임스탬프를 100% 보존합니다. 필요 시 런타임과 선택한 모델이 온디맨드 다운로드되며 GPU 실패 시 CPU로 자동 폴백됩니다.
          </p>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <button
            type="button"
            onClick={() => void pickExternalSubtitleFile()}
            disabled={loadingFile || running || isJobRunning}
            className="min-h-9 rounded-md border border-zinc-700 bg-zinc-800 px-3.5 py-1.5 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50"
          >
            {loadingFile ? "자막 불러오는 중..." : "외부 SRT 불러오기"}
          </button>
          <button
            type="button"
            onClick={() => void runTranslate()}
            disabled={!canRunTranslate}
            className="min-h-9 rounded-md border border-blue-600/80 bg-blue-950/75 px-4 py-1.5 text-xs font-medium text-blue-100 hover:bg-blue-900/80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            {running ? "번역 실행 중..." : "로컬 LLM 번역 실행"}
          </button>
          <button
            type="button"
            onClick={() => void runTranslate(true)}
            disabled={!range || running || isJobRunning}
            title="아래 목록에서 선택한 자막만 번역합니다. Shift를 누른 채 번호를 누르면 여러 자막을 선택합니다."
            className="min-h-9 rounded-md border border-zinc-700 bg-zinc-800 px-3.5 py-1.5 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50"
          >
            선택 자막만 번역
            {range &&
              ` (#${range[0] + 1}${range[0] === range[1] ? "" : `~#${range[1] + 1}`})`}
          </button>
        </div>
      </div>

      {isDragOver && (
        <div
          role="status"
          aria-live="polite"
          className="rounded-lg border border-dashed border-blue-400 bg-blue-950/40 px-4 py-3 text-center text-xs font-medium text-blue-200"
        >
          여기에 외부 SRT 자막 파일을 놓아 번역 입력으로 지정하세요.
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

      <div className="grid shrink-0 grid-cols-[minmax(0,3fr)_minmax(280px,2fr)] gap-4">
        <div className="flex flex-col gap-3 rounded-lg border border-zinc-800 bg-zinc-950/70 p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h3 className="text-xs font-semibold text-zinc-200">
              번역 입력 자막 선택 (원본 읽기 전용)
            </h3>
            <div
              role="group"
              aria-label="번역 입력 경로 선택"
              className="flex items-center gap-1.5"
            >
              <button
                type="button"
                aria-pressed={inputSource === "external_file"}
                onClick={() => setInputSource("external_file")}
                disabled={running || isJobRunning}
                className={`min-h-7 rounded border px-2.5 py-1 text-xs transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50 ${
                  inputSource === "external_file"
                    ? "border-blue-500 bg-blue-950/60 text-blue-100"
                    : "border-zinc-800 bg-zinc-900 text-zinc-300 hover:border-zinc-700"
                }`}
              >
                외부 자막 파일 (.srt)
              </button>
              <button
                type="button"
                aria-pressed={inputSource === "stt_subtitles"}
                onClick={() => setInputSource("stt_subtitles")}
                disabled={running || isJobRunning}
                className={`min-h-7 rounded border px-2.5 py-1 text-xs transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50 ${
                  inputSource === "stt_subtitles"
                    ? "border-blue-500 bg-blue-950/60 text-blue-100"
                    : "border-zinc-800 bg-zinc-900 text-zinc-300 hover:border-zinc-700"
                }`}
              >
                STT 생성 자막
              </button>
            </div>
          </div>

          {inputSource === "external_file" ? (
            externalFilePath ? (
              <div className="rounded-md border border-zinc-800 bg-zinc-900/70 px-3 py-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <p className="text-xs font-medium text-zinc-100">
                    {externalFileName}
                  </p>
                  <span className="rounded border border-zinc-700 bg-zinc-800 px-2 py-0.5 font-mono text-[11px] text-zinc-300">
                    {inputSegments.length}개 세그먼트
                  </span>
                </div>
                <p className="mt-1 break-all font-mono text-[11px] text-zinc-400">
                  <code>{externalFilePath}</code>
                </p>
              </div>
            ) : (
              <p className="rounded border border-dashed border-zinc-800 px-3 py-4 text-center text-xs text-zinc-400">
                외부 SRT 자막 파일이 선택되지 않았습니다. 상단 &ldquo;외부 SRT 불러오기&rdquo; 버튼을 누르거나 파일을 끌어다 놓으세요.
              </p>
            )
          ) : inputSegments.length > 0 ? (
            <div className="rounded-md border border-zinc-800 bg-zinc-900/70 px-3 py-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <p className="text-xs font-medium text-zinc-100">
                  {sttLastResult
                    ? `STT 생성 자막 (${sttLastResult.detectedLanguageLabel})`
                    : "현재 자막 편집기 세그먼트"}
                </p>
                <span className="rounded border border-zinc-700 bg-zinc-800 px-2 py-0.5 font-mono text-[11px] text-zinc-300">
                  {inputSegments.length}개 세그먼트
                </span>
              </div>
              {(sttLastResult?.mediaPath ?? editorSourcePath) && (
                <p className="mt-1 break-all font-mono text-[11px] text-zinc-400">
                  <code>{sttLastResult?.mediaPath ?? editorSourcePath}</code>
                </p>
              )}
            </div>
          ) : (
            <div className="flex flex-col items-center gap-2 rounded border border-dashed border-zinc-800 px-3 py-4 text-center text-xs text-zinc-400">
              <p>사용 가능한 STT 자막이 없습니다. STT 자막 탭에서 먼저 자막을 생성하거나 외부 SRT 파일을 불러오세요.</p>
              <button
                type="button"
                onClick={() => setActiveWorkspace("stt")}
                className="min-h-7 rounded border border-zinc-700 bg-zinc-800 px-2.5 text-[11px] font-medium text-zinc-200 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
              >
                STT 자막 작업 영역으로 이동
              </button>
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
                    로컬 LLM 번역 완료
                  </span>
                  <span
                    data-testid="translate-target-language"
                    className="rounded border border-emerald-600/80 bg-emerald-900/60 px-2 py-0.5 font-mono text-[11px] font-medium text-emerald-100"
                  >
                    대상 언어: {lastResult.targetLanguageLabel}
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

              <dl className="mt-2.5 grid gap-2 text-[11px] sm:grid-cols-3">
                <div>
                  <dt className="text-emerald-300/80">번역 세그먼트</dt>
                  <dd className="font-mono text-emerald-50">
                    {lastResult.segments.length} / {lastResult.originalCount}개
                  </dd>
                </div>
                <div>
                  <dt className="text-emerald-300/80">청킹 / 분할 재시도</dt>
                  <dd className="font-mono text-emerald-50">
                    {lastResult.chunkCount}청크 · 재시도 {lastResult.splitRetryCount}회
                  </dd>
                </div>
                <div>
                  <dt className="text-emerald-300/80">실행 백엔드</dt>
                  <dd className="font-mono text-emerald-50">
                    {formatBackendName(lastResult.usedBackend)}
                  </dd>
                </div>
              </dl>
              {skippedCount > 0 && (
                <p className="mt-2 text-amber-200">
                  번역하는 동안 원문이 바뀌거나 삭제된 자막 {skippedCount}개에는
                  번역문을 넣지 않았습니다.
                </p>
              )}
            </div>
          )}
        </div>

        <div className="flex flex-col gap-3 rounded-lg border border-zinc-800 bg-zinc-950/70 p-4">
          <h3 className="text-xs font-semibold text-zinc-200">번역 설정</h3>

          <TranslateOptions />

          <p className="text-[11px] leading-relaxed text-zinc-400">
            로컬 `llama-server`는 `127.0.0.1` 동적 포트와 일회성 세션 토큰으로 격리 실행되며, JSON Schema 제약 디코딩과 실패 청크 이분 분할 재시도로 타임스탬프를 보존합니다. 완료·취소 즉시 서버를 종료해 VRAM을 회수합니다.
          </p>

          <dl className="grid grid-cols-2 gap-x-3 gap-y-1.5 text-[11px]">
            <div>
              <dt className="text-zinc-500">청크 크기</dt>
              <dd className="font-mono text-zinc-200">20 세그먼트</dd>
            </div>
            <div>
              <dt className="text-zinc-500">Sliding Window</dt>
              <dd className="font-mono text-zinc-200">이전 3 / 이후 2</dd>
            </div>
            <div>
              <dt className="text-zinc-500">컨텍스트 (n_ctx)</dt>
              <dd className="font-mono text-zinc-200">8192</dd>
            </div>
            <div>
              <dt className="text-zinc-500">온도 / Thinking</dt>
              <dd className="font-mono text-zinc-200">0.2 / OFF</dd>
            </div>
          </dl>
        </div>
      </div>

      <div className="flex-[1_0_6rem] overflow-y-auto">
        <SubtitlePanel alwaysCompare />
      </div>
    </section>
  );
}
