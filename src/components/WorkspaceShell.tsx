import * as Tabs from "@radix-ui/react-tabs";
import { useEffect } from "react";
import { subscribeSttCompleted } from "../services/stt";
import { subscribeTranslateCompleted } from "../services/translate";
import { useAppStore } from "../stores/appStore";
import { useJobStore } from "../stores/jobStore";
import { useSttStore } from "../stores/sttStore";
import { useTranslateStore } from "../stores/translateStore";
import type { WorkspaceId } from "../types/ipc";
import { EditWorkspace } from "./EditWorkspace";
import { JobStatusBar } from "./JobStatusBar";
import { RuntimeStatusPanel } from "./RuntimeStatusPanel";
import { SttWorkspace } from "./SttWorkspace";
import { TranslateWorkspace } from "./TranslateWorkspace";

interface WorkspaceDefinition {
  id: WorkspaceId;
  label: string;
  heading: string;
  summary: string;
  nextPhase: string;
}

const WORKSPACES: readonly WorkspaceDefinition[] = [
  {
    id: "edit",
    label: "동영상 편집",
    heading: "동영상 편집 작업 영역",
    summary:
      "원본 동영상 불러오기, 기본 재생·타임라인 탐색, 수동 단일 트랙 컷 편집 및 내보내기 독립 작업 공간입니다.",
    nextPhase: "Phase 2~3에서 미디어 로딩·타임라인·컷 편집 기능이 연결됩니다.",
  },
  {
    id: "stt",
    label: "STT 자막",
    heading: "STT 자동 자막 생성 작업 영역",
    summary:
      "동영상 오디오에서 Silero VAD와 whisper.cpp 기반으로 언어 자동 인식 자막을 생성하고 편집·내보내기하는 독립 작업 공간입니다.",
    nextPhase:
      "Phase 4~6에서 자막 편집기, 온디맨드 런타임, Whisper STT 파이프라인이 연결됩니다.",
  },
  {
    id: "translate",
    label: "자막 번역",
    heading: "로컬 LLM 자막 번역 작업 영역",
    summary:
      "외부 자막 파일 또는 STT 자막을 로컬 llama.cpp 모델로 문맥 유지 번역하고 내보내기하는 독립 작업 공간입니다.",
    nextPhase:
      "Phase 4, 5, 7에서 자막 입출력, 온디맨드 런타임, 로컬 LLM 번역 파이프라인이 연결됩니다.",
  },
];

function isWorkspaceId(value: string): value is WorkspaceId {
  return value === "edit" || value === "stt" || value === "translate";
}

