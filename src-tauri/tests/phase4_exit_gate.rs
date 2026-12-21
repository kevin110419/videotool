use sha2::{Digest, Sha256};
use std::fs;
use tempfile::TempDir;
use videotool_lib::subtitle::{
    export_srt_file, import_srt_file, SubtitleFormat, SubtitleSegment,
};

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[test]
fn phase4_exit_gate_srt_import_readonly_edit_export_and_lossless_roundtrip() {
    let temp = TempDir::new().expect("temp dir");
    let source_path = temp.path().join("original.srt");

    // UTF-8 BOM + CRLF + 다국어 + 멀티라인 + 타임코드 경계값 포함 원본 SRT
    let original_srt = concat!(
        "\u{FEFF}1\r\n",
        "00:00:00,000 --> 00:00:02,500\r\n",
        "안녕하세요, 첫 번째 자막입니다.\r\n",
        "멀티라인 두 번째 줄\r\n",
        "\r\n",
        "2\r\n",
        "00:00:02,500 --> 99:59:59,999\r\n",
        "Hello · 日本語 · 中文 · Español · 🎬\r\n",
    );
    fs::write(&source_path, original_srt.as_bytes()).expect("write original srt");
    let hash_before = sha256_bytes(&fs::read(&source_path).expect("read before"));

    // 1) 외부 자막 파일 불러오기 (비파괴 읽기 전용)
    let imported = import_srt_file(&source_path).expect("import original srt");
    assert_eq!(imported.format, SubtitleFormat::Srt);
    assert_eq!(imported.segments.len(), 2);
    assert_eq!(imported.segments[0].start_ms, 0);
    assert_eq!(imported.segments[0].end_ms, 2_500);
    assert_eq!(
        imported.segments[0].text,
        "안녕하세요, 첫 번째 자막입니다.\n멀티라인 두 번째 줄"
    );
    assert_eq!(imported.segments[1].start_ms, 2_500);
    assert_eq!(
        imported.segments[1].end_ms,
        (99 * 3600 + 59 * 60 + 59) * 1000 + 999
    );

    let hash_after = sha256_bytes(&fs::read(&source_path).expect("read after"));
    assert_eq!(hash_before, hash_after, "원본 외부 자막 파일은 변경되면 안 됩니다.");

    // 2) 텍스트 및 타임코드 수정 후 PRESET-02(SRT, UTF-8 BOM 없음)로 내보내기
    let mut edited: Vec<SubtitleSegment> = imported.segments;
    edited[0].start_ms = 250;
    edited[0].end_ms = 2_400;
    edited[0].text = "수정된 첫 번째 줄\n수정된 두 번째 줄".to_string();

    let exported_path = temp.path().join("exported.srt");
    let export_result = export_srt_file(&exported_path, &edited).expect("export edited srt");
    assert_eq!(export_result.format, SubtitleFormat::Srt);
    assert_eq!(export_result.encoding, "utf-8");
    assert_eq!(export_result.segment_count, 2);

    // 3) UTF-8 (BOM 없음) 및 SRT 규격 검증
    let exported_bytes = fs::read(&exported_path).expect("read exported bytes");
    assert!(
        !exported_bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
        "PRESET-02 규격에 따라 UTF-8 BOM이 없어야 합니다."
    );
    let exported_text = String::from_utf8(exported_bytes).expect("valid utf-8");
    assert!(exported_text.starts_with("1\n00:00:00,250 --> 00:00:02,400\n"));

    // 4) 재불러오기 시 데이터 손실 없음 검증
    let reimported = import_srt_file(&exported_path).expect("reimport exported srt");
    assert_eq!(reimported.segments, edited);
}
