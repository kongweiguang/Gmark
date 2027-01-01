// @author kongweiguang

//! Paged Regression Recovery Multiple Edits Atomic Batch Regression Testing:
//! - After verifying that the `RecoveryBackend::record` record supports multiple edits of
//!   `Transaction` (such as for large files like `replace_all`), subsequent single-edits show an
//!   offset of 100% during crash replay. Additionally, `replace_all` maintains single-step undo
//!   functionality.
//! - Verify the `BatchReplaceItem` logs that were truncated during processing, and ensure they are safely cleaned up with `TruncatedTail`, without damaging any documents in the process.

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

    // 1. Three non-intersecting replacements at the same baseline (length varies from 3 to 5 bytes). This simulates the behavior of giant files in the replace_all operation.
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

    // 2. After replacing the old offset with the new one (ending at OMEGA), perform another single-point edit to ensure that the offset is fully synchronized.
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

    // The first undo operation cancels any subsequent single-point edits.
    assert!(recovered.document.undo());
    let len = recovered.document.len();
    let after_first_undo =
        String::from_utf8(recovered.document.read_range(0..len).expect("read")).expect("utf8");
    assert_eq!(after_first_undo, after_batch);

    // The second undo operation undoes all three replacements in one go (single-step atomic undo).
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

    // First, write a single edit operation. Then, write multiple edit operations together, and truncate the last 8 bytes of the data.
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

    // It was also verified that even when additional fragmented bytes are added, they still remain classified as "TruncatedTail".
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

    // The replacement text exceeds 256 KiB per block and uses 3-byte Chinese characters. Ensure that the verification is strictly aligned with the UTF-8 boundaries of each block.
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
