// @author kongweiguang

//! Paged 崩溃恢复多 edit 原子批次回归测试：
//! - 验证 `RecoveryBackend::record` 记录多 edit `Transaction`（如巨型文件 `replace_all`）后，
//!   后续单点编辑在崩溃重放时偏移 100% 一致，且 `replace_all` 维持单步 Undo；
//! - 验证中途截断的 `BatchReplaceItem` 日志以 `TruncatedTail` 安全收尾而不半量损坏文档。

use std::fs::{self, OpenOptions};
use std::io::Write as _;

use gmark_document_core::{
    DocumentRevision, DocumentViewId, RecoveryAction, RecoveryBackend, RecoveryRecord, SourceEdit,
    TextEncoding, Transaction,
};
use gmark_paged_document::{
    FileSource, PagedRecoveryJournal, PagedRecoveryReadStatus, replay_paged_recovery,
};
use tempfile::TempDir;

#[test]
fn paged_recovery_replays_multi_edit_batch_with_subsequent_edits_and_single_undo() {
    let dir = TempDir::new().expect("tempdir");
    let source_path = dir.path().join("batch-recovery.txt");
    let initial = "alpha foo beta foo gamma foo delta\n";
    fs::write(&source_path, initial).expect("write source");

    let source = FileSource::open(&source_path).expect("open source");
    let mut journal = PagedRecoveryJournal::create(
        dir.path().join("recovery"),
        &source,
        TextEncoding::Utf8 { bom: false },
    )
    .expect("create journal");

    // 1. 同一基线下的 3 处不相交替换（长度变化：3 -> 5 字节），模拟巨型文件 replace_all。
    let batch = Transaction::new(
        DocumentRevision(0),
        vec![
            SourceEdit::new(6..9, "BAR11"),
            SourceEdit::new(15..18, "BAR22"),
            SourceEdit::new(25..28, "BAR33"),
        ],
    );
    RecoveryBackend::record(
        &mut journal,
        &RecoveryRecord {
            view_id: DocumentViewId::new("source"),
            action: RecoveryAction::Transaction(batch),
            selection: None,
        },
    )
    .expect("record multi-edit batch");

    // 2. 在替换后的新偏移（末尾 delta -> OMEGA）再写入一次单点编辑，检验偏移完全同步。
    let after_batch = "alpha BAR11 beta BAR22 gamma BAR33 delta\n";
    let delta_start = after_batch.find("delta").expect("delta offset") as u64;
    let follow_up = Transaction::new(
        DocumentRevision(1),
        vec![SourceEdit::new(delta_start..(delta_start + 5), "OMEGA")],
    );
    RecoveryBackend::record(
        &mut journal,
        &RecoveryRecord {
            view_id: DocumentViewId::new("source"),
            action: RecoveryAction::Transaction(follow_up),
            selection: None,
        },
    )
    .expect("record follow-up edit");

    let mut recovered = replay_paged_recovery(journal.path()).expect("replay batch journal");
    assert_eq!(recovered.read_status, PagedRecoveryReadStatus::Complete);
    let len = recovered.document.len();
    let final_text =
        String::from_utf8(recovered.document.read_range(0..len).expect("read")).expect("utf8");
    assert_eq!(final_text, "alpha BAR11 beta BAR22 gamma BAR33 OMEGA\n");

    // 第一次 Undo 撤销后续单点编辑。
    assert!(recovered.document.undo());
    let len = recovered.document.len();
    let after_first_undo =
        String::from_utf8(recovered.document.read_range(0..len).expect("read")).expect("utf8");
    assert_eq!(after_first_undo, after_batch);

    // 第二次 Undo 一次性撤销整批 3 处替换（单步原子 Undo）。
    assert!(recovered.document.undo());
    let len = recovered.document.len();
    let after_second_undo =
        String::from_utf8(recovered.document.read_range(0..len).expect("read")).expect("utf8");
    assert_eq!(after_second_undo, initial);
}

