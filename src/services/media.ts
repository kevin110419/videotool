import { Channel, convertFileSrc } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import { invokeIpc, isTauriRuntime } from "./ipc";
import type { JobSnapshot } from "../types/jobs";
import type {
  CompatibilityReport,
  EnsureFfmpegResult,
  ExportCompletedEvent,
  ExportCutClip,
  ExportMode,
  ExportRequest,
  FfmpegStatus,
  LoadMediaResult,
  MediaMetadata,
  TimelineStrip,
} from "../types/media";

export const MEDIA_PROTOCOL_NAME = "media";
export const MEDIA_UPDATED_EVENT = "media://updated";
export const FFMPEG_READY_EVENT = "media://ffmpeg-ready";
export const EXPORT_COMPLETED_EVENT = "media://export-completed";

export const VIDEO_FILE_EXTENSIONS = [
  "mp4",
  "mkv",
  "mov",
  "webm",
  "ts",
  "m2ts",
  "mts",
  "avi",
  "flv",
  "wmv",
  "ogv",
  "m4v",
];

export async function pickMediaFiles(): Promise<string[]> {
  if (!isTauriRuntime()) {
    return [];
  }

  const selected = await open({
    title: "동영상 파일 불러오기",
    multiple: true,
    directory: false,
    filters: [
      {
        name: "동영상 파일",
        extensions: VIDEO_FILE_EXTENSIONS,
      },
    ],
  });

  if (!selected) {
    return [];
  }
  return Array.isArray(selected) ? selected : [selected];
}

export async function pickExportDirectory(): Promise<string | null> {
  if (!isTauriRuntime()) {
    return null;
  }

  const selected = await open({
    title: "저장 폴더 선택",
    multiple: false,
    directory: true,
  });

  if (!selected) {
    return null;
  }
  return Array.isArray(selected) ? (selected[0] ?? null) : selected;
}

export function checkFfmpegStatus(): Promise<FfmpegStatus> {
  return invokeIpc<FfmpegStatus>("check_ffmpeg_status");
}

export function ensureFfmpegRuntime(
  onProgress: (snapshot: JobSnapshot) => void,
): Promise<EnsureFfmpegResult> {
  const onEvent = new Channel<JobSnapshot>();
  onEvent.onmessage = onProgress;

  return invokeIpc<EnsureFfmpegResult>("ensure_ffmpeg_runtime", {
    onEvent,
  });
}

export function loadMediaFiles(paths: string[]): Promise<LoadMediaResult> {
  return invokeIpc<LoadMediaResult>("load_media_files", { paths });
}

export function listMediaItems(): Promise<MediaMetadata[]> {
  return invokeIpc<MediaMetadata[]>("list_media_items");
}

export function removeMediaItem(mediaId: string): Promise<boolean> {
  return invokeIpc<boolean>("remove_media_item", { mediaId });
}

export function probeMediaKeyframes(mediaId: string): Promise<MediaMetadata> {
  return invokeIpc<MediaMetadata>("probe_media_keyframes", { mediaId });
}

export function loadTimelineStrip(mediaId: string): Promise<TimelineStrip> {
  return invokeIpc<TimelineStrip>("load_timeline_strip", { mediaId });
}

export function prepareMediaProxy(
  mediaId: string,
  onProgress: (snapshot: JobSnapshot) => void,
  options?: { forceTranscode?: boolean },
): Promise<JobSnapshot> {
  const onEvent = new Channel<JobSnapshot>();
  onEvent.onmessage = onProgress;

  return invokeIpc<JobSnapshot>("prepare_media_proxy", {
    mediaId,
    forceTranscode: options?.forceTranscode ?? false,
    onEvent,
  });
}

export function checkExportCompatibility(
  clips: ExportCutClip[],
  mode: ExportMode,
): Promise<CompatibilityReport> {
  return invokeIpc<CompatibilityReport>("check_export_compatibility", {
    clips,
    mode,
  });
}

export function startExportJob(
  request: ExportRequest,
  onProgress: (snapshot: JobSnapshot) => void,
): Promise<JobSnapshot> {
  const onEvent = new Channel<JobSnapshot>();
  onEvent.onmessage = onProgress;

  return invokeIpc<JobSnapshot>("start_export_job", {
    request: {
      ...request,
      allowReencode: request.allowReencode ?? false,
    },
    onEvent,
  });
}

export function buildMediaStreamUrl(streamKey: string): string {
  if (!streamKey || !isTauriRuntime()) {
    return "";
  }
  return convertFileSrc(streamKey, MEDIA_PROTOCOL_NAME);
}

export async function subscribeMediaUpdated(
  listener: (metadata: MediaMetadata) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }

  return listen<MediaMetadata>(MEDIA_UPDATED_EVENT, (event) => {
    listener(event.payload);
  });
}

export async function subscribeFfmpegReady(
  listener: (status: FfmpegStatus) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }

  return listen<FfmpegStatus>(FFMPEG_READY_EVENT, (event) => {
    listener(event.payload);
  });
}

export async function subscribeExportCompleted(
  listener: (event: ExportCompletedEvent) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }

  return listen<ExportCompletedEvent>(EXPORT_COMPLETED_EVENT, (event) => {
    listener(event.payload);
  });
}

export async function subscribeWindowFileDrop(handlers: {
  onHover: (active: boolean) => void;
  onDrop: (paths: string[]) => void;
}): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }

  try {
    return await getCurrentWebview().onDragDropEvent((event) => {
      if (event.payload.type === "enter" || event.payload.type === "over") {
        handlers.onHover(true);
      } else if (event.payload.type === "drop") {
        handlers.onHover(false);
        if (event.payload.paths.length > 0) {
          handlers.onDrop(event.payload.paths);
        }
      } else {
        handlers.onHover(false);
      }
    });
  } catch {
    return () => {};
  }
}
