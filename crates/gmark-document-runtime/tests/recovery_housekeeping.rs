// @author kongweiguang

//! Housekeeping regression tests for resident recovery directories:
//! - `.journal.retired` swept on startup scan;
//! - `.journal.invalid` older than 7 days expired while recent `< 7 days` retained;
//! - Quarantine count cap bounds `.journal.invalid` growth.

use std::fs::{self, OpenOptions};
use std::time::{Duration, SystemTime};

use gmark_document_core::{SourceAffinity, SourceSelection};
use gmark_document_runtime::{ResidentRecoveryJournal, load_resident_recovery_journals};

#[test]
fn startup_scan_sweeps_retired_and_expired_invalid_artifacts_while_keeping_fresh_ones() {
    let dir = tempfile::tempdir().expect("tempdir");
    let recovery_dir = dir.path();

    // Live journal remains intact.
    let mut live = ResidentRecoveryJournal::create(recovery_dir, None, "base").expect("create");
    live.record(
        "edited",
        SourceSelection::collapsed(6, SourceAffinity::After),
        "live",
    )
    .expect("record");

    // Leftover `.journal.retired` must be deleted on startup scan.
    let retired = recovery_dir.join("stale.journal.retired");
    fs::write(&retired, b"retired").expect("write retired");

    // Expired `.journal.invalid` (10 days old) must be deleted on startup scan.
    let old_invalid = recovery_dir.join("old.journal.invalid");
    fs::write(&old_invalid, b"broken-old").expect("write old invalid");
    let ten_days_ago = SystemTime::now() - Duration::from_secs(10 * 24 * 60 * 60);
    OpenOptions::new()
        .write(true)
        .open(&old_invalid)
        .expect("open old invalid")
        .set_modified(ten_days_ago)
        .expect("set old mtime");

    // Fresh `.journal.invalid` (just created) must be retained for inspection.
    let fresh_invalid = recovery_dir.join("fresh.journal.invalid");
    fs::write(&fresh_invalid, b"broken-fresh").expect("write fresh invalid");

    let recovered = load_resident_recovery_journals(recovery_dir).expect("scan");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].document.source, "edited");
    assert!(!retired.exists(), ".journal.retired must be swept on scan");
    assert!(
        !old_invalid.exists(),
        ".journal.invalid older than 7 days must be swept on scan"
    );
    assert!(
        fresh_invalid.exists(),
        "recent .journal.invalid (< 7 days) must be retained"
    );
}

#[test]
fn startup_scan_bounds_excess_quarantined_invalid_artifacts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let recovery_dir = dir.path();

    for index in 0..80 {
        let path = recovery_dir.join(format!("bad-{index:03}.journal.invalid"));
        fs::write(&path, b"corrupt").expect("write invalid");
    }

    let recovered = load_resident_recovery_journals(recovery_dir).expect("scan");
    assert!(recovered.is_empty());

    let remaining_invalid = fs::read_dir(recovery_dir)
        .expect("read dir")
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .ends_with(".journal.invalid")
        })
        .count();
    assert!(
        remaining_invalid <= 64,
        "quarantined .journal.invalid count must be bounded to <= 64, got {remaining_invalid}"
    );
}
