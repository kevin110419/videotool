pub mod assets;
pub mod devices;
pub mod downloader;
pub mod fallback;
pub mod hardware;
pub mod inventory;
pub mod manifest;

use crate::config::RuntimeConfig;
use crate::db::DbError;
use crate::jobs::JobError;
use devices::{gpu_env, GpuEnv};
use fallback::{BackendFailureKind, FallbackEvent};
use hardware::{detect_hardware, BackendKind, HardwareReport};
use manifest::{default_catalog, resolve_manifest_source, ManifestSource, RuntimeComponent};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("매니페스트 JSON 파싱 실패: {0}")]
    ManifestParse(String),
    #[error("매니페스트 유효성 검증 실패: {0}")]
    ManifestInvalid(String),
    #[error("매니페스트 로드 실패: {0}")]
    ManifestLoad(String),
    #[error("현재 환경({os}/{arch}, backend={backend:?})에 일치하는 '{component}' 자산을 매니페스트에서 찾을 수 없습니다.")]
    AssetNotFound {
        component: String,
        os: String,
        arch: String,
        backend: Option<String>,
    },
    #[error("자산 카탈로그에서 '{0}' 항목을 찾을 수 없습니다.")]
    UnknownAsset(String),
    #[error("디스크 여유 공간이 부족합니다 (필요: {}, 여유: {}).", format_bytes(*.required), format_bytes(*.available))]
    InsufficientSpace { required: u64, available: u64 },
    #[error("네트워크 다운로드 오류: {0}")]
    Network(String),
    #[error("SHA-256 체크섬 불일치 (예상: {expected}, 실제: {actual}) — 손상된 다운로드 파일을 폐기했습니다.")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("아카이브 압축 해제 오류: {0}")]
    Archive(String),
    #[error("안전하지 않은 경로가 포함되어 설치를 중단했습니다: {0}")]
    UnsafeArchivePath(String),
    #[error("파일 입출력 오류 ({path}): {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("인벤토리 DB 오류: {0}")]
    Db(#[from] DbError),
    #[error("작업 실행 오류: {0}")]
    Job(#[from] JobError),
    #[error("자산 다운로드가 사용자 요청으로 취소되었습니다.")]
    Cancelled,
}

pub fn format_bytes(bytes: u64) -> String {
    let mib = bytes as f64 / (1024.0 * 1024.0);
    if mib >= 1024.0 {
        format!("{:.2} GB", mib / 1024.0)
    } else {
        format!("{mib:.1} MB")
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatusSnapshot {
    pub hardware: HardwareReport,
    pub active_backend: BackendKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_fallback: Option<FallbackEvent>,
    pub manifest_source: String,
    /// 설정에 저장된 선택 값. 없으면 자동 선택이다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_backend: Option<BackendKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_gpu: Option<String>,
    /// 실행 파일이 제공되지 않아 CPU로 실행되는 기능과 백엔드의 조합
    pub cpu_only: Vec<CpuOnlyEngine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuOnlyEngine {
    pub component: RuntimeComponent,
    pub backend: BackendKind,
}

struct RuntimeState {
    hardware: HardwareReport,
    active_backend: BackendKind,
    last_fallback: Option<FallbackEvent>,
    selected_backend: Option<BackendKind>,
    selected_gpu: Option<String>,
}

impl RuntimeState {
    /// 선택한 백엔드를 이 PC에서 사용할 수 없으면 권장 백엔드를 사용한다.
    fn reset_active_backend(&mut self) {
        self.active_backend = self
            .selected_backend
            .filter(|backend| self.hardware.available_backends.contains(backend))
            .unwrap_or(self.hardware.recommended_backend);
        self.last_fallback = None;
    }
}

pub struct RuntimeManager {
    state: Mutex<RuntimeState>,
    /// 공식 릴리즈에 없어 Windows 설치 파일에 포함한 whisper.cpp Vulkan 실행 파일
    bundled_whisper_vulkan: Option<PathBuf>,
}

impl RuntimeManager {
    pub fn initialize() -> Self {
        let runtime = Self::with_hardware(detect_hardware());
        match std::env::current_exe() {
            Ok(exe) if cfg!(windows) => {
                runtime.with_bundled_whisper(&exe.with_file_name("whisper-vulkan"))
            }
            _ => runtime,
        }
    }

    pub fn with_bundled_whisper(mut self, dir: &Path) -> Self {
        self.bundled_whisper_vulkan = Some(dir.join("whisper-cli.exe")).filter(|cli| cli.is_file());
        self
    }

    /// 앱에 포함되어 내려받지 않아도 되는 whisper.cpp 실행 파일
    pub fn bundled_whisper_cli(&self, backend: BackendKind) -> Option<PathBuf> {
        self.bundled_whisper_vulkan
            .clone()
            .filter(|_| backend == BackendKind::Vulkan)
    }

    pub fn with_hardware(hardware: HardwareReport) -> Self {
        let active_backend = hardware.recommended_backend;
        Self {
            state: Mutex::new(RuntimeState {
                hardware,
                active_backend,
                last_fallback: None,
                selected_backend: None,
                selected_gpu: None,
            }),
            bundled_whisper_vulkan: None,
        }
    }

    pub fn active_backend(&self) -> BackendKind {
        self.state
            .lock()
            .expect("runtime state poisoned")
            .active_backend
    }

    /// STT에 사용할 백엔드. 공식 whisper.cpp에 CUDA 13.5용 파일이 없으므로,
    /// Windows의 CUDA 환경에서는 앱에 포함된 Vulkan 실행 파일을 사용한다.
    pub fn whisper_backend(&self) -> BackendKind {
        let guard = self.state.lock().expect("runtime state poisoned");
        self.whisper_backend_for(guard.active_backend, &guard.hardware)
    }

    fn whisper_backend_for(&self, backend: BackendKind, hardware: &HardwareReport) -> BackendKind {
        let vulkan_ready = self.bundled_whisper_vulkan.is_some()
            && hardware.available_backends.contains(&BackendKind::Vulkan);
        if backend == BackendKind::Cuda && vulkan_ready {
            BackendKind::Vulkan
        } else {
            backend
        }
    }

    pub fn hardware(&self) -> HardwareReport {
        self.state
            .lock()
            .expect("runtime state poisoned")
            .hardware
            .clone()
    }

    /// 설정에 저장된 선택을 적용한다. 값이 같으면 CPU로 폴백한 상태를 유지한다.
    pub fn apply_selection(&self, config: &RuntimeConfig) {
        let mut guard = self.state.lock().expect("runtime state poisoned");
        if guard.selected_backend == config.backend && guard.selected_gpu == config.gpu {
            return;
        }
        guard.selected_backend = config.backend;
        guard.selected_gpu = config.gpu.clone();
        guard.reset_active_backend();
    }

    /// 지정한 백엔드의 사이드카에 전달할 GPU 선택 환경 변수
    pub fn gpu_env(&self, backend: BackendKind) -> Option<GpuEnv> {
        let guard = self.state.lock().expect("runtime state poisoned");
        let devices = &guard.hardware.devices;
        // CUDA 환경의 STT(Vulkan)가 다른 제조사의 GPU를 자동으로 고르지 않게 한다.
        let cuda_gpu = devices.iter().find(|device| {
            backend == BackendKind::Vulkan
                && guard.active_backend == BackendKind::Cuda
                && device.backend == BackendKind::Cuda
        });
        let selected = guard
            .selected_gpu
            .as_deref()
            .or(cuda_gpu.map(|device| device.name.as_str()));
        gpu_env(devices, backend, selected)
    }

    pub fn refresh_hardware(&self) -> HardwareReport {
        let hardware = detect_hardware();
        let mut guard = self.state.lock().expect("runtime state poisoned");
        guard.hardware = hardware.clone();
        guard.reset_active_backend();
        hardware
    }

    pub fn record_fallback(&self, event: FallbackEvent) {
        let mut guard = self.state.lock().expect("runtime state poisoned");
        // 이 구성 요소의 GPU용 빌드가 없거나 이 구성 요소만 다른 백엔드를 쓰면, 나머지는 계속 GPU를 쓴다.
        if event.failure_kind != BackendFailureKind::RuntimeMissing
            && event.from_backend == guard.active_backend
        {
            guard.active_backend = BackendKind::Cpu;
        }
        guard.last_fallback = Some(event);
    }

    pub fn clear_fallback(&self) {
        let mut guard = self.state.lock().expect("runtime state poisoned");
        guard.last_fallback = None;
    }

    pub fn status_snapshot(&self, config_manifest_url: Option<&str>) -> RuntimeStatusSnapshot {
        let manifest_source = resolve_manifest_source(None, config_manifest_url);
        let guard = self.state.lock().expect("runtime state poisoned");
        RuntimeStatusSnapshot {
            hardware: guard.hardware.clone(),
            active_backend: guard.active_backend,
            last_fallback: guard.last_fallback.clone(),
            cpu_only: self.cpu_only_engines(&manifest_source, &guard.hardware),
            manifest_source: manifest_source.describe(),
            selected_backend: guard.selected_backend,
            selected_gpu: guard.selected_gpu.clone(),
        }
    }

    fn cpu_only_engines(
        &self,
        source: &ManifestSource,
        hardware: &HardwareReport,
    ) -> Vec<CpuOnlyEngine> {
        // 사용자가 지정한 카탈로그는 내려받기 전까지 내용을 알 수 없다.
        if !matches!(source, ManifestSource::BuiltIn) {
            return Vec::new();
        }
        let catalog = default_catalog();
        let has_build = |component, backend| {
            manifest::match_asset(
                &catalog,
                component,
                hardware.os,
                hardware.arch,
                Some(backend),
            )
            .is_some()
                || (component == RuntimeComponent::Whisper
                    && self
                        .bundled_whisper_cli(self.whisper_backend_for(backend, hardware))
                        .is_some())
        };
        [RuntimeComponent::Whisper, RuntimeComponent::Llama]
            .into_iter()
            .flat_map(|component| {
                hardware
                    .available_backends
                    .iter()
                    .map(move |&backend| CpuOnlyEngine { component, backend })
            })
            .filter(|engine| {
                engine.backend.is_gpu() && !has_build(engine.component, engine.backend)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::devices::BackendDevice;

    #[test]
    fn a_missing_gpu_build_does_not_switch_the_other_components_to_cpu() {
        let mut hardware = detect_hardware();
        hardware.recommended_backend = BackendKind::Vulkan;
        let runtime = RuntimeManager::with_hardware(hardware);
        let fallback = |failure_kind| FallbackEvent {
            from_backend: BackendKind::Vulkan,
            to_backend: BackendKind::Cpu,
            failure_kind,
            user_message: String::new(),
            technical_detail: String::new(),
        };

        runtime.record_fallback(fallback(BackendFailureKind::RuntimeMissing));
        assert_eq!(runtime.active_backend(), BackendKind::Vulkan);

        runtime.record_fallback(fallback(BackendFailureKind::VramOom));
        assert_eq!(runtime.active_backend(), BackendKind::Cpu);
    }

    #[test]
    fn stt_uses_the_vulkan_build_shipped_with_the_windows_app() {
        let device = |backend, name: &str, index, integrated| BackendDevice {
            backend,
            name: name.to_string(),
            index,
            integrated,
        };
        let mut hardware = detect_hardware();
        hardware.os = hardware::TargetOs::Windows;
        hardware.arch = hardware::TargetArch::X86_64;
        hardware.available_backends = vec![
            BackendKind::Cuda,
            BackendKind::Vulkan,
            BackendKind::Rocm,
            BackendKind::Cpu,
        ];
        hardware.recommended_backend = BackendKind::Cuda;
        hardware.devices = vec![
            device(BackendKind::Vulkan, "Radeon RX 7600", 0, false),
            device(BackendKind::Vulkan, "GeForce RTX 5060", 1, false),
            device(BackendKind::Cuda, "GeForce RTX 5060", 0, false),
        ];
        let whisper_on_cpu = |runtime: &RuntimeManager| -> Vec<BackendKind> {
            let engines = runtime.status_snapshot(None).cpu_only.into_iter();
            engines
                .filter(|engine| engine.component == RuntimeComponent::Whisper)
                .map(|engine| engine.backend)
                .collect()
        };

        let dir = tempfile::tempdir().expect("temp dir");
        let missing =
            RuntimeManager::with_hardware(hardware.clone()).with_bundled_whisper(dir.path());
        assert_eq!(missing.whisper_backend(), BackendKind::Cuda);
        assert_eq!(
            whisper_on_cpu(&missing),
            [BackendKind::Cuda, BackendKind::Vulkan, BackendKind::Rocm]
        );

        let cli = dir.path().join("whisper-cli.exe");
        std::fs::write(&cli, b"exe").expect("whisper-cli");
        let runtime =
            RuntimeManager::with_hardware(hardware.clone()).with_bundled_whisper(dir.path());
        assert_eq!(runtime.active_backend(), BackendKind::Cuda);
        assert_eq!(runtime.whisper_backend(), BackendKind::Vulkan);
        assert_eq!(runtime.bundled_whisper_cli(BackendKind::Vulkan), Some(cli));
        assert_eq!(whisper_on_cpu(&runtime), [BackendKind::Rocm]);
        // STT도 번역과 같은 NVIDIA GPU를 사용한다.
        assert_eq!(
            runtime.gpu_env(BackendKind::Vulkan),
            Some(("GGML_VK_VISIBLE_DEVICES", "1".to_string()))
        );

        // STT의 Vulkan 실행이 실패해도 번역은 CUDA를 계속 사용한다.
        runtime.record_fallback(FallbackEvent {
            from_backend: BackendKind::Vulkan,
            to_backend: BackendKind::Cpu,
            failure_kind: BackendFailureKind::VramOom,
            user_message: String::new(),
            technical_detail: String::new(),
        });
        assert_eq!(runtime.active_backend(), BackendKind::Cuda);

        hardware.available_backends = vec![BackendKind::Cuda, BackendKind::Cpu];
        let without_vulkan =
            RuntimeManager::with_hardware(hardware).with_bundled_whisper(dir.path());
        assert_eq!(without_vulkan.whisper_backend(), BackendKind::Cuda);
        assert_eq!(whisper_on_cpu(&without_vulkan), [BackendKind::Cuda]);
    }

    #[test]
    fn selected_backend_is_used_until_it_fails_and_unavailable_ones_are_ignored() {
        let mut hardware = detect_hardware();
        hardware.available_backends =
            vec![BackendKind::Cuda, BackendKind::Vulkan, BackendKind::Cpu];
        hardware.recommended_backend = BackendKind::Cuda;
        let runtime = RuntimeManager::with_hardware(hardware);
        let select = |backend| {
            runtime.apply_selection(&RuntimeConfig {
                backend,
                ..RuntimeConfig::default()
            })
        };

        select(Some(BackendKind::Vulkan));
        assert_eq!(runtime.active_backend(), BackendKind::Vulkan);

        runtime.record_fallback(FallbackEvent {
            from_backend: BackendKind::Vulkan,
            to_backend: BackendKind::Cpu,
            failure_kind: BackendFailureKind::VramOom,
            user_message: String::new(),
            technical_detail: String::new(),
        });
        select(Some(BackendKind::Vulkan));
        assert_eq!(runtime.active_backend(), BackendKind::Cpu);

        select(Some(BackendKind::Rocm));
        assert_eq!(runtime.active_backend(), BackendKind::Cuda);
        select(None);
        assert_eq!(runtime.active_backend(), BackendKind::Cuda);
    }
}
