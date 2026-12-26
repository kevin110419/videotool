use crate::paths::{canonical_local_path, write_atomic};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

pub const PROJECT_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("프로젝트 파일을 읽거나 쓰지 못했습니다 ({path}): {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("videotool 프로젝트 파일이 아니거나 내용이 올바르지 않습니다 ({path}): {message}")]
    Invalid { path: String, message: String },
    #[error("더 최신 버전의 videotool에서 저장한 프로젝트 파일입니다. 앱을 업데이트한 뒤 다시 열어 주세요: {0}")]
    NewerVersion(String),
    #[error("같은 이름의 파일이 이미 있습니다. 덮어쓰려면 파일 이름에 .json을 붙여 저장해 주세요: {0}")]
    AlreadyExists(String),
    #[error("이미 처리되었거나 다른 창에서 사용 중인 자동 저장 파일입니다.")]
    AutosaveUnavailable,
}

fn io_error(path: &Path, source: std::io::Error) -> ProjectError {
    ProjectError::Io {
        path: path.to_string_lossy().into_owned(),
        source,
    }
}

/// 프로젝트 파일의 내용. 이후 버전에서 추가하는 항목은 없어도 읽을 수 있게 `default`를 지정한다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    #[serde(rename = "videotoolProject")]
    pub version: u32,
    #[serde(default)]
    pub media: Vec<String>,
    #[serde(default)]
    pub cuts: Vec<ProjectCut>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitles: Option<ProjectSubtitles>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCut {
    pub file: String,
    pub start_sec: f64,
    pub end_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSubtitles {
    /// 자막을 만든 영상 또는 불러온 자막 파일의 경로
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    /// 번역문의 언어 코드. 이전 버전에서 저장한 파일에는 없다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_language: Option<String>,
    #[serde(default)]
    pub segments: Vec<ProjectSubtitle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSubtitle {
    pub start_ms: u64,
    pub end_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadedProject {
    pub project: Project,
    /// 저장 대상 프로젝트 파일. 한 번도 저장하지 않은 작업을 복구했으면 없다.
    pub project_path: Option<String>,
    pub missing_files: Vec<String>,
}

fn to_json(project: &Project) -> Vec<u8> {
    let mut json = serde_json::to_vec_pretty(project).expect("project is always serializable");
    json.push(b'\n');
    json
}

pub fn save_project(path: &Path, project: &Project) -> Result<PathBuf, ProjectError> {
    let has_extension = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    let target = if has_extension {
        path.to_path_buf()
    } else {
        let mut name = path.as_os_str().to_os_string();
        name.push(".json");
        let target = PathBuf::from(name);
        // 저장 대화상자는 확장자가 없는 이름으로만 덮어쓰기를 확인했다.
        if target.exists() {
            return Err(ProjectError::AlreadyExists(
                target.to_string_lossy().into_owned(),
            ));
        }
        target
    };
    write_atomic(&target, &to_json(project)).map_err(|source| io_error(&target, source))?;
    Ok(target)
}

fn parse_project(path: &Path) -> Result<Project, ProjectError> {
    #[derive(Deserialize)]
    struct Header {
        #[serde(rename = "videotoolProject")]
        version: u32,
    }

    let display = || path.to_string_lossy().into_owned();
    let invalid = |message: String| ProjectError::Invalid {
        path: display(),
        message,
    };

    let bytes = fs::read(path).map_err(|source| io_error(path, source))?;
    // 메모장에서 "UTF-8(BOM)"으로 저장한 파일도 읽는다.
    let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);

    let header: Header = serde_json::from_slice(json).map_err(|err| invalid(err.to_string()))?;
    if header.version > PROJECT_FORMAT_VERSION {
        return Err(ProjectError::NewerVersion(display()));
    }
    let project: Project = serde_json::from_slice(json).map_err(|err| invalid(err.to_string()))?;

    for (idx, cut) in project.cuts.iter().enumerate() {
        if cut.start_sec < 0.0 || cut.end_sec <= cut.start_sec {
            return Err(invalid(format!(
                "컷 #{}의 startSec은 0 이상이고 endSec보다 작아야 합니다.",
                idx + 1
            )));
        }
    }
    Ok(project)
}

/// 기록된 경로에 파일이 없으면 프로젝트 파일과 같은 폴더에서 같은 이름의 파일을 찾는다.
fn locate_source(recorded: &str, project_dir: &Path) -> Option<String> {
    let name = recorded.rsplit(['/', '\\']).next()?;
    [project_dir.join(recorded), project_dir.join(name)]
        .iter()
        .find(|path| path.is_file())
        .map(|path| canonical_local_path(path).to_string_lossy().into_owned())
}

/// `path`의 내용을 읽는다. 원본 파일은 `project_path`(없으면 `path`)가 있는 폴더에서도 찾는다.
fn load(path: &Path, project_path: Option<&Path>) -> Result<LoadedProject, ProjectError> {
    let mut project = parse_project(path)?;
    let dir = project_path.unwrap_or(path).parent().unwrap_or(Path::new(""));

    let mut missing_files = Vec::new();
    let files = project
        .media
        .iter_mut()
        .chain(project.cuts.iter_mut().map(|cut| &mut cut.file));
    for file in files {
        match locate_source(file, dir) {
            Some(found) => *file = found,
            None if missing_files.contains(file) => {}
            None => missing_files.push(file.clone()),
        }
    }

    Ok(LoadedProject {
        project,
        project_path: project_path.map(|path| path.to_string_lossy().into_owned()),
        missing_files,
    })
}

pub fn load_project(path: &Path) -> Result<LoadedProject, ProjectError> {
    load(path, Some(path))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AutosaveRecord {
    autosave_path: PathBuf,
    project_path: Option<PathBuf>,
}

/// 자동 저장 기록 파일은 그 작업을 하는 창이 열려 있는 동안 잠긴다.
/// 잠기지 않은 기록이 남아 있으면 그 창은 비정상 종료된 것이다.
struct ActiveAutosave {
    lock: File,
    record_path: PathBuf,
    record: AutosaveRecord,
}

impl ActiveAutosave {
    fn claim(record_path: PathBuf) -> Option<Self> {
        let mut lock = File::options()
            .read(true)
            .write(true)
            .open(&record_path)
            .ok()?;
        lock.try_lock().ok()?;
        let mut json = String::new();
        lock.read_to_string(&mut json).ok()?;
        Some(Self {
            record: serde_json::from_str(&json).ok()?,
            lock,
            record_path,
        })
    }

    fn delete(self) -> Result<(), ProjectError> {
        drop(self.lock);
        for path in [&self.record.autosave_path, &self.record_path] {
            match fs::remove_file(path) {
                Err(err) if err.kind() != ErrorKind::NotFound => return Err(io_error(path, err)),
                _ => {}
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoverableAutosave {
    pub id: String,
    pub project_path: Option<String>,
    pub saved_at_ms: u64,
}

pub struct AutosaveStore {
    dir: PathBuf,
    active: Mutex<Option<ActiveAutosave>>,
}

impl AutosaveStore {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            active: Mutex::new(None),
        }
    }

    /// 프로젝트 파일 옆에 저장하고, 저장한 적이 없거나 그 폴더에 쓸 수 없으면 앱 데이터 폴더에 저장한다.
    pub fn write(
        &self,
        project: &Project,
        project_path: Option<&Path>,
    ) -> Result<(), ProjectError> {
        let json = to_json(project);
        let mut active = self.active.lock().expect("autosave mutex poisoned");
        if let Some(current) = active.as_ref() {
            if write_atomic(&current.record.autosave_path, &json).is_ok() {
                return Ok(());
            }
            // 더 이상 쓸 수 없는 위치의 파일은 복구할 수 있게 남겨 두고 새로 저장한다.
            *active = None;
        }

        let id = Uuid::new_v4().to_string();
        let beside = project_path.map(|path| {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            path.with_file_name(format!("{stem}.autosave-{}.json", &id[..8]))
        });
        let autosave_path = match beside {
            Some(path) if write_atomic(&path, &json).is_ok() => path,
            _ => {
                let path = self.dir.join(format!("{id}.json"));
                write_atomic(&path, &json).map_err(|source| io_error(&path, source))?;
                path
            }
        };

        let record = AutosaveRecord {
            autosave_path,
            project_path: project_path.map(Path::to_path_buf),
        };
        let record_path = self.dir.join(format!("{id}.record"));
        let locked = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&record_path)
            .and_then(|mut lock| {
                lock.lock()?;
                lock.write_all(&serde_json::to_vec(&record)?)?;
                Ok(lock)
            });
        match locked {
            Ok(lock) => {
                *active = Some(ActiveAutosave {
                    lock,
                    record_path,
                    record,
                });
                Ok(())
            }
            Err(source) => {
                let _ = fs::remove_file(&record.autosave_path);
                Err(io_error(&record_path, source))
            }
        }
    }

    /// 이 창의 자동 저장 파일을 지운다. 저장했거나 사용자가 변경을 버리기로 한 뒤에만 호출한다.
    pub fn discard(&self) -> Result<(), ProjectError> {
        let active = self.active.lock().expect("autosave mutex poisoned").take();
        active.map_or(Ok(()), ActiveAutosave::delete)
    }

    pub fn list_recoverable(&self) -> Vec<RecoverableAutosave> {
        let mut found: Vec<_> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let id = path.file_name()?.to_str()?.strip_suffix(".record")?.to_string();
                let claimed = ActiveAutosave::claim(path)?;
                let metadata = fs::metadata(&claimed.record.autosave_path).ok()?;
                Some(RecoverableAutosave {
                    id,
                    project_path: claimed
                        .record
                        .project_path
                        .map(|path| path.to_string_lossy().into_owned()),
                    saved_at_ms: crate::media::file_modified_epoch_ms(&metadata) as u64,
                })
            })
            .collect();
        found.sort_by_key(|item| std::cmp::Reverse(item.saved_at_ms));
        found
    }

    fn claim(&self, id: &str) -> Result<ActiveAutosave, ProjectError> {
        Uuid::parse_str(id)
            .ok()
            .and_then(|_| ActiveAutosave::claim(self.dir.join(format!("{id}.record"))))
            .ok_or(ProjectError::AutosaveUnavailable)
    }

    /// 자동 저장 파일을 읽고, 저장하거나 버릴 때까지 이 창의 자동 저장 파일로 이어서 사용한다.
    pub fn recover(&self, id: &str) -> Result<LoadedProject, ProjectError> {
        let claimed = self.claim(id)?;
        let loaded = load(
            &claimed.record.autosave_path,
            claimed.record.project_path.as_deref(),
        )?;
        self.discard()?;
        *self.active.lock().expect("autosave mutex poisoned") = Some(claimed);
        Ok(loaded)
    }

    pub fn delete(&self, id: &str) -> Result<(), ProjectError> {
        self.claim(id)?.delete()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample(media: &Path) -> Project {
        let file = canonical_local_path(media).to_string_lossy().into_owned();
        Project {
            version: PROJECT_FORMAT_VERSION,
            media: vec![file.clone()],
            cuts: vec![
                ProjectCut {
                    file: file.clone(),
                    start_sec: 10.010_000_000_000_002,
                    end_sec: 14_400.123_456_789_012,
                },
                ProjectCut {
                    file,
                    start_sec: 0.0,
                    end_sec: 0.1 + 0.2,
                },
            ],
            subtitles: Some(ProjectSubtitles {
                source_path: Some("C:\\영상\\talk.srt".to_string()),
                translation_language: Some("ko".to_string()),
                segments: vec![
                    ProjectSubtitle {
                        start_ms: 1_000,
                        end_ms: 2_500,
                        original: Some("Hello\n\"world\"".to_string()),
                        translation: Some("안녕\n세계".to_string()),
                    },
                    ProjectSubtitle {
                        start_ms: 3_000,
                        end_ms: 4_000,
                        original: Some(String::new()),
                        translation: None,
                    },
                ],
            }),
        }
    }

    fn write_media(dir: &Path) -> PathBuf {
        let media = dir.join("원본 영상.mp4");
        fs::write(&media, b"video").expect("write media");
        media
    }

    #[test]
    fn saved_project_is_restored_exactly() {
        let temp = TempDir::new().expect("temp dir");
        let project = sample(&write_media(temp.path()));

        let saved = save_project(&temp.path().join("작업"), &project).expect("save");
        assert_eq!(saved, temp.path().join("작업.json"));

        let loaded = load_project(&saved).expect("load");
        assert_eq!(loaded.project, project);
        assert_eq!(loaded.project_path.as_deref(), saved.to_str());
        assert!(loaded.missing_files.is_empty());
        // 임시 파일이 남지 않는다.
        assert_eq!(fs::read_dir(temp.path()).expect("read dir").count(), 2);
    }

    /// 같은 파일을 프런트엔드 테스트(Project.test.tsx)에서도 읽어 두 쪽의 형식이 같은지 확인한다.
    #[test]
    fn file_format_matches_the_shared_fixture() {
        let fixture = include_str!("../tests/fixtures/project.json").replace("\r\n", "\n");
        let project: Project = serde_json::from_str(&fixture).expect("parse fixture");
        assert_eq!(String::from_utf8(to_json(&project)).expect("utf-8"), fixture);
    }

    #[test]
    fn appended_extension_never_overwrites_an_existing_file() {
        let temp = TempDir::new().expect("temp dir");
        fs::write(temp.path().join("a.json"), b"keep").expect("write");
        let result = save_project(&temp.path().join("a"), &sample(&write_media(temp.path())));
        assert!(matches!(result, Err(ProjectError::AlreadyExists(_))));
        assert_eq!(fs::read(temp.path().join("a.json")).expect("read"), b"keep");
    }

    #[test]
    fn reads_a_file_edited_in_notepad_and_explains_mistakes() {
        let temp = TempDir::new().expect("temp dir");
        let path = temp.path().join("edited.json");
        let load_text = |text: &str| {
            fs::write(&path, text).expect("write");
            load_project(&path)
        };

        // 이전 형식처럼 항목이 빠져 있어도, BOM과 CRLF가 있어도 열린다.
        let minimal = load_text("\u{feff}{\r\n  \"videotoolProject\": 1\r\n}").expect("load");
        assert!(minimal.project.cuts.is_empty() && minimal.project.subtitles.is_none());

        let message = |text: &str| load_text(text).expect_err("must fail").to_string();
        assert!(message("{\n  \"videotoolProject\": 1,\n  oops\n}").contains("line 3"));
        assert!(message("{\"name\": \"package\"}").contains("videotoolProject"));
        assert!(message(
            r#"{"videotoolProject": 1, "cuts": [{"file": "a.mp4", "startSec": 5, "endSec": 5}]}"#
        )
        .contains("컷 #1"));
        assert!(matches!(
            load_text(r#"{"videotoolProject": 2, "cuts": "new schema"}"#),
            Err(ProjectError::NewerVersion(_))
        ));
    }

    #[test]
    fn missing_sources_are_reported_and_moved_sources_are_found_beside_the_project() {
        let temp = TempDir::new().expect("temp dir");
        let media = write_media(temp.path());
        let mut project = sample(&media);
        // 다른 OS에서 저장한 경로
        project.cuts[0].file = "D:\\old\\원본 영상.mp4".to_string();
        project.media.push("/mnt/gone/lost.mkv".to_string());
        project.cuts[1].file = "/mnt/gone/lost.mkv".to_string();
        let path = save_project(&temp.path().join("p.json"), &project).expect("save");

        let loaded = load_project(&path).expect("load");
        assert_eq!(loaded.missing_files, ["/mnt/gone/lost.mkv"]);
        assert_eq!(loaded.project.cuts[0].file, project.media[0]);
        assert_eq!(loaded.project.cuts[1], project.cuts[1]);
        assert_eq!(loaded.project.subtitles, project.subtitles);
    }

    #[test]
    fn autosave_is_offered_only_after_the_window_that_wrote_it_is_gone() {
        let temp = TempDir::new().expect("temp dir");
        let dir = temp.path().join("autosave");
        fs::create_dir(&dir).expect("autosave dir");
        let mut project = sample(&write_media(temp.path()));
        let project_path = temp.path().join("p.json");
        fs::write(&project_path, b"saved by user").expect("write project");

        let first = AutosaveStore::new(dir.clone());
        first.write(&project, Some(&project_path)).expect("write");
        project.cuts.pop();
        first.write(&project, Some(&project_path)).expect("rewrite");

        let second = AutosaveStore::new(dir.clone());
        assert!(second.list_recoverable().is_empty());
        assert!(first.list_recoverable().is_empty());

        // 저장·정상 종료 없이 창이 사라지면 잠금만 풀린다.
        drop(first);
        let found = second.list_recoverable();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].project_path.as_deref(), project_path.to_str());

        let recovered = second.recover(&found[0].id).expect("recover");
        assert_eq!(recovered.project, project);
        assert_eq!(recovered.project_path.as_deref(), project_path.to_str());
        assert_eq!(fs::read(&project_path).expect("read"), b"saved by user");

        // 복구한 뒤 다시 비정상 종료되어도 자동 저장 파일은 남아 있다.
        drop(second);
        let third = AutosaveStore::new(dir.clone());
        let id = third.list_recoverable()[0].id.clone();
        third.recover(&id).expect("recover again");
        third.discard().expect("discard");
        assert_eq!(fs::read_dir(&dir).expect("read dir").count(), 0);
        // 사용자의 프로젝트 파일과 원본 영상만 남는다(+ autosave 폴더).
        assert_eq!(fs::read_dir(temp.path()).expect("read dir").count(), 3);
        assert!(matches!(
            third.recover(&id),
            Err(ProjectError::AutosaveUnavailable)
        ));
    }

    #[test]
    fn unsaved_work_and_unwritable_folders_use_the_app_data_folder() {
        let temp = TempDir::new().expect("temp dir");
        let project = sample(&write_media(temp.path()));
        let unplugged = temp.path().join("unplugged").join("p.json");

        for project_path in [None, Some(unplugged.as_path())] {
            let dir = temp.path().join(Uuid::new_v4().to_string());
            fs::create_dir(&dir).expect("autosave dir");
            let store = AutosaveStore::new(dir.clone());
            store.write(&project, project_path).expect("write");
            assert_eq!(fs::read_dir(&dir).expect("read dir").count(), 2);

            drop(store);
            let store = AutosaveStore::new(dir.clone());
            let id = store.list_recoverable()[0].id.clone();
            store.delete(&id).expect("delete");
            assert_eq!(fs::read_dir(&dir).expect("read dir").count(), 0);
        }
    }
}
