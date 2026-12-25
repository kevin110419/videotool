use crate::runtime::devices::{probe_backend_devices, probe_cuda_versions, BackendDevice};
use serde::{Deserialize, Serialize};
use std::path::Path;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetOs {
    Windows,
    Linux,
    Other,
}

impl TargetOs {
    pub fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            Self::Other
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetArch {
    #[serde(rename = "x86_64")]
    X86_64,
    #[serde(rename = "aarch64")]
    Aarch64,
    Other,
}

impl TargetArch {
    pub fn current() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            Self::X86_64
        }
        #[cfg(target_arch = "aarch64")]
        {
            Self::Aarch64
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            Self::Other
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    Cuda,
    Vulkan,
    Rocm,
    Cpu,
}

impl BackendKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cuda => "cuda",
            Self::Vulkan => "vulkan",
            Self::Rocm => "rocm",
            Self::Cpu => "cpu",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Cuda => "CUDA (NVIDIA)",
            Self::Vulkan => "Vulkan (GPU)",
            Self::Rocm => "ROCm (AMD)",
            Self::Cpu => "CPU (Fallback)",
        }
    }

    pub fn is_gpu(&self) -> bool {
        !matches!(self, Self::Cpu)
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "cuda" => Some(Self::Cuda),
            "vulkan" => Some(Self::Vulkan),
            "rocm" | "hip" => Some(Self::Rocm),
            "cpu" => Some(Self::Cpu),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Unknown,
}

