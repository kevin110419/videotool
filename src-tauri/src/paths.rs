use std::env;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

const APP_DIR_NAME: &str = "videotool";
const DATA_DIR_ENV: &str = "VIDEOTOOL_DATA_DIR";

#[derive(Debug, Error)]
pub enum PathError {
    #[error("OS 표준 앱 데이터 디렉터리를 확인할 수 없습니다.")]
    DataDirUnavailable,
    #[error("디렉터리 생성 실패 ({path}): {source}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
    pub db_dir: PathBuf,
    pub config_dir: PathBuf,
    pub runtimes_dir: PathBuf,
    pub models_dir: PathBuf,
    pub cache_dir: PathBuf,
    /// 받는 중인 파일. 이어받을 수 있도록 작업이나 앱이 끝나도 비우지 않는다.
    pub downloads_dir: PathBuf,
    pub autosave_dir: PathBuf,
    pub db_file: PathBuf,
    pub config_file: PathBuf,
}

impl AppPaths {
    pub fn resolve_default() -> Result<Self, PathError> {
        if let Ok(override_dir) = env::var(DATA_DIR_ENV) {
            let trimmed = override_dir.trim();
            if !trimmed.is_empty() {
                return Ok(Self::from_root(PathBuf::from(trimmed)));
            }
        }

        let base = dirs::data_local_dir().ok_or(PathError::DataDirUnavailable)?;
        Ok(Self::from_root(base.join(APP_DIR_NAME)))
    }

    pub fn from_root(root: PathBuf) -> Self {
        let db_dir = root.join("db");
        let config_dir = root.join("config");
        let runtimes_dir = root.join("runtimes");
        let models_dir = root.join("models");
        let cache_dir = root.join("cache");
        let downloads_dir = root.join("downloads");
        let autosave_dir = root.join("autosave");
        let db_file = db_dir.join("videotool.sqlite");
        let config_file = config_dir.join("config.toml");

        Self {
            root,
            db_dir,
            config_dir,
            runtimes_dir,
            models_dir,
            cache_dir,
            downloads_dir,
            autosave_dir,
            db_file,
            config_file,
        }
    }

    pub fn ensure_dirs(&self) -> Result<(), PathError> {
        for dir in [
            &self.root,
            &self.db_dir,
            &self.config_dir,
            &self.runtimes_dir,
            &self.models_dir,
            &self.cache_dir,
            &self.downloads_dir,
            &self.autosave_dir,
        ] {
            fs::create_dir_all(dir).map_err(|source| PathError::CreateDir {
                path: dir.clone(),
                source,
            })?;
        }
        Ok(())
    }

    /// 지울 폴더를 옮겨 둘 경로. 사용 중인 파일(실행에 쓴 DLL 등)이 있어 바로 지우지 못해도 다음에 앱을 시작할 때 비워진다.
    pub fn new_trash_path(&self) -> io::Result<PathBuf> {
        let jobs_dir = self.cache_dir.join("jobs");
        fs::create_dir_all(&jobs_dir)?;
        Ok(jobs_dir.join(format!("trash-{}", Uuid::new_v4())))
    }

    /// 다른 창이 없으면 이전 실행에서 남은 미리보기 변환 파일, 썸네일·파형, 작업 임시 폴더를 비운다.
    /// 반환한 파일은 앱이 실행되는 동안 쥐고 있어야 한다. 그동안 새로 켠 창은 캐시를 비우지 않는다.
    pub fn lock_and_clear_cache(&self) -> Option<File> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.cache_dir.join("in-use.lock"))
            .ok()?;
        self.clear_cache_if_unused(&lock);
        lock.lock_shared().ok()?;
        Some(lock)
    }

    /// 이 창의 잠금을 풀고, 다른 창이 없으면 미리보기 변환 파일, 썸네일·파형, 작업 임시 폴더를 비운다.
    pub fn clear_cache_if_unused(&self, lock: &File) {
        let _ = lock.unlock();
        if lock.try_lock().is_ok() {
            for leftover in ["proxies", "strips", "jobs"] {
                let _ = fs::remove_dir_all(self.cache_dir.join(leftover));
            }
            let _ = lock.unlock();
        }
    }
}

/// 같은 폴더의 임시 파일에 모두 쓴 뒤 교체한다. 실패하면 기존 파일은 그대로 남는다.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp_path = path.with_file_name(format!(".{}.tmp", Uuid::new_v4()));
    let result = File::create(&temp_path)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temp_path, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

/// 실제 경로로 바꾸고 Windows의 `\\?\` 접두사를 제거한다. 파일이 없으면 받은 경로를 그대로 쓴다.
pub fn canonical_local_path(path: &Path) -> PathBuf {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        let raw = canonical.to_string_lossy();
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    canonical
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn ensure_dirs_creates_all_standard_subdirectories() {
        let temp = TempDir::new().expect("temp dir");
        let paths = AppPaths::from_root(temp.path().join("videotool"));

        paths.ensure_dirs().expect("ensure dirs");

        assert!(paths.root.is_dir());
        assert!(paths.db_dir.is_dir());
        assert!(paths.config_dir.is_dir());
        assert!(paths.runtimes_dir.is_dir());
        assert!(paths.models_dir.is_dir());
        assert!(paths.cache_dir.is_dir());
        assert!(paths.autosave_dir.is_dir());
        assert_eq!(paths.db_file, paths.db_dir.join("videotool.sqlite"));
        assert_eq!(paths.config_file, paths.config_dir.join("config.toml"));
    }
}
