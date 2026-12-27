export interface UpdateInfo {
  version: string;
  /** 릴리즈 노트 */
  notes: string | null;
  /** false면 앱에서 설치할 수 없어 내려받을 곳만 안내한다. */
  canInstall: boolean;
}
