pub mod downloader;
pub mod fallback;
pub mod hardware;
pub mod inventory;
pub mod manifest;

use crate::db::{Database, DbError};
use crate::jobs::JobError;
use fallback::{BackendFailureKind, FallbackEvent};
use hardware::{detect_hardware, BackendKind, HardwareReport};
use inventory::{list_installed_assets, InstalledAsset};
use manifest::resolve_manifest_source;
use serde::Serialize;
use std::path::PathBuf;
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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatusSnapshot {
    pub hardware: HardwareReport,
    pub active_backend: BackendKind,
    pub installed_assets: Vec<InstalledAsset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_fallback: Option<FallbackEvent>,
    pub manifest_source: String,
}

struct RuntimeState {
    hardware: HardwareReport,
    active_backend: BackendKind,
    last_fallback: Option<FallbackEvent>,
}

pub struct RuntimeManager {
    state: Mutex<RuntimeState>,
}

impl RuntimeManager {
    pub fn initialize() -> Self {
        Self::with_hardware(detect_hardware())
    }

    pub fn with_hardware(hardware: HardwareReport) -> Self {
        let active_backend = hardware.recommended_backend;
        Self {
            state: Mutex::new(RuntimeState {
                hardware,
                active_backend,
                last_fallback: None,
            }),
        }
    }

    pub fn active_backend(&self) -> BackendKind {
        self.state
            .lock()
            .expect("runtime state poisoned")
            .active_backend
    }

    pub fn refresh_hardware(&self) -> HardwareReport {
        let hardware = detect_hardware();
        let mut guard = self.state.lock().expect("runtime state poisoned");
        guard.active_backend = hardware.recommended_backend;
        guard.last_fallback = None;
        guard.hardware = hardware.clone();
        hardware
    }

    pub fn record_fallback(&self, event: FallbackEvent) {
        let mut guard = self.state.lock().expect("runtime state poisoned");
        // 이 구성 요소의 GPU용 빌드가 없을 뿐이면, 빌드가 있는 다른 구성 요소는 계속 GPU를 쓴다.
        if event.failure_kind != BackendFailureKind::RuntimeMissing {
            guard.active_backend = BackendKind::Cpu;
        }
        guard.last_fallback = Some(event);
    }

    pub fn clear_fallback(&self) {
        let mut guard = self.state.lock().expect("runtime state poisoned");
        guard.last_fallback = None;
    }

    pub fn status_snapshot(
        &self,
        db: &Database,
        config_manifest_url: Option<&str>,
    ) -> Result<RuntimeStatusSnapshot, RuntimeError> {
        let installed_assets = list_installed_assets(db)?;
        let manifest_source = resolve_manifest_source(None, config_manifest_url).describe();
        let guard = self.state.lock().expect("runtime state poisoned");
        Ok(RuntimeStatusSnapshot {
            hardware: guard.hardware.clone(),
            active_backend: guard.active_backend,
            installed_assets,
            last_fallback: guard.last_fallback.clone(),
            manifest_source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
