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
}
