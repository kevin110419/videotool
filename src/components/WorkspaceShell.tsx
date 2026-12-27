import * as Tabs from "@radix-ui/react-tabs";
import { useEffect, useState } from "react";
import { subscribeMediaUpdated } from "../services/media";
import { subscribeCloseRequested } from "../services/project";
import { subscribeSttCompleted } from "../services/stt";
import { subscribeTranslateCompleted } from "../services/translate";
import { useAppStore, type TabId } from "../stores/appStore";
import { useMediaStore } from "../stores/mediaStore";
import { useProjectStore } from "../stores/projectStore";
import { useSttStore } from "../stores/sttStore";
import { useTranslateStore } from "../stores/translateStore";
import { useUpdateStore } from "../stores/updateStore";
import { EditWorkspace } from "./EditWorkspace";
import { Icon } from "./Icon";
import { JobStatusBar } from "./JobStatusBar";
import { ProjectDialogs, ProjectNoticeBanner } from "./ProjectDialogs";
import { ProjectMenu } from "./ProjectMenu";
import { RuntimeFallbackNotice } from "./RuntimeStatusPanel";
import { SettingsWorkspace } from "./SettingsWorkspace";
import { SttWorkspace } from "./SttWorkspace";
import { TranslateWorkspace } from "./TranslateWorkspace";
import { UpdateNotice } from "./UpdatePanel";

const TABS: readonly {
  id: TabId;
  label: string;
  iconPath: string;
  Content: () => React.JSX.Element;
}[] = [
  {
    id: "edit",
    label: "동영상 편집",
    iconPath:
      "M9 6a3 3 0 1 1-6 0 3 3 0 0 1 6 0M9 18a3 3 0 1 1-6 0 3 3 0 0 1 6 0M20 4 8.1 15.9M14.5 14.5 20 20M8.1 8.1 12 12",
    Content: EditWorkspace,
  },
  {
    id: "stt",
    label: "STT 자막",
    iconPath:
      "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3M19 10v2a7 7 0 0 1-14 0v-2M12 19v3",
    Content: SttWorkspace,
  },
  {
    id: "translate",
    label: "자막 번역",
    iconPath:
      "M4 5h9M8.5 3v2M11 5c0 4-3 7-7 8M6 8c1 3 3 4.5 6 5M12 21l4.5-10L21 21M13.5 18h6",
    Content: TranslateWorkspace,
  },
  {
    id: "settings",
    label: "설정",
    iconPath:
      "M4 6h10M18 6h2M4 12h2M10 12h10M4 18h8M16 18h4M18 6a2 2 0 1 1-4 0 2 2 0 0 1 4 0M10 12a2 2 0 1 1-4 0 2 2 0 0 1 4 0M16 18a2 2 0 1 1-4 0 2 2 0 0 1 4 0",
    Content: SettingsWorkspace,
  },
];

/** PRESET-07 확정 값 */
const AUTOSAVE_INTERVAL_MS = 60_000;

