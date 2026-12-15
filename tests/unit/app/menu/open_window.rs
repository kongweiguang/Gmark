// @author kongweiguang

use super::{
    prepare_recovered_document, recovered_paged_base_changed_notice,
    recovered_unknown_encoding_notice,
};
use crate::app::document_service::DocumentService;
use crate::recovery::{RecoveryJournal, RecoverySelection, load_recovery_documents};
use gmark_document::SourceDocument;
use gmark_document_core::{SourceSelection, TextEncoding};
use gmark_paged_document::ProbeOptions;
use std::path::Path;

/// 恢复编码只能在原文件基线指纹一致且探测结果一致时沿用；
/// 文件变化后必须降级为另存并给出明确提示，禁止默认 UTF-8 覆盖。
#[test]
fn recovered_legacy_encoding_is_probed_and_changed_file_degrades_to_save_as() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("legacy.md");
    // GBK "中文\n"
    std::fs::write(&path, b"\xd6\xd0\xce\xc4\n").expect("write legacy fixture");
    let text = "中文\n";
    let format = SourceDocument::new(text).source_format();
    let recovery_dir = dir.path().join("recovery");
    let mut journal = RecoveryJournal::create_formatted(
        &recovery_dir,
        Some(path.clone()),
        "旧内容\n".to_owned(),
        format.clone(),
    )
    .expect("create recovery journal");
    journal
        .record_formatted(
            text,
            format,
            RecoverySelection::from_source_selection(SourceSelection::default()),
            "live",
        )
        .expect("record recovery journal");
    drop(journal);
    let recovered = load_recovery_documents(&recovery_dir)
        .expect("load recovery")
        .pop()
        .expect("recovered document");
    assert!(recovered.original_file_matches_base());

    let prepared = prepare_recovered_document(DocumentService::new(), recovered.clone())
        .expect("prepare legacy recovery");
    assert!(!prepared.force_save_as);
    let expected = gmark_paged_document::probe_file(&path, ProbeOptions::default())
        .expect("probe legacy file")
        .encoding;
    assert!(matches!(&expected, TextEncoding::Legacy(_)));
    assert_eq!(prepared.shared.text_encoding, expected);
    assert!(
        gmark_application::workflows::EncodingConversionGate::requires_confirmation(
            &prepared.shared.text_encoding
        )
    );

    std::fs::write(&path, b"changed\n").expect("change original file");
    let degraded = prepare_recovered_document(DocumentService::new(), recovered)
        .expect("prepare unknown encoding recovery");
    assert!(degraded.force_save_as);
    assert_eq!(
        degraded.shared.text_encoding,
        TextEncoding::Utf8 { bom: false }
    );
    let notice = recovered_unknown_encoding_notice(Some(&path), true);
    assert!(notice.contains("另存"), "notice={notice}");
    assert!(notice.contains("编码"), "notice={notice}");
}

/// 大文件恢复基线变化后必须明确告警并保留日志，禁止把当前磁盘副本冒充恢复数据。
#[test]
fn paged_base_changed_notice_names_retained_journal_without_fake_recovery() {
    let path = Path::new("C:/docs/large.txt");
    let journal = Path::new("C:/recovery/large.large-journal");
    let zh = recovered_paged_base_changed_notice(path, journal, true);
    assert!(zh.contains("无法安全重建"), "notice={zh}");
    assert!(zh.contains("保留"), "notice={zh}");
    assert!(zh.contains("未作为恢复内容打开"), "notice={zh}");
    assert!(zh.contains("large.large-journal"), "notice={zh}");
    let en = recovered_paged_base_changed_notice(path, journal, false);
    assert!(en.contains("preserved"), "notice={en}");
    assert!(
        en.contains("not opened as recovered content"),
        "notice={en}"
    );
    assert!(en.contains("large.large-journal"), "notice={en}");
}
