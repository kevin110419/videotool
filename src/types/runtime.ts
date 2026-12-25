export type TargetOs = "windows" | "linux" | "other";
export type TargetArch = "x86_64" | "aarch64" | "other";
export type BackendKind = "cuda" | "vulkan" | "rocm" | "cpu";
export type GpuVendor = "nvidia" | "amd" | "intel" | "unknown";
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
  cudaDriverVersion?: number | null;
  cudaComputeCapability?: number | null;
  vulkanAvailable: boolean;
  rocmAvailable: boolean;
}

export interface CpuInfo {
  brand: string;
  physicalCores: number;
  logicalCores: number;
  simdFeatures: string[];
}

/** 백엔드가 인식하는 GPU. 같은 GPU도 백엔드마다 번호가 다를 수 있다. */
export interface BackendDevice {
  backend: BackendKind;
  name: string;
  index: number;
  integrated: boolean;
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
  devices: BackendDevice[];
}

export interface AssetStatus {
  id: string;
  component: RuntimeComponent;
  backend?: BackendKind;
  /** 카탈로그의 버전. 카탈로그에 없으면 설치된 버전이다. */
  version: string;
  downloadBytes: number;
  installed?: { version: string; diskBytes: number };
  updateAvailable: boolean;
}

export interface AssetOverview {
  assets: AssetStatus[];
  /** 이어받을 수 있도록 남겨 둔 파일의 크기 */
  partialBytes: number;
  freeBytes?: number;
  catalogError?: string;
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
  lastFallback?: FallbackEvent;
  manifestSource: string;
  selectedBackend?: BackendKind;
  selectedGpu?: string;
  /** 실행 파일이 없어 CPU로 실행되는 기능과 백엔드의 조합 */
  cpuOnly: { component: RuntimeComponent; backend: BackendKind }[];
}