impl GpuVendor {
    pub fn from_pci_vendor_id(vendor_id: u32) -> Self {
        match vendor_id {
            0x10DE => Self::Nvidia,
            0x1002 | 0x1022 => Self::Amd,
            0x8086 => Self::Intel,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuAdapterInfo {
    pub name: String,
    pub vendor: GpuVendor,
    pub vendor_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_bytes: Option<u64>,
    pub is_software: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverCapabilities {
    pub cuda_available: bool,
    /// 드라이버가 지원하는 CUDA 버전 (13.5는 13050)
    pub cuda_driver_version: Option<u32>,
    /// 가장 높은 GPU의 compute capability (7.5는 75)
    pub cuda_compute_capability: Option<u32>,
    pub vulkan_available: bool,
    pub rocm_available: bool,
}

/// PRESET-08 확정: 배포하는 CUDA 13.5 실행 파일이 요구하는 드라이버와 GPU 세대(GTX 16 시리즈)
const CUDA_MIN_DRIVER_VERSION: u32 = 13_050;
pub const CUDA_MIN_COMPUTE_CAPABILITY: u32 = 75;

impl DriverCapabilities {
    fn supports_cuda_runtime(&self) -> bool {
        self.cuda_available
            && self.cuda_driver_version >= Some(CUDA_MIN_DRIVER_VERSION)
            && self.cuda_compute_capability >= Some(CUDA_MIN_COMPUTE_CAPABILITY)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuInfo {
    pub brand: String,
    pub physical_cores: usize,
    pub logical_cores: usize,
    pub simd_features: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareProbeData {
    pub os: TargetOs,
    pub arch: TargetArch,
    pub cpu: CpuInfo,
    pub total_memory_bytes: u64,
    pub gpus: Vec<GpuAdapterInfo>,
    pub drivers: DriverCapabilities,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareReport {
    pub os: TargetOs,
    pub arch: TargetArch,
    pub cpu: CpuInfo,
    pub total_memory_bytes: u64,
    pub gpus: Vec<GpuAdapterInfo>,
    pub drivers: DriverCapabilities,
    pub available_backends: Vec<BackendKind>,
    pub recommended_backend: BackendKind,
    pub selection_reason: String,
    pub devices: Vec<BackendDevice>,
}

/// 현재 시스템의 CPU, 메모리, GPU 어댑터 및 드라이버 가용성을 탐지하고 권장 백엔드를 판별한다.
pub fn detect_hardware() -> HardwareReport {
    let mut report = evaluate_hardware(collect_host_probe());
    report.devices = probe_backend_devices(&report.available_backends);
    report
}

/// 탐지된 원시 하드웨어 정보로부터 사용 가능 백엔드 목록과 권장 백엔드를 결정한다.
pub fn evaluate_hardware(probe: HardwareProbeData) -> HardwareReport {
    let hw_gpus: Vec<&GpuAdapterInfo> = probe.gpus.iter().filter(|gpu| !gpu.is_software).collect();
    let has_nvidia = hw_gpus.iter().any(|gpu| gpu.vendor == GpuVendor::Nvidia);
    let has_amd = hw_gpus.iter().any(|gpu| gpu.vendor == GpuVendor::Amd);
    let has_supported_gpu = hw_gpus.iter().any(|gpu| {
        matches!(
            gpu.vendor,
            GpuVendor::Nvidia | GpuVendor::Amd | GpuVendor::Intel
        )
    });

    let mut available_backends = Vec::new();
    let mut selection_reason: Option<String> = None;

    match probe.os {
        TargetOs::Windows => {
            if has_nvidia && probe.drivers.supports_cuda_runtime() {
                available_backends.push(BackendKind::Cuda);
                selection_reason.get_or_insert_with(|| {
                    "NVIDIA GPU와 CUDA 13.5 이상을 지원하는 드라이버(nvcuda.dll)가 감지되어 CUDA 백엔드를 권장합니다."
                        .to_string()
                });
            }
            if has_supported_gpu && probe.drivers.vulkan_available {
                available_backends.push(BackendKind::Vulkan);
                selection_reason.get_or_insert_with(|| {
                    "지원 GPU와 Vulkan 런타임(vulkan-1.dll)이 감지되어 Vulkan 백엔드를 권장합니다."
                        .to_string()
                });
            }
            if has_amd && probe.drivers.rocm_available {
                available_backends.push(BackendKind::Rocm);
                selection_reason.get_or_insert_with(|| {
                    "AMD GPU와 HIP/ROCm 런타임(amdhip64.dll)이 감지되어 ROCm 백엔드를 권장합니다."
                        .to_string()
                });
            }
        }
        TargetOs::Linux => {
            if has_nvidia && probe.drivers.supports_cuda_runtime() {
                available_backends.push(BackendKind::Cuda);
                selection_reason.get_or_insert_with(|| {
                    "NVIDIA GPU와 CUDA 13.5 이상을 지원하는 드라이버(libcuda.so)가 감지되어 CUDA 백엔드를 권장합니다."
                        .to_string()
                });
            }
            if has_supported_gpu && probe.drivers.vulkan_available {
                available_backends.push(BackendKind::Vulkan);
                selection_reason.get_or_insert_with(|| {
                    "지원 GPU와 Vulkan 런타임(libvulkan.so.1)이 감지되어 Vulkan 백엔드를 권장합니다."
                        .to_string()
                });
            }
            if has_amd && probe.drivers.rocm_available {
                available_backends.push(BackendKind::Rocm);
                selection_reason.get_or_insert_with(|| {
                    "AMD GPU와 ROCm(/dev/kfd, libamdhip64.so)이 감지되어 ROCm 백엔드를 권장합니다."
                        .to_string()
                });
            }
        }
        TargetOs::Other => {}
    }

    available_backends.push(BackendKind::Cpu);
    let recommended_backend = available_backends[0];
    let mut selection_reason = selection_reason.unwrap_or_else(|| {
        if hw_gpus.is_empty() {
            "지원 가능한 하드웨어 GPU가 감지되지 않아 CPU 백엔드를 사용합니다.".to_string()
        } else if !has_supported_gpu {
            "미지원 GPU 벤더 환경이므로 안전한 실행을 위해 CPU 백엔드를 사용합니다.".to_string()
        } else {
            "호환 GPU 드라이버(CUDA/Vulkan/ROCm)가 확인되지 않아 CPU 백엔드를 사용합니다."
                .to_string()
        }
    });

    if has_nvidia && probe.drivers.cuda_available && !probe.drivers.supports_cuda_runtime() {
        selection_reason.push_str(
            " CUDA는 CUDA 13.5를 지원하는 드라이버와 GTX 16 시리즈 이상의 GPU에서만 사용할 수 있습니다.",
        );
    }

    HardwareReport {
        os: probe.os,
        arch: probe.arch,
        cpu: probe.cpu,
        total_memory_bytes: probe.total_memory_bytes,
        gpus: probe.gpus,
        drivers: probe.drivers,
        available_backends,
        recommended_backend,
        selection_reason,
        devices: Vec::new(),
    }
}

fn collect_host_probe() -> HardwareProbeData {
    let mut sys = System::new_with_specifics(
        RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing())
            .with_memory(MemoryRefreshKind::nothing().with_ram()),
    );
    sys.refresh_memory();

    let logical_cores = sys.cpus().len().max(1);
    let physical_cores = sys.physical_core_count().unwrap_or(logical_cores);
    let brand = sys
        .cpus()
        .first()
        .map(|cpu| cpu.brand().trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Unknown CPU".to_string());

    let cpu = CpuInfo {
        brand,
        physical_cores,
        logical_cores,
        simd_features: detect_simd_features(),
    };

    HardwareProbeData {
        os: TargetOs::current(),
        arch: TargetArch::current(),
        cpu,
        total_memory_bytes: sys.total_memory(),
        gpus: probe_host_gpus(),
        drivers: probe_host_drivers(),
    }
}

fn detect_simd_features() -> Vec<String> {
    let mut features = Vec::new();
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            features.push("AVX2".to_string());
        }
        if std::arch::is_x86_feature_detected!("avx512f") {
            features.push("AVX-512".to_string());
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        features.push("NEON".to_string());
    }
    features
}

fn probe_any_dynamic_library(candidates: &[&str]) -> bool {
    candidates.iter().any(|name| unsafe { libloading::Library::new(name) }.is_ok())
}

#[cfg(target_os = "windows")]
fn probe_host_gpus() -> Vec<GpuAdapterInfo> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
    };

    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };

    let mut adapters = Vec::new();
    let mut index = 0u32;

    while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
        index += 1;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };

        let raw_len = desc
            .Description
            .iter()
            .position(|&ch| ch == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..raw_len])
            .trim()
            .to_string();
        let vendor_id = desc.VendorId;
        let is_software = (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0;
        let vram = desc.DedicatedVideoMemory as u64;

        adapters.push(GpuAdapterInfo {
            name: if name.is_empty() {
                format!("GPU 0x{vendor_id:04X}")
            } else {
                name
            },
            vendor: GpuVendor::from_pci_vendor_id(vendor_id),
            vendor_id,
            vram_bytes: if vram > 0 { Some(vram) } else { None },
            is_software,
        });
    }

    adapters
}

#[cfg(target_os = "windows")]
fn probe_host_drivers() -> DriverCapabilities {
    let cuda = probe_cuda_versions();
    DriverCapabilities {
        cuda_available: probe_any_dynamic_library(&["nvcuda.dll"]),
        cuda_driver_version: cuda.map(|(driver, _)| driver),
        cuda_compute_capability: cuda.map(|(_, capability)| capability),
        vulkan_available: probe_any_dynamic_library(&["vulkan-1.dll"]),
        rocm_available: probe_any_dynamic_library(&["amdhip64.dll", "amdhip64_6.dll"]),
    }
}

#[cfg(target_os = "linux")]
fn probe_host_gpus() -> Vec<GpuAdapterInfo> {
    parse_linux_drm_devices(Path::new("/sys/class/drm"))
}

#[cfg(target_os = "linux")]
fn probe_host_drivers() -> DriverCapabilities {
    let kfd_exists = Path::new("/dev/kfd").exists();
    let cuda = probe_cuda_versions();
    DriverCapabilities {
        cuda_available: probe_any_dynamic_library(&["libcuda.so.1", "libcuda.so"]),
        cuda_driver_version: cuda.map(|(driver, _)| driver),
        cuda_compute_capability: cuda.map(|(_, capability)| capability),
        vulkan_available: probe_any_dynamic_library(&["libvulkan.so.1", "libvulkan.so"]),
        rocm_available: kfd_exists
            && probe_any_dynamic_library(&["libamdhip64.so", "libamdhip64.so.6"]),
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn probe_host_gpus() -> Vec<GpuAdapterInfo> {
    Vec::new()
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn probe_host_drivers() -> DriverCapabilities {
    DriverCapabilities::default()
}

/// Linux `/sys/class/drm` 디렉터리 구조에서 GPU PCI 벤더/장치/VRAM 정보를 파싱한다.
pub fn parse_linux_drm_devices(drm_root: &Path) -> Vec<GpuAdapterInfo> {
    let Ok(entries) = std::fs::read_dir(drm_root) else {
        return Vec::new();
    };

    let mut card_names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            name.starts_with("card")
                && name.len() > 4
                && name[4..].chars().all(|c| c.is_ascii_digit())
        })
        .collect();
    card_names.sort();

    let mut adapters = Vec::new();
    for card in card_names {
        let device_dir = drm_root.join(&card).join("device");
        let Some(vendor_raw) = read_trimmed(&device_dir.join("vendor")) else {
            continue;
        };
        let Some(vendor_id) = parse_hex_u32(&vendor_raw) else {
            continue;
        };
        let device_hex = read_trimmed(&device_dir.join("device")).unwrap_or_default();
        let vram_bytes = read_trimmed(&device_dir.join("mem_info_vram_total"))
            .and_then(|val| val.parse::<u64>().ok())
            .filter(|&bytes| bytes > 0);
        let vendor = GpuVendor::from_pci_vendor_id(vendor_id);

        let vendor_label = match vendor {
            GpuVendor::Nvidia => "NVIDIA",
            GpuVendor::Amd => "AMD",
            GpuVendor::Intel => "Intel",
            GpuVendor::Unknown => "Unknown",
        };
        let name = if device_hex.is_empty() {
            format!("{vendor_label} GPU ({card})")
        } else {
            format!("{vendor_label} GPU {device_hex} ({card})")
        };

        adapters.push(GpuAdapterInfo {
            name,
            vendor,
            vendor_id,
            vram_bytes,
            is_software: false,
        });
    }

    adapters
}

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_hex_u32(raw: &str) -> Option<u32> {
    let stripped = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))
        .unwrap_or(raw.trim());
    u32::from_str_radix(stripped, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn sample_cpu() -> CpuInfo {
        CpuInfo {
            brand: "Test CPU".to_string(),
            physical_cores: 8,
            logical_cores: 16,
            simd_features: vec!["AVX2".to_string()],
        }
    }

    #[test]
    fn windows_selects_cuda_for_nvidia_with_cuda_driver() {
        let report = evaluate_hardware(HardwareProbeData {
            os: TargetOs::Windows,
            arch: TargetArch::X86_64,
            cpu: sample_cpu(),
            total_memory_bytes: 32 * 1024 * 1024 * 1024,
            gpus: vec![GpuAdapterInfo {
                name: "NVIDIA GeForce RTX 4070".to_string(),
                vendor: GpuVendor::Nvidia,
                vendor_id: 0x10DE,
                vram_bytes: Some(12 * 1024 * 1024 * 1024),
                is_software: false,
            }],
            drivers: DriverCapabilities {
                cuda_available: true,
                cuda_driver_version: Some(13_050),
                cuda_compute_capability: Some(89),
                vulkan_available: true,
                rocm_available: false,
            },
        });

        assert_eq!(report.recommended_backend, BackendKind::Cuda);
        assert_eq!(
            report.available_backends,
            vec![BackendKind::Cuda, BackendKind::Vulkan, BackendKind::Cpu]
        );
    }

    #[test]
    fn nvidia_gpus_that_cannot_run_the_cuda_13_5_build_use_vulkan() {
        let evaluate = |os, driver_version, compute_capability, vulkan_available| {
            evaluate_hardware(HardwareProbeData {
                os,
                arch: TargetArch::X86_64,
                cpu: sample_cpu(),
                total_memory_bytes: 16 * 1024 * 1024 * 1024,
                gpus: vec![GpuAdapterInfo {
                    name: "NVIDIA GPU".to_string(),
                    vendor: GpuVendor::Nvidia,
                    vendor_id: 0x10DE,
                    vram_bytes: None,
                    is_software: false,
                }],
                drivers: DriverCapabilities {
                    cuda_available: true,
                    cuda_driver_version: driver_version,
                    cuda_compute_capability: compute_capability,
                    vulkan_available,
                    rocm_available: false,
                },
            })
        };

        for os in [TargetOs::Windows, TargetOs::Linux] {
            let gtx_16 = evaluate(os, Some(13_050), Some(75), true);
            assert_eq!(gtx_16.recommended_backend, BackendKind::Cuda);

            for (driver_version, compute_capability) in [
                (Some(12_080), Some(120)), // 드라이버가 CUDA 13.5보다 오래됨
                (Some(13_050), Some(61)),  // GTX 10 시리즈
                (None, None),              // 버전을 확인할 수 없음
            ] {
                let report = evaluate(os, driver_version, compute_capability, true);
                assert_eq!(report.recommended_backend, BackendKind::Vulkan);
                assert_eq!(
                    report.available_backends,
                    vec![BackendKind::Vulkan, BackendKind::Cpu]
                );
                assert!(report.selection_reason.contains("CUDA 13.5"));
            }
            assert_eq!(
                evaluate(os, Some(12_080), Some(120), false).recommended_backend,
                BackendKind::Cpu
            );
        }
    }

    #[test]
    fn windows_prefers_vulkan_for_amd_gpu() {
        let report = evaluate_hardware(HardwareProbeData {
            os: TargetOs::Windows,
            arch: TargetArch::X86_64,
            cpu: sample_cpu(),
            total_memory_bytes: 16 * 1024 * 1024 * 1024,
            gpus: vec![GpuAdapterInfo {
                name: "AMD Radeon RX 7800 XT".to_string(),
                vendor: GpuVendor::Amd,
                vendor_id: 0x1002,
                vram_bytes: Some(16 * 1024 * 1024 * 1024),
                is_software: false,
            }],
            drivers: DriverCapabilities {
                cuda_available: false,
                cuda_driver_version: None,
                cuda_compute_capability: None,
                vulkan_available: true,
                rocm_available: true,
            },
        });

        assert_eq!(report.recommended_backend, BackendKind::Vulkan);
        assert_eq!(
            report.available_backends,
            vec![BackendKind::Vulkan, BackendKind::Rocm, BackendKind::Cpu]
        );
    }

    #[test]
    fn linux_prefers_vulkan_for_amd_gpu() {
        let report = evaluate_hardware(HardwareProbeData {
            os: TargetOs::Linux,
            arch: TargetArch::X86_64,
            cpu: sample_cpu(),
            total_memory_bytes: 32 * 1024 * 1024 * 1024,
            gpus: vec![GpuAdapterInfo {
                name: "AMD GPU 0x744c (card0)".to_string(),
                vendor: GpuVendor::Amd,
                vendor_id: 0x1002,
                vram_bytes: Some(24 * 1024 * 1024 * 1024),
                is_software: false,
            }],
            drivers: DriverCapabilities {
                cuda_available: false,
                cuda_driver_version: None,
                cuda_compute_capability: None,
                vulkan_available: true,
                rocm_available: true,
            },
        });

        assert_eq!(report.recommended_backend, BackendKind::Vulkan);
        assert_eq!(
            report.available_backends,
            vec![BackendKind::Vulkan, BackendKind::Rocm, BackendKind::Cpu]
        );
    }

    #[test]
    fn selects_cpu_when_gpu_is_unsupported_or_software_only() {
        let software_only = evaluate_hardware(HardwareProbeData {
            os: TargetOs::Windows,
            arch: TargetArch::X86_64,
            cpu: sample_cpu(),
            total_memory_bytes: 8 * 1024 * 1024 * 1024,
            gpus: vec![GpuAdapterInfo {
                name: "Microsoft Basic Render Driver".to_string(),
                vendor: GpuVendor::Unknown,
                vendor_id: 0x1414,
                vram_bytes: None,
                is_software: true,
            }],
            drivers: DriverCapabilities {
                cuda_available: false,
                cuda_driver_version: None,
                cuda_compute_capability: None,
                vulkan_available: true,
                rocm_available: false,
            },
        });
        assert_eq!(software_only.recommended_backend, BackendKind::Cpu);
        assert_eq!(software_only.available_backends, vec![BackendKind::Cpu]);

        let unknown_vendor = evaluate_hardware(HardwareProbeData {
            os: TargetOs::Linux,
            arch: TargetArch::X86_64,
            cpu: sample_cpu(),
            total_memory_bytes: 8 * 1024 * 1024 * 1024,
            gpus: vec![GpuAdapterInfo {
                name: "Virtual GPU".to_string(),
                vendor: GpuVendor::Unknown,
                vendor_id: 0x1234,
                vram_bytes: None,
                is_software: false,
            }],
            drivers: DriverCapabilities {
                cuda_available: true,
                cuda_driver_version: Some(13_050),
                cuda_compute_capability: Some(120),
                vulkan_available: true,
                rocm_available: true,
            },
        });
        assert_eq!(unknown_vendor.recommended_backend, BackendKind::Cpu);
        assert_eq!(unknown_vendor.available_backends, vec![BackendKind::Cpu]);
    }

    #[test]
    fn parses_linux_sysfs_drm_cards_and_ignores_connectors() {
        let temp = TempDir::new().expect("temp dir");
        let card0 = temp.path().join("card0").join("device");
        let card1 = temp.path().join("card1").join("device");
        let connector = temp.path().join("card0-DP-1").join("device");
        fs::create_dir_all(&card0).expect("mkdir card0");
        fs::create_dir_all(&card1).expect("mkdir card1");
        fs::create_dir_all(&connector).expect("mkdir connector");

        fs::write(card0.join("vendor"), "0x10de\n").expect("write vendor");
        fs::write(card0.join("device"), "0x2704\n").expect("write device");
        fs::write(card1.join("vendor"), "0x1002\n").expect("write amd vendor");
        fs::write(card1.join("mem_info_vram_total"), "17179869184\n").expect("write vram");
        fs::write(connector.join("vendor"), "0x8086\n").expect("write connector vendor");

        let gpus = parse_linux_drm_devices(temp.path());
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].vendor, GpuVendor::Nvidia);
        assert_eq!(gpus[0].vendor_id, 0x10DE);
        assert_eq!(gpus[1].vendor, GpuVendor::Amd);
        assert_eq!(gpus[1].vram_bytes, Some(17_179_869_184));
    }

    #[test]
    fn host_detection_always_includes_cpu_fallback() {
        let report = detect_hardware();
        assert!(report.cpu.logical_cores >= 1);
        assert!(report.available_backends.contains(&BackendKind::Cpu));
    }
}
