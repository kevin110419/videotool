export interface ProjectCut {
  file: string;
  startSec: number;
  endSec: number;
}

/** 원문과 번역문 중 하나 이상을 가진 자막 한 개 */
export interface ProjectSubtitle {
  startMs: number;
  endMs: number;
  original?: string;
  translation?: string;
}

export interface ProjectFile {
  /** 프로젝트 파일 형식 버전 */
  videotoolProject: number;
  media: string[];
  cuts: ProjectCut[];
  subtitles?: {
    sourcePath?: string;
    translationLanguage?: string;
    segments: ProjectSubtitle[];
  };
}

export interface LoadedProject {
  project: ProjectFile;
  projectPath: string | null;
  missingFiles: string[];
}

export interface RecoverableAutosave {
  id: string;
  projectPath: string | null;
  savedAtMs: number;
}