export function WorkspaceShell() {
  const activeWorkspace = useAppStore((s) => s.activeWorkspace);
  const bootstrap = useAppStore((s) => s.bootstrap);
  const error = useAppStore((s) => s.error);
  const setActiveWorkspace = useAppStore((s) => s.setActiveWorkspace);
  const loadBootstrap = useAppStore((s) => s.loadBootstrap);
  const [sidebarOpen, setSidebarOpen] = useState(true);

  useEffect(() => {
    void loadBootstrap().then(() => {
      const general = useAppStore.getState().bootstrap?.config.general;
      if (general?.checkUpdatesOnStartup) {
        void useUpdateStore.getState().check(true);
      }
    });
  }, [loadBootstrap]);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;

    void useProjectStore.getState().loadRecoverable();
    const timer = window.setInterval(
      () => void useProjectStore.getState().autosave(),
      AUTOSAVE_INTERVAL_MS,
    );
    void subscribeCloseRequested(async (event) => {
      if (!(await useProjectStore.getState().prepareClose())) {
        event.preventDefault();
      }
    }).then((fn) => {
      if (active) {
        unlisten = fn;
      } else {
        fn();
      }
    });

    return () => {
      active = false;
      window.clearInterval(timer);
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    let active = true;
    let unlistenMedia: (() => void) | undefined;
    let unlistenStt: (() => void) | undefined;
    let unlistenTranslate: (() => void) | undefined;

    void subscribeMediaUpdated((metadata) => {
      if (active) {
        useMediaStore.getState().applyMediaUpdate(metadata);
      }
    }).then((fn) => {
      if (active) {
        unlistenMedia = fn;
      } else {
        fn();
      }
    });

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
      unlistenMedia?.();
      unlistenStt?.();
      unlistenTranslate?.();
    };
  }, []);

  return (
    <Tabs.Root
      value={activeWorkspace}
      onValueChange={(value) => setActiveWorkspace(value as TabId)}
      orientation="vertical"
      className="flex h-dvh bg-zinc-950 text-zinc-100"
    >
      <header
        className={`flex shrink-0 flex-col gap-3 border-r border-zinc-800 bg-zinc-900/80 p-2 ${
          sidebarOpen ? "w-48" : "w-14"
        }`}
      >
        <div className="flex items-center gap-2">
          <button
            type="button"
            aria-label={sidebarOpen ? "메뉴 접기" : "메뉴 펼치기"}
            aria-expanded={sidebarOpen}
            aria-controls="workspace-menu"
            onClick={() => setSidebarOpen(!sidebarOpen)}
            className="rounded-md p-2.5 text-zinc-300 hover:bg-zinc-800 focus-visible:outline-2 focus-visible:outline-blue-400"
          >
            <Icon path="M4 6h16M4 12h16M4 18h16" />
          </button>
          <div
            className={
              sidebarOpen ? "flex min-w-0 items-center gap-2" : "sr-only"
            }
          >
            <h1 className="text-base font-semibold tracking-tight text-zinc-50">
              videotool
            </h1>
            {bootstrap && (
              <span className="rounded border border-zinc-700 bg-zinc-800 px-1.5 py-0.5 text-[11px] font-mono text-zinc-300">
                {bootstrap.appVersion}
              </span>
            )}
          </div>
        </div>

        <Tabs.List
          id="workspace-menu"
          aria-label="작업 영역 전환"
          className="flex flex-col gap-1"
        >
          {TABS.map((tab) => (
            <Tabs.Trigger
              key={tab.id}
              value={tab.id}
              title={sidebarOpen ? undefined : tab.label}
              className="workspace-tab flex items-center gap-3 rounded-md p-2.5 text-sm font-medium text-zinc-400 transition-colors hover:bg-zinc-800/60 hover:text-zinc-100 focus-visible:outline-2 focus-visible:outline-blue-400 data-[state=active]:bg-zinc-800 data-[state=active]:text-blue-400"
            >
              <Icon path={tab.iconPath} />
              <span className={sidebarOpen ? undefined : "sr-only"}>
                {tab.label}
              </span>
            </Tabs.Trigger>
          ))}
        </Tabs.List>
        <ProjectMenu expanded={sidebarOpen} />
      </header>

      <div className="flex min-w-0 flex-1 flex-col">
        <main className="mx-auto flex min-h-0 w-full max-w-6xl flex-1 flex-col gap-4 overflow-y-auto p-4">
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

          <ProjectNoticeBanner />
          <RuntimeFallbackNotice />
          <UpdateNotice />

          {TABS.map(({ id, Content }) => (
            <Tabs.Content
              key={id}
              value={id}
              className="flex flex-1 flex-col focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-400"
            >
              <Content />
            </Tabs.Content>
          ))}
        </main>
        <JobStatusBar />
      </div>
      <ProjectDialogs />
    </Tabs.Root>
  );
}
