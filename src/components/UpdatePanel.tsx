import { useAppStore } from "../stores/appStore";
import { useJobStore } from "../stores/jobStore";
import { useUpdateStore } from "../stores/updateStore";

const RELEASE_PAGE_URL =
  "https://github.com/kevin110419/videotool/releases/latest";

const BUTTON_CLASS =
  "rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1.5 text-xs font-medium text-zinc-100 hover:bg-zinc-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50";
const PRIMARY_BUTTON_CLASS =
  "rounded-md border border-blue-600/80 bg-blue-950/75 px-3 py-1.5 text-xs font-medium text-blue-100 hover:bg-blue-900/80 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-50";

/** 설정 화면 밖에서 새 버전이 있음을 알린다. */
export function UpdateNotice() {
  const update = useUpdateStore((s) => s.update);
  const closed = useUpdateStore((s) => s.noticeClosed);
  const closeNotice = useUpdateStore((s) => s.closeNotice);
  const inSettings = useAppStore((s) => s.activeWorkspace === "settings");
  const setActiveWorkspace = useAppStore((s) => s.setActiveWorkspace);

  if (!update || closed || inSettings) {
    return null;
  }
  return (
    <div
      role="status"
      className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-blue-800/80 bg-blue-950/40 px-4 py-3 text-sm text-blue-100"
    >
      <p>새 버전({update.version})이 있습니다.</p>
      <div className="flex gap-2">
        <button
          type="button"
          onClick={() => setActiveWorkspace("settings")}
          className={PRIMARY_BUTTON_CLASS}
        >
          업데이트 보기
        </button>
        <button type="button" onClick={closeNotice} className={BUTTON_CLASS}>
          닫기
        </button>
      </div>
    </div>
  );
}

export function UpdatePanel() {
  const bootstrap = useAppStore((s) => s.bootstrap);
  const saving = useAppStore((s) => s.loading);
  const setUpdateCheckOnStartup = useAppStore((s) => s.setUpdateCheckOnStartup);
  const { status, update, error, check, download, install } = useUpdateStore();
  const jobRunning = useJobStore((s) => s.job?.status === "running");
  if (!bootstrap) {
    return null;
  }

  return (
    <section
      aria-labelledby="update-heading"
      className="space-y-4 rounded-xl border border-zinc-800 bg-zinc-900/40 p-6 text-xs"
    >
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2
            id="update-heading"
            className="text-sm font-semibold text-zinc-200"
          >
            앱 업데이트
          </h2>
          <p role="status" className="mt-1 text-zinc-400">
            현재 버전 {bootstrap.appVersion}
            {status === "checking" && " · 새 버전을 확인하는 중입니다..."}
            {status === "latest" && " · 최신 버전을 사용하고 있습니다."}
            {status === "installing" && " · 업데이트를 설치하는 중입니다..."}
            {update && ` · 새 버전 ${update.version}`}
          </p>
        </div>
        <button
          type="button"
          onClick={() => void check()}
          disabled={
            status === "checking" || status === "installing" || jobRunning
          }
          className={BUTTON_CLASS}
        >
          새 버전 확인
        </button>
      </div>

      <label className="flex items-center gap-2 text-zinc-200">
        <input
          type="checkbox"
          checked={bootstrap.config.general.checkUpdatesOnStartup}
          disabled={saving}
          onChange={(e) => void setUpdateCheckOnStartup(e.target.checked)}
        />
        앱을 시작할 때 새 버전 확인
      </label>

      {error && (
        <p
          role="alert"
          className="rounded border border-red-800 bg-red-950/60 px-3 py-2 text-red-200"
        >
          {error}
        </p>
      )}

      {update && (
        <div className="space-y-3 rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
          {update.notes && (
            <div className="max-h-64 overflow-y-auto whitespace-pre-wrap break-words text-zinc-300">
              {update.notes}
            </div>
          )}
          {!update.canInstall ? (
            <p className="text-zinc-200">
              이 설치 형식은 앱에서 업데이트할 수 없습니다. 아래 주소에서 최신
              패키지를 내려받아 설치해 주세요.
              <span className="mt-1 block select-all break-all font-mono text-blue-300">
                {RELEASE_PAGE_URL}
              </span>
            </p>
          ) : status === "available" ? (
            <button
              type="button"
              onClick={() => void download()}
              disabled={jobRunning}
              className={PRIMARY_BUTTON_CLASS}
            >
              업데이트 다운로드
            </button>
          ) : (
            <button
              type="button"
              onClick={() => void install()}
              disabled={status === "installing" || jobRunning}
              className={PRIMARY_BUTTON_CLASS}
            >
              설치하고 다시 시작
            </button>
          )}
        </div>
      )}
    </section>
  );
}
