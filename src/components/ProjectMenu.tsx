import { useEffect } from "react";
import { extractFileName } from "../services/subtitle";
import { useHistoryStore } from "../stores/historyStore";
import { useProjectStore } from "../stores/projectStore";
import { Icon } from "./Icon";
import { isModalDialogOpen } from "./useModalDialog";

export function ProjectMenu({ expanded }: { expanded: boolean }) {
  const projectPath = useProjectStore((s) => s.projectPath);
  const busy = useProjectStore((s) => s.busy);
  const newProject = useProjectStore((s) => s.newProject);
  const openProject = useProjectStore((s) => s.openProject);
  const saveProject = useProjectStore((s) => s.saveProject);
  const canUndo = useHistoryStore((s) => s.past.length > 0);
  const canRedo = useHistoryStore((s) => s.future.length > 0);
  const undo = useHistoryStore((s) => s.undo);
  const redo = useHistoryStore((s) => s.redo);

  // 한글 입력 상태에서도 동작하도록 글자가 아닌 키 위치(code)로 판별한다.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (
        !(e.ctrlKey || e.metaKey) ||
        e.altKey ||
        e.isComposing ||
        isModalDialogOpen()
      ) {
        return;
      }
      if (e.code === "KeyS") {
        e.preventDefault();
        if (!e.repeat) {
          void saveProject(e.shiftKey);
        }
      } else if (e.code === "KeyO") {
        e.preventDefault();
        if (!e.repeat) {
          void openProject();
        }
      } else if (e.code === "KeyZ" || e.code === "KeyY") {
        // 한 줄 입력 칸의 내용은 확정 전 임시 값이므로 WebView의 실행 취소에 맡긴다.
        if ((e.target as HTMLElement | null)?.tagName === "INPUT") {
          return;
        }
        e.preventDefault();
        if (e.code === "KeyY" || e.shiftKey) {
          redo();
        } else {
          undo();
        }
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [openProject, redo, saveProject, undo]);

  const actions = [
    {
      label: "실행 취소",
      shortcut: "Ctrl+Z",
      iconPath: "M9 14 4 9l5-5M4 9h10a6 6 0 0 1 0 12h-3",
      disabled: !canUndo,
      run: undo,
    },
    {
      label: "다시 실행",
      shortcut: "Ctrl+Y",
      iconPath: "m15 14 5-5-5-5M20 9H10a6 6 0 0 0 0 12h3",
      disabled: !canRedo,
      run: redo,
    },
    {
      label: "새 프로젝트",
      iconPath: "M14 3H6v18h12V7zM14 3v4h4M12 11v6M9 14h6",
      disabled: busy,
      run: () => void newProject(),
    },
    {
      label: "프로젝트 열기",
      shortcut: "Ctrl+O",
      iconPath: "M3 19V5h6l2 3h10v11z",
      disabled: busy,
      run: () => void openProject(),
    },
    {
      label: "프로젝트 저장",
      shortcut: "Ctrl+S",
      iconPath: "M5 3h11l4 4v14H4V3zM8 3v5h7V3M8 21v-7h8v7",
      disabled: busy,
      run: () => void saveProject(),
    },
    {
      label: "다른 이름으로 저장",
      shortcut: "Ctrl+Shift+S",
      iconPath: "M12 3v12M7 10l5 5 5-5M4 20h16",
      disabled: busy,
      run: () => void saveProject(true),
    },
  ];

  return (
    <div
      role="group"
      aria-label="프로젝트"
      className="mt-auto flex flex-col gap-1 border-t border-zinc-800 pt-2"
    >
      <p
        title={projectPath ?? undefined}
        className={
          expanded ? "truncate px-2.5 py-1 text-xs text-zinc-400" : "sr-only"
        }
      >
        {projectPath ? extractFileName(projectPath) : "저장하지 않은 프로젝트"}
      </p>
      {actions.map(({ label, shortcut, iconPath, disabled, run }) => (
        <button
          key={label}
          type="button"
          disabled={disabled}
          onClick={run}
          title={shortcut ? `${label} (${shortcut})` : label}
          className="flex items-center gap-3 rounded-md px-2.5 py-1.5 text-sm text-zinc-300 hover:bg-zinc-800/60 hover:text-zinc-100 focus-visible:outline-2 focus-visible:outline-blue-400 disabled:cursor-not-allowed disabled:opacity-40"
        >
          <Icon path={iconPath} />
          <span className={expanded ? undefined : "sr-only"}>{label}</span>
        </button>
      ))}
    </div>
  );
}
