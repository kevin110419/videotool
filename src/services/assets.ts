import { Channel } from "@tauri-apps/api/core";
import type { AssetOverview } from "../types/runtime";
import type { JobSnapshot } from "../types/jobs";
import { invokeIpc } from "./ipc";

export function getAssetOverview(): Promise<AssetOverview> {
  return invokeIpc<AssetOverview>("get_asset_overview");
}

/** 자산을 설치하거나 카탈로그의 버전으로 교체한다. */
export function startAssetInstall(
  assetId: string,
  onProgress: (snapshot: JobSnapshot) => void,
): Promise<JobSnapshot> {
  const onEvent = new Channel<JobSnapshot>();
  onEvent.onmessage = onProgress;
  return invokeIpc<JobSnapshot>("start_asset_install", { onEvent, assetId });
}

export function deleteAsset(assetId: string): Promise<AssetOverview> {
  return invokeIpc<AssetOverview>("delete_asset", { assetId });
}

export function deletePartialDownloads(): Promise<AssetOverview> {
  return invokeIpc<AssetOverview>("delete_partial_downloads");
}