export function WorkspaceShell() {
  const activeWorkspace = useAppStore((s) => s.activeWorkspace);
  const bootstrap = useAppStore((s) => s.bootstrap);
  const loading = useAppStore((s) => s.loading);
  const error = useAppStore((s) => s.error);
  const setActiveWorkspace = useAppStore((s) => s.setActiveWorkspace);
  const loadBootstrap = useAppStore((s) => s.loadBootstrap);
  const reloadConfig = useAppStore((s) => s.reloadConfig);
  const job = useJobStore((s) => s.job);
  const runMockJob = useJobStore((s) => s.runMockJob);

  useEffect(() => {
    void loadBootstrap();
  }, [loadBootstrap]);

  useEffect(() => {
    let active = true;
    let unlistenStt: (() => void) | undefined;
    let unlistenTranslate: (() => void) | undefined;

    void subscribeSttCompleted((result) => {
      if (active) {
        useSttStore.getState().handleSttCompleted(result);
      }
    }).then((fn) => {
      if (active) {
        unlistenStt = fn;
      } else {
        fn();
      }
    });

    void subscribeTranslateCompleted((result) => {
      if (active) {
        useTranslateStore.getState().handleTranslateCompleted(result);
      }
    }).then((fn) => {
      if (active) {
        unlistenTranslate = fn;
      } else {
        fn();
      }
    });

    return () => {
      active = false;
      unlistenStt?.();
      unlistenTranslate?.();
    };
  }, []);

  const handleTabChange = (value: string) => {
    if (isWorkspaceId(value)) {
      setActiveWorkspace(value);
    }
  };

  return (
    <Tabs.Root
      value={activeWorkspace}
      onValueChange={handleTabChange}
      className="flex min-h-screen flex-col bg-zinc-950 text-zinc-100"
    >
      <header className="flex flex-wrap items-center justify-between gap-4 border-b border-zinc-800 bg-zinc-900/80 px-6 py-3">
        <div className="flex items-center gap-3">
          <h1 className="text-base font-semibold tracking-tight text-zinc-50">
            videotool
          </h1>
          <span className="rounded border border-zinc-700 bg-zinc-800 px-2 py-0.5 text-xs font-mono text-zinc-300">
            {bootstrap?.appVersion ?? "v0.7.0"}
          </span>
        </div>

        <Tabs.List
          aria-label="작업 영역 전환"
          className="flex flex-nowrap items-center gap-1"
        >
          {WORKSPACES.map((workspace) => (
            <Tabs.Trigger
              key={workspace.id}
              value={workspace.id}
              className="workspace-tab rounded-t px-4 py-2 text-sm font-medium text-zinc-400 transition-colors hover:text-zinc-100 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 data-[state=active]:text-blue-400"
            >
              {workspace.label}
            </Tabs.Trigger>
          ))}
        </Tabs.List>
      </header>

      <main className="mx-auto flex w-full max-w-6xl flex-1 flex-col gap-6 p-6">
        {error && (
          <div
            role="alert"
            className="rounded-lg border border-red-800 bg-red-950/60 px-4 py-3 text-sm text-red-200"
          >
            {error}
          </div>
        )}

        {bootstrap?.configRecovered && (
          <div
            role="status"
            aria-live="polite"
            className="rounded-lg border border-amber-700/80 bg-amber-950/40 px-4 py-3 text-sm text-amber-200"
          >
            <p className="font-medium">
              내장 설정 파일(`config.toml`)의 오류 항목이 기본값으로 자동 복구되었습니다.
            </p>
            <ul className="mt-2 list-disc space-y-1 pl-5 text-xs text-amber-100/90">
              {bootstrap.configRecoveryNotes.map((note) => (
                <li key={note}>{note}</li>
              ))}
            </ul>
          </div>
        )}

        {WORKSPACES.map((workspace) => (
          <Tabs.Content
            key={workspace.id}
            value={workspace.id}
            className="focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
          >
            {workspace.id === "edit" ? (
              <EditWorkspace />
            ) : workspace.id === "stt" ? (
              <SttWorkspace />
            ) : (
              <TranslateWorkspace />
            )}
          </Tabs.Content>
        ))}

        <section
          aria-labelledby="runtime-foundation-heading"
          className="rounded-xl border border-zinc-800 bg-zinc-900/40 p-6"
        >
          <div className="flex flex-wrap items-center justify-between gap-3">
            <h2
              id="runtime-foundation-heading"
              className="text-sm font-semibold text-zinc-200"
            >
              로컬 환경 및 내장 설정 상태
            </h2>
            <div className="flex items-center gap-2">
              {/* shortcut: Phase 1 비동기 작업 실행기 수동 검증용 트리거. Phase 2~7 실제 작업 연결 후 제거 */}
              <button
                type="button"
                onClick={() => void runMockJob({ withSubprocess: true })}
                disabled={!bootstrap || job?.status === "running"}
                className="rounded-md border border-blue-700/80 bg-blue-950/60 px-3 py-1.5 text-xs font-medium text-blue-100 hover:bg-blue-900/70 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50"
              >
                모의 작업 실행
              </button>
              <button
                type="button"
                onClick={() => void reloadConfig()}
                disabled={loading || !bootstrap}
                className="rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1.5 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50"
              >
                설정 다시 불러오기
              </button>
            </div>
          </div>

          {bootstrap ? (
            <dl className="mt-4 grid gap-3 text-xs sm:grid-cols-2">
              <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
                <dt className="text-zinc-400">앱 데이터 경로</dt>
                <dd className="mt-1 break-all font-mono text-zinc-200">
                  {bootstrap.dataDir}
                </dd>
              </div>
              <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
                <dt className="text-zinc-400">
                  SQLite DB (스키마 v{bootstrap.dbSchemaVersion})
                </dt>
                <dd className="mt-1 break-all font-mono text-zinc-200">
                  {bootstrap.dbPath}
                </dd>
              </div>
              <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
                <dt className="text-zinc-400">내장 설정 파일 (`config.toml`)</dt>
                <dd className="mt-1 break-all font-mono text-zinc-200">
                  {bootstrap.configPath}
                </dd>
              </div>
              <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
                <dt className="text-zinc-400">적용된 설정 요약</dt>
                <dd className="mt-1 font-mono text-zinc-200">
                  VAD threshold={bootstrap.config.vad.threshold}, min_speech_ms=
                  {bootstrap.config.vad.minSpeechMs}, min_silence_ms=
                  {bootstrap.config.vad.minSilenceMs}, pad=
                  {bootstrap.config.vad.speechPadMs}ms, max=
                  {bootstrap.config.vad.maxSpeechS}s / Whisper threads=
                  {bootstrap.config.whisper.threads}, beam=
                  {bootstrap.config.whisper.beamSize}, best_of=
                  {bootstrap.config.whisper.bestOf}, tp=
                  {bootstrap.config.whisper.temperature}, nth=
                  {bootstrap.config.whisper.noSpeechThreshold}, et=
                  {bootstrap.config.whisper.entropyThreshold}
                </dd>
              </div>
            </dl>
          ) : (
            <p className="mt-3 text-xs text-zinc-400">
              {loading
                ? "로컬 환경을 초기화하는 중입니다..."
                : "데스크톱 앱(Tauri) 환경에서 실행 시 로컬 데이터 경로, SQLite DB 및 내장 설정 상태가 표시됩니다."}
            </p>
          )}
        </section>

        <RuntimeStatusPanel />
      </main>
      <JobStatusBar />
    </Tabs.Root>
  );
}