#[test]
fn paged_recovery_drops_truncated_multi_edit_batch_atomically() {
    let dir = TempDir::new().expect("tempdir");
    let source_path = dir.path().join("truncated-batch.txt");
    let initial = "one two three four\n";
    fs::write(&source_path, initial).expect("write source");

    let source = FileSource::open(&source_path).expect("open source");
    let mut journal = PagedRecoveryJournal::create(
        dir.path().join("recovery"),
        &source,
        TextEncoding::Utf8 { bom: false },
    )
    .expect("create journal");

    // 先写入一个完整单点编辑，再写入一个多 edit 批次并截断尾部 8 字节。
    RecoveryBackend::record(
        &mut journal,
        &RecoveryRecord {
            view_id: DocumentViewId::new("source"),
            action: RecoveryAction::Transaction(Transaction::new(
                DocumentRevision(0),
                vec![SourceEdit::new(0..3, "ONE")],
            )),
            selection: None,
        },
    )
    .expect("record first edit");

    RecoveryBackend::record(
        &mut journal,
        &RecoveryRecord {
            view_id: DocumentViewId::new("source"),
            action: RecoveryAction::Transaction(Transaction::new(
                DocumentRevision(1),
                vec![
                    SourceEdit::new(4..7, "TWO"),
                    SourceEdit::new(8..13, "THREE"),
                ],
            )),
            selection: None,
        },
    )
    .expect("record batch edit");

    let full_len = fs::metadata(journal.path()).expect("metadata").len();
    let file = OpenOptions::new()
        .write(true)
        .open(journal.path())
        .expect("open journal");
    file.set_len(full_len.saturating_sub(8))
        .expect("truncate tail");
    file.sync_all().expect("sync truncated journal");
    drop(file);

    // 也验证追加零碎垃圾字节仍被归类为 TruncatedTail。
    let mut append = OpenOptions::new()
        .append(true)
        .open(journal.path())
        .expect("open for noise");
    append.write_all(&[0xDE, 0xAD]).expect("write noise");
    drop(append);

    let recovered = replay_paged_recovery(journal.path()).expect("replay truncated journal");
    assert_eq!(
        recovered.read_status,
        PagedRecoveryReadStatus::TruncatedTail
    );
    let len = recovered.document.len();
    let text =
        String::from_utf8(recovered.document.read_range(0..len).expect("read")).expect("utf8");
    assert_eq!(
        text, "ONE two three four\n",
        "incomplete multi-edit batch must not partially mutate document"
    );
}

#[test]
fn paged_recovery_auto_chunks_oversized_batch_edits_with_utf8_boundaries() {
    let dir = TempDir::new().expect("tempdir");
    let source_path = dir.path().join("oversized-batch.txt");
    let initial = "HEAD----MID----TAIL\n";
    fs::write(&source_path, initial).expect("write source");

    let source = FileSource::open(&source_path).expect("open source");
    let mut journal = PagedRecoveryJournal::create(
        dir.path().join("recovery"),
        &source,
        TextEncoding::Utf8 { bom: false },
    )
    .expect("create journal");

    // 替换文本超过单块 256 KiB 且使用 3 字节中文字符，验证分块严格对齐 UTF-8 边界。
    let big_cjk = "中".repeat(120_000);
    assert!(big_cjk.len() > 256 * 1024);
    let batch = Transaction::new(
        DocumentRevision(0),
        vec![
            SourceEdit::new(4..8, big_cjk.as_str()),
            SourceEdit::new(11..15, "TAIL_EDIT"),
        ],
    );
    RecoveryBackend::record(
        &mut journal,
        &RecoveryRecord {
            view_id: DocumentViewId::new("source"),
            action: RecoveryAction::Transaction(batch),
            selection: None,
        },
    )
    .expect("oversized batch edit must auto-chunk instead of failing");

    let mut recovered = replay_paged_recovery(journal.path()).expect("replay oversized batch");
    assert_eq!(recovered.read_status, PagedRecoveryReadStatus::Complete);
    let len = recovered.document.len();
    let final_text =
        String::from_utf8(recovered.document.read_range(0..len).expect("read")).expect("utf8");
    assert_eq!(final_text, format!("HEAD{big_cjk}MIDTAIL_EDITTAIL\n"));

    assert!(recovered.document.undo());
    let len = recovered.document.len();
    let undone_text =
        String::from_utf8(recovered.document.read_range(0..len).expect("read")).expect("utf8");
    assert_eq!(undone_text, initial);
}
