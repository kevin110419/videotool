import { useAppStore } from "../stores/appStore";
import { RuntimeStatusPanel } from "./RuntimeStatusPanel";

export function SettingsWorkspace() {
  const bootstrap = useAppStore((s) => s.bootstrap);
  const loading = useAppStore((s) => s.loading);
  const reloadConfig = useAppStore((s) => s.reloadConfig);

  return (
    <div className="flex flex-col gap-4">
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
    </div>
  );
}
