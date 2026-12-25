export type JobStatus = "running" | "completed" | "failed" | "cancelled";

export type JobKind = "general" | "ai_inference";

export interface JobSnapshot {
  jobId: string;
  name: string;
  kind: JobKind;
  status: JobStatus;
  progress: number;
  stage: string;
  message?: string;
  /** 다운로드 중이면 일시정지 여부, 다운로드 중이 아니면 없음 */
  downloadPaused?: boolean;
}
