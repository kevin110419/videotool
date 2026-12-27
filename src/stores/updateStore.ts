import { create } from "zustand";
import { isTauriRuntime } from "../services/ipc";
import {
  checkAppUpdate,
  installAppUpdate,
  startUpdateDownload,
} from "../services/update";
import type { UpdateInfo } from "../types/update";
import { useJobStore } from "./jobStore";
import { useProjectStore } from "./projectStore";

export interface UpdateStoreState {
  status:
    | "idle"
    | "checking"
    | "latest"
    | "available"
    | "downloaded"
    | "installing";
  update: UpdateInfo | null;
  error: string | null;
  noticeClosed: boolean;
  /** 앱 시작 시의 확인은 실패해도 알리지 않는다. */
  check: (onStartup?: boolean) => Promise<void>;
  download: () => Promise<void>;
  /** 저장하지 않은 변경이 있으면 먼저 확인받는다. */
  install: () => Promise<void>;
  closeNotice: () => void;
}

export const useUpdateStore = create<UpdateStoreState>()((set) => {
  const errorText = (err: unknown) =>
    err instanceof Error ? err.message : "업데이트를 처리하지 못했습니다.";

  const runInstall = async () => {
    set({ status: "installing", error: null });
    try {
      await installAppUpdate();
    } catch (err) {
      set({ status: "downloaded", error: errorText(err) });
    }
  };

  return {
    status: "idle",
    update: null,
    error: null,
    noticeClosed: false,

    check: async (onStartup = false) => {
      if (!isTauriRuntime()) {
        return;
      }
      set({ status: "checking", update: null, error: null });
      try {
        const update = await checkAppUpdate();
        set({ status: update ? "available" : "latest", update });
      } catch (err) {
        set({ status: "idle", error: onStartup ? null : errorText(err) });
      }
    },

    download: async () => {
      set({ error: null });
      const { applySnapshot } = useJobStore.getState();
      try {
        applySnapshot(
          await startUpdateDownload((snapshot) => {
            applySnapshot(snapshot);
            if (snapshot.status === "completed") {
              set({ status: "downloaded" });
            }
          }),
        );
      } catch (err) {
        set({ error: errorText(err) });
      }
    },

    install: async () => {
      if (await useProjectStore.getState().prepareClose(runInstall)) {
        await runInstall();
      }
    },

    closeNotice: () => set({ noticeClosed: true }),
  };
});
