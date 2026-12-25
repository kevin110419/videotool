import { useEffect } from "react";
import { create } from "zustand";
import { immer } from "zustand/middleware/immer";
import {
  deleteAsset,
  deletePartialDownloads,
  getAssetOverview,
  startAssetInstall,
} from "../services/assets";
import { isTauriRuntime } from "../services/ipc";
import type { AssetOverview } from "../types/runtime";
import { useJobStore } from "./jobStore";

export interface AssetStoreState {
  overview: AssetOverview | null;
  error: string | null;
  load: () => Promise<void>;
  install: (assetId: string) => Promise<void>;
  remove: (assetId: string) => Promise<void>;
  removePartialDownloads: () => Promise<void>;
}

export const useAssetStore = create<AssetStoreState>()(
  immer((set) => {
    const run = async (task: () => Promise<AssetOverview | void>) => {
      if (!isTauriRuntime()) {
        return;
      }
      set((state) => {
        state.error = null;
      });
      try {
        const overview = await task();
        if (overview) {
          set((state) => {
            state.overview = overview;
          });
        }
      } catch (err) {
        set((state) => {
          state.error =
            err instanceof Error
              ? err.message
              : "다운로드한 파일을 관리하지 못했습니다.";
        });
      }
    };

    return {
      overview: null,
      error: null,
      load: () => run(getAssetOverview),
      install: (assetId) =>
        run(async () => {
          const { applySnapshot } = useJobStore.getState();
          applySnapshot(await startAssetInstall(assetId, applySnapshot));
        }),
      remove: (assetId) => run(() => deleteAsset(assetId)),
      removePartialDownloads: () => run(deletePartialDownloads),
    };
  }),
);

/** 화면을 열 때와 작업이 끝날 때마다 설치 상태를 다시 읽는다. */
export function useAssetOverview() {
  const load = useAssetStore((s) => s.load);
  const isJobRunning = useJobStore((s) => s.job?.status === "running");

  useEffect(() => {
    if (!isJobRunning) {
      void load();
    }
  }, [isJobRunning, load]);
}
