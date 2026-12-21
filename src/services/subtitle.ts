import { open, save } from "@tauri-apps/plugin-dialog";
import { invokeIpc, isTauriRuntime } from "./ipc";
import type {
  SubtitleDocument,
  SubtitleExportResult,
  SubtitleSegment,
} from "../types/subtitle";

export const SUBTITLE_FILE_EXTENSIONS = ["srt"];

export function isSubtitleFilePath(filePath: string): boolean {
  return filePath.trim().toLowerCase().endsWith(".srt");
}

export function extractFileName(filePath: string): string {
  const normalized = filePath.replace(/\\/g, "/");
  const idx = normalized.lastIndexOf("/");
  return idx >= 0 ? normalized.slice(idx + 1) : normalized;
}

export function suggestSubtitleExportFileName(
  sourcePath: string | null,
  activeMediaFileName?: string | null,
): string {
  if (sourcePath) {
    const fileName = extractFileName(sourcePath);
    const stem = fileName.replace(/\.srt$/i, "");
    if (stem) {
      return `${stem}_edited.srt`;
    }
  }
  if (activeMediaFileName) {
    const dotIdx = activeMediaFileName.lastIndexOf(".");
    const stem = dotIdx > 0 ? activeMediaFileName.slice(0, dotIdx) : activeMediaFileName;
    if (stem) {
      return `${stem}.srt`;
    }
  }
  return "subtitles.srt";
}

export async function pickSubtitleOpenFile(): Promise<string | null> {
  if (!isTauriRuntime()) {
    return null;
  }

  const selected = await open({
    title: "외부 자막 파일 불러오기 (SRT)",
    multiple: false,
    directory: false,
    filters: [
      {
        name: "SRT 자막 파일",
        extensions: SUBTITLE_FILE_EXTENSIONS,
      },
    ],
  });

  if (!selected) {
    return null;
  }
  return Array.isArray(selected) ? (selected[0] ?? null) : selected;
}

export async function pickSubtitleSaveFile(
  defaultPath?: string,
): Promise<string | null> {
  if (!isTauriRuntime()) {
    return null;
  }

  const selected = await save({
    title: "자막 파일 내보내기 (SRT · UTF-8)",
    defaultPath,
    filters: [
      {
        name: "SRT 자막 파일",
        extensions: SUBTITLE_FILE_EXTENSIONS,
      },
    ],
  });

  return selected ?? null;
}

export function importSubtitleFile(path: string): Promise<SubtitleDocument> {
  return invokeIpc<SubtitleDocument>("import_subtitle_file", { path });
}

export function exportSubtitleFile(
  path: string,
  segments: SubtitleSegment[],
): Promise<SubtitleExportResult> {
  return invokeIpc<SubtitleExportResult>("export_subtitle_file", {
    path,
    segments,
  });
}
