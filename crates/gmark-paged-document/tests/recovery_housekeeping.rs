// @author kongweiguang

//! Housekeeping regression tests for paged recovery directories:
//! - `.large-journal.retired` and orphan `.large-journal.suppressed` swept on startup scan;
//! - `.large-journal.invalid` older than 7 days expired on startup scan.

use std::fs::{self, OpenOptions};
use std::time::{Duration, SystemTime};

use gmark_paged_document::list_paged_recovery_journals;

#[test]
fn list_paged_recovery_journals_sweeps_retired_orphan_suppressed_and_expired_invalid() {
    let dir = tempfile::tempdir().expect("tempdir");
    let recovery_dir = dir.path();

    let retired = recovery_dir.join("stale.large-journal.retired");
    fs::write(&retired, b"retired").expect("write retired");

    let orphan_suppressed = recovery_dir.join("orphan.large-journal.suppressed");
    fs::write(&orphan_suppressed, b"gmark-recovery-suppressed-v1\n").expect("write suppressed");

    let old_invalid = recovery_dir.join("old.large-journal.invalid");
    fs::write(&old_invalid, b"broken").expect("write old invalid");
    let ten_days_ago = SystemTime::now() - Duration::from_secs(10 * 24 * 60 * 60);
    OpenOptions::new()
        .write(true)
        .open(&old_invalid)
        .expect("open old invalid")
        .set_modified(ten_days_ago)
        .expect("set mtime");

    let fresh_invalid = recovery_dir.join("fresh.large-journal.invalid");
    fs::write(&fresh_invalid, b"fresh").expect("write fresh invalid");

    let journals = list_paged_recovery_journals(recovery_dir).expect("list");
    assert!(journals.is_empty());
    assert!(!retired.exists(), ".large-journal.retired must be swept");
    assert!(
        !orphan_suppressed.exists(),
        "orphan .large-journal.suppressed must be swept"
    );
    assert!(
        !old_invalid.exists(),
        ".large-journal.invalid older than 7 days must be swept"
    );
    assert!(
        fresh_invalid.exists(),
        "recent .large-journal.invalid must be retained"
    );
}
