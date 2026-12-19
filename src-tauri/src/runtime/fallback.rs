use crate::runtime::hardware::{BackendKind, HardwareReport};
use crate::runtime::RuntimeError;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendFailureKind {
    InitFailed,
    DriverIncompatible,
    VramOom,
    RuntimeMissing,
    ProcessCrash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FallbackEvent {
    pub from_backend: BackendKind,
    pub to_backend: BackendKind,
    pub failure_kind: BackendFailureKind,
    pub user_message: String,
    pub technical_detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackExecution<T> {
    pub active_backend: BackendKind,
    pub fell_back_to_cpu: bool,
    pub fallback_event: Option<FallbackEvent>,
    pub value: T,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendHealthReport {
    pub requested_backend: BackendKind,
    pub active_backend: BackendKind,
    pub fell_back_to_cpu: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_event: Option<FallbackEvent>,
    pub status_message: String,
}

/// GPU 사이드카 프로세스의 종료 코드와 stderr 출력으로부터 실패 원인을 분류한다.
pub fn classify_backend_failure(exit_code: Option<i32>, stderr: &str) -> BackendFailureKind {
    let lower = stderr.to_ascii_lowercase();

    if lower.contains("out of memory")
        || lower.contains("cudaerrormemoryallocation")
        || lower.contains("vk_error_out_of_device_memory")
        || lower.contains("hiperroroutofmemory")
        || lower.contains("failed to allocate")
        || lower.contains("insufficient vram")
        || lower.contains("vram oom")
    {
        return BackendFailureKind::VramOom;
    }

    if lower.contains("insufficient driver")
        || lower.contains("cudaerrorinsufficientdriver")
        || lower.contains("vk_error_incompatible_driver")
        || lower.contains("incompatible driver")
        || lower.contains("driver version")
        || lower.contains("hiperrornobinaryforgpu")
        || lower.contains("unsupported gpu")
    {
        return BackendFailureKind::DriverIncompatible;
    }

    if lower.contains("failed to initialize")
        || lower.contains("no cuda-capable")
        || lower.contains("vkcreateinstance")
        || lower.contains("ggml_backend_load")
        || lower.contains("cannot open shared object")
        || lower.contains("loadlibrary")
        || lower.contains(".dll")
    {
        return BackendFailureKind::InitFailed;
    }

    if exit_code.is_some() {
        BackendFailureKind::ProcessCrash
    } else {
        BackendFailureKind::InitFailed
    }
}

pub fn format_fallback_user_message(
    from_backend: BackendKind,
    failure_kind: BackendFailureKind,
) -> String {
    let backend_label = from_backend.display_name();
    match failure_kind {
        BackendFailureKind::VramOom => format!(
            "{backend_label} 실행 중 VRAM이 부족하여(OOM) CPU 백엔드로 자동 전환했습니다."
        ),
        BackendFailureKind::DriverIncompatible => format!(
            "{backend_label} 드라이버가 현재 런타임과 호환되지 않아 CPU 백엔드로 자동 전환했습니다."
        ),
        BackendFailureKind::InitFailed => format!(
            "{backend_label} 초기화에 실패하여 CPU 백엔드로 자동 전환했습니다."
        ),
        BackendFailureKind::RuntimeMissing => format!(
            "{backend_label} 런타임을 사용할 수 없어 CPU 백엔드로 자동 전환했습니다."
        ),
        BackendFailureKind::ProcessCrash => format!(
            "{backend_label} 실행 프로세스가 비정상 종료되어 CPU 백엔드로 자동 전환했습니다."
        ),
    }
}

/// GPU 백엔드로 작업을 시도하고, 초기화 실패·드라이버 미호환·VRAM OOM 등 오류 발생 시 크래시 없이 CPU 백엔드로 자동 재실행한다.
pub fn run_with_cpu_fallback<T, F>(
    preferred_backend: BackendKind,
    mut run_for_backend: F,
) -> Result<FallbackExecution<T>, RuntimeError>
where
    F: FnMut(BackendKind) -> Result<T, (BackendFailureKind, String)>,
{
    match run_for_backend(preferred_backend) {
        Ok(value) => Ok(FallbackExecution {
            active_backend: preferred_backend,
            fell_back_to_cpu: false,
            fallback_event: None,
            value,
        }),
        Err((failure_kind, detail)) => {
            if !preferred_backend.is_gpu() {
                return Err(RuntimeError::BackendFailed {
                    backend: BackendKind::Cpu,
                    kind: failure_kind,
                    detail,
                });
            }

            let event = FallbackEvent {
                from_backend: preferred_backend,
                to_backend: BackendKind::Cpu,
                failure_kind,
                user_message: format_fallback_user_message(preferred_backend, failure_kind),
                technical_detail: detail,
            };

            match run_for_backend(BackendKind::Cpu) {
                Ok(value) => Ok(FallbackExecution {
                    active_backend: BackendKind::Cpu,
                    fell_back_to_cpu: true,
                    fallback_event: Some(event),
                    value,
                }),
                Err((cpu_kind, cpu_detail)) => Err(RuntimeError::BackendFailed {
                    backend: BackendKind::Cpu,
                    kind: cpu_kind,
                    detail: cpu_detail,
                }),
            }
        }
    }
}

/// 실제 사이드카 실행 바이너리에 헬스체크 명령을 실행하고 실패 시 stderr를 분류한다.
pub async fn probe_sidecar_binary(
    binary_path: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<(), (BackendFailureKind, String)> {
    if !binary_path.is_file() {
        return Err((
            BackendFailureKind::RuntimeMissing,
            format!("실행 바이너리가 존재하지 않습니다: {}", binary_path.display()),
        ));
    }

    let mut cmd = Command::new(binary_path);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = cmd.spawn().map_err(|err| {
        (
            BackendFailureKind::InitFailed,
            format!("사이드카 프로세스 기동 실패: {err}"),
        )
    })?;

    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) if output.status.success() => Ok(()),
        Ok(Ok(output)) => {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let kind = classify_backend_failure(output.status.code(), &stderr);
            let detail = if stderr.is_empty() {
                format!("종료 코드: {:?}", output.status.code())
            } else {
                stderr
            };
            Err((kind, detail))
        }
        Ok(Err(err)) => Err((
            BackendFailureKind::ProcessCrash,
            format!("사이드카 프로세스 대기 오류: {err}"),
        )),
        Err(_) => Err((
            BackendFailureKind::InitFailed,
            format!("사이드카 헬스체크 시간 초과 ({}ms)", timeout.as_millis()),
        )),
    }
}

/// 하드웨어 감지 결과를 기준으로 요청 백엔드 헬스체크를 수행하고, 실패 시 CPU 자동 폴백 결과를 반환한다.
pub fn evaluate_backend_health(
    hardware: &HardwareReport,
    requested_backend: BackendKind,
    simulated_failure: Option<BackendFailureKind>,
) -> Result<BackendHealthReport, RuntimeError> {
    let execution = run_with_cpu_fallback(requested_backend, |backend| {
        if backend.is_gpu() {
            if let Some(sim) = simulated_failure {
                return Err((
                    sim,
                    format!(
                        "{} 백엔드 오류 시뮬레이션({sim:?})이 감지되었습니다.",
                        backend.display_name()
                    ),
                ));
            }
            if !hardware.available_backends.contains(&backend) {
                return Err((
                    BackendFailureKind::DriverIncompatible,
                    format!(
                        "현재 시스템에서 {} 백엔드 드라이버 또는 지원 GPU가 확인되지 않았습니다.",
                        backend.display_name()
                    ),
                ));
            }
        }
        Ok(format!(
            "{} 백엔드 헬스체크를 통과했습니다.",
            backend.display_name()
        ))
    })?;

    Ok(BackendHealthReport {
        requested_backend,
        active_backend: execution.active_backend,
        fell_back_to_cpu: execution.fell_back_to_cpu,
        fallback_event: execution.fallback_event,
        status_message: execution.value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::hardware::{
        CpuInfo, DriverCapabilities, GpuAdapterInfo, GpuVendor, HardwareProbeData, TargetArch,
        TargetOs, evaluate_hardware,
    };

    fn nvidia_hardware() -> HardwareReport {
        evaluate_hardware(HardwareProbeData {
            os: TargetOs::Windows,
            arch: TargetArch::X86_64,
            cpu: CpuInfo {
                brand: "Test CPU".to_string(),
                physical_cores: 8,
                logical_cores: 16,
                simd_features: vec!["AVX2".to_string()],
            },
            total_memory_bytes: 16 * 1024 * 1024 * 1024,
            gpus: vec![GpuAdapterInfo {
                name: "NVIDIA RTX 4060".to_string(),
                vendor: GpuVendor::Nvidia,
                vendor_id: 0x10DE,
                vram_bytes: Some(8 * 1024 * 1024 * 1024),
                is_software: false,
            }],
            drivers: DriverCapabilities {
                cuda_available: true,
                vulkan_available: true,
                rocm_available: false,
            },
        })
    }

    #[test]
    fn classifies_vram_oom_driver_mismatch_and_init_errors() {
        assert_eq!(
            classify_backend_failure(Some(1), "ggml_cuda: cudaErrorMemoryAllocation out of memory"),
            BackendFailureKind::VramOom
        );
        assert_eq!(
            classify_backend_failure(
                Some(1),
                "CUDA driver version is insufficient for CUDA runtime version"
            ),
            BackendFailureKind::DriverIncompatible
        );
        assert_eq!(
            classify_backend_failure(Some(1), "ggml_backend_load: failed to initialize device"),
            BackendFailureKind::InitFailed
        );
        assert_eq!(
            classify_backend_failure(Some(139), "segmentation fault"),
            BackendFailureKind::ProcessCrash
        );
    }

    #[test]
    fn automatically_falls_back_to_cpu_on_gpu_failure_without_crashing() {
        let mut attempted = Vec::new();
        let result = run_with_cpu_fallback(BackendKind::Cuda, |backend| {
            attempted.push(backend);
            if backend == BackendKind::Cuda {
                Err((
                    BackendFailureKind::VramOom,
                    "cudaMalloc failed: out of memory".to_string(),
                ))
            } else {
                Ok("cpu-output")
            }
        })
        .expect("fallback succeeds");

        assert_eq!(attempted, vec![BackendKind::Cuda, BackendKind::Cpu]);
        assert_eq!(result.active_backend, BackendKind::Cpu);
        assert!(result.fell_back_to_cpu);
        assert_eq!(result.value, "cpu-output");

        let event = result.fallback_event.expect("fallback event recorded");
        assert_eq!(event.from_backend, BackendKind::Cuda);
        assert_eq!(event.to_backend, BackendKind::Cpu);
        assert_eq!(event.failure_kind, BackendFailureKind::VramOom);
        assert!(event.user_message.contains("VRAM"));
        assert!(event.user_message.contains("CPU"));
    }

    #[test]
    fn healthcheck_falls_back_on_simulated_error_and_unsupported_gpu_backend() {
        let hw = nvidia_hardware();

        // 1. 강제 오류 주입(VRAM OOM) 시 CPU 폴백 및 안내 메시지 생성
        let simulated = evaluate_backend_health(
            &hw,
            BackendKind::Cuda,
            Some(BackendFailureKind::VramOom),
        )
        .expect("simulated fallback");
        assert!(simulated.fell_back_to_cpu);
        assert_eq!(simulated.active_backend, BackendKind::Cpu);
        assert_eq!(
            simulated
                .fallback_event
                .as_ref()
                .expect("event")
                .failure_kind,
            BackendFailureKind::VramOom
        );

        // 2. 미지원 GPU 백엔드(NVIDIA 환경에서 ROCm 요청) 시 CPU 폴백
        let unsupported = evaluate_backend_health(&hw, BackendKind::Rocm, None)
            .expect("unsupported backend fallback");
        assert!(unsupported.fell_back_to_cpu);
        assert_eq!(unsupported.active_backend, BackendKind::Cpu);
        assert_eq!(
            unsupported
                .fallback_event
                .as_ref()
                .expect("event")
                .failure_kind,
            BackendFailureKind::DriverIncompatible
        );
    }
}
