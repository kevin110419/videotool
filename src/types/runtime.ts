import type { JobSnapshot } from "./jobs";

export type TargetOs = "windows" | "linux" | "other";
export type TargetArch = "x86_64" | "aarch64" | "other";
export type BackendKind = "cuda" | "vulkan" | "rocm" | "cpu";
export type GpuVendor = "nvidia" | "amd" | "intel" | "unknown";
export type AssetKind = "runtime" | "model";
export type RuntimeComponent =
  | "whisper"
  | "llama"
  | "ort"
  | "ffmpeg"
  | "whisper_model"
  | "llm_model"
  | "vision_model";

export type BackendFailureKind =
  | "init_failed"
  | "driver_incompatible"
  | "vram_oom"
  | "runtime_missing"
  | "process_crash";

export interface GpuAdapterInfo {
  name: string;
  vendor: GpuVendor;
  vendorId: number;
  vramBytes?: number;
  isSoftware: boolean;
}

export interface DriverCapabilities {
  cudaAvailable: boolean;
  vulkanAvailable: boolean;
  rocmAvailable: boolean;
}

export interface CpuInfo {
  brand: string;
  physicalCores: number;
  logicalCores: number;
  simdFeatures: string[];
}

export interface HardwareReport {
  os: TargetOs;
  arch: TargetArch;
  cpu: CpuInfo;
  totalMemoryBytes: number;
  gpus: GpuAdapterInfo[];
  drivers: DriverCapabilities;
  availableBackends: BackendKind[];
  recommendedBackend: BackendKind;
  selectionReason: string;
}

export interface InstalledAsset {
  assetId: string;
  kind: AssetKind;
  component: RuntimeComponent;
  backend?: BackendKind;
  version: string;
  sha256: string;
  sizeBytes: number;
  installDir: string;
  entrypointPath?: string;
  installedAt: string;
}

export interface FallbackEvent {
  fromBackend: BackendKind;
  toBackend: BackendKind;
  failureKind: BackendFailureKind;
  userMessage: string;
  technicalDetail: string;
}

export interface RuntimeStatusSnapshot {
  hardware: HardwareReport;
  activeBackend: BackendKind;
  installedAssets: InstalledAsset[];
  lastFallback?: FallbackEvent;
  manifestSource: string;
}

export interface PrepareAssetResponse {
  alreadyInstalled: boolean;
  installedAsset?: InstalledAsset;
  job?: JobSnapshot;
}

export interface BackendHealthReport {
  requestedBackend: BackendKind;
  activeBackend: BackendKind;
  fellBackToCpu: boolean;
  fallbackEvent?: FallbackEvent;
  statusMessage: string;
}
