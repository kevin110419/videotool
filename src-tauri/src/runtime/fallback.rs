use crate::runtime::hardware::BackendKind;
use serde::{Deserialize, Serialize};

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
            "이 작업을 지원하는 {backend_label} 런타임이 없어 CPU 백엔드로 실행합니다."
        ),
        BackendFailureKind::ProcessCrash => format!(
            "{backend_label} 실행 프로세스가 비정상 종료되어 CPU 백엔드로 자동 전환했습니다."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
