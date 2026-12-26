use crate::commands::IpcResponse;
use crate::subtitle::{
    export_srt_file, import_srt_file, SubtitleDocument, SubtitleError, SubtitleExportResult,
    SubtitleSegment,
};
use serde::Serialize;
use std::path::PathBuf;

fn map_subtitle_error<T: Serialize>(err: SubtitleError) -> IpcResponse<T> {
    let code = match &err {
        SubtitleError::FileNotFound(_) => "SUBTITLE_FILE_NOT_FOUND",
        SubtitleError::UnsupportedFormat(_) => "SUBTITLE_UNSUPPORTED_FORMAT",
        SubtitleError::InvalidUtf8(_) => "SUBTITLE_INVALID_UTF8",
        SubtitleError::ParseError { .. } => "SUBTITLE_PARSE_FAILED",
        SubtitleError::EmptySubtitles => "SUBTITLE_EMPTY",
        SubtitleError::ValidationError { .. } => "SUBTITLE_VALIDATION_FAILED",
        SubtitleError::AlreadyExists(_) => "SUBTITLE_ALREADY_EXISTS",
        SubtitleError::Io { .. } => "SUBTITLE_IO_FAILED",
    };
    IpcResponse::err(code, err.to_string(), None)
}

#[tauri::command]
pub fn import_subtitle_file(path: String) -> IpcResponse<SubtitleDocument> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return IpcResponse::err(
            "SUBTITLE_INVALID_PATH",
            "불러올 자막 파일 경로를 선택해 주세요.",
            None,
        );
    }

    match import_srt_file(&PathBuf::from(trimmed)) {
        Ok(doc) => IpcResponse::ok(doc),
        Err(err) => map_subtitle_error(err),
    }
}

#[tauri::command]
pub fn export_subtitle_file(
    path: String,
    segments: Vec<SubtitleSegment>,
    utf8_bom: bool,
) -> IpcResponse<SubtitleExportResult> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return IpcResponse::err(
            "SUBTITLE_INVALID_PATH",
            "저장할 자막 파일 경로를 선택해 주세요.",
            None,
        );
    }

    match export_srt_file(&PathBuf::from(trimmed), &segments, utf8_bom) {
        Ok(result) => IpcResponse::ok(result),
        Err(err) => map_subtitle_error(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn ipc_commands_round_trip_and_return_structured_errors() {
        let empty_res = import_subtitle_file("   ".to_string());
        assert!(!empty_res.ok);
        assert_eq!(empty_res.error.unwrap().code, "SUBTITLE_INVALID_PATH");

        let dir = TempDir::new().expect("temp dir");
        let export_path = dir.path().join("ipc_test.srt");
        let segments = vec![SubtitleSegment {
            id: "sub-1".to_string(),
            start_ms: 500,
            end_ms: 2_250,
            text: "IPC 자막 테스트\n둘째 줄".to_string(),
        }];

        let exported = export_subtitle_file(
            export_path.to_string_lossy().into_owned(),
            segments.clone(),
            false,
        );
        assert!(exported.ok);
        let export_data = exported.data.unwrap();
        assert_eq!(export_data.encoding, "utf-8");
        assert_eq!(export_data.segment_count, 1);

        let imported = import_subtitle_file(export_data.path);
        assert!(imported.ok);
        assert_eq!(imported.data.unwrap().segments, segments);
    }
}
