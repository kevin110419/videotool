import { open, save } from "@tauri-apps/plugin-dialog";
import { invokeIpc, isTauriRuntime } from "./ipc";
import type {
  SubtitleContent,
  SubtitleDocument,
  SubtitleExportResult,
  SubtitleSegment,
} from "../types/subtitle";
import { splitFileNameExtension } from "../utils/timecode";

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
  activeMediaFileName: string | null,
  content: SubtitleContent,
  translationLanguage: string | null,
): string {
  const fileName = sourcePath ? extractFileName(sourcePath) : activeMediaFileName;
  if (!fileName) {
    return "subtitles.srt";
  }
  // 언어를 기록하지 않은 이전 버전의 번역문은 항상 한국어이다.
  const language = `_${translationLanguage ?? "ko"}`;
  const suffix = {
    original: isSubtitleFilePath(fileName) ? "_edited" : "",
    translation: language,
    both: `${language}_dual`,
  }[content];
  return `${splitFileNameExtension(fileName).stem}${suffix}.srt`;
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
    title: "자막 파일 저장 (SRT)",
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
  utf8Bom: boolean,
): Promise<SubtitleExportResult> {
  return invokeIpc<SubtitleExportResult>("export_subtitle_file", {
    path,
    segments,
    utf8Bom,
  });
}
