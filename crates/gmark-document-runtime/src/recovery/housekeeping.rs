// @author kongweiguang

//! Startup housekeeping and bounded-capacity protection for resident recovery directories.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Quarantined `.journal.invalid` files older than 7 days are automatically swept on startup.
pub(crate) const INVALID_ARTIFACT_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Maximum number of `.journal.invalid` quarantine files retained in `recovery/`.
pub(crate) const MAX_QUARANTINED_INVALID_FILES: usize = 64;
/// Maximum total byte footprint allowed for quarantined `.journal.invalid` files.
pub(crate) const MAX_QUARANTINED_INVALID_BYTES: u64 = 64 * 1024 * 1024;
/// Upper bound on live `.journal` files replayed during a single startup scan.
pub(crate) const MAX_LIVE_RECOVERY_JOURNALS: usize = 128;

/// Removes leftover `.journal.retired` files, cleans orphan `.journal.suppressed` markers,
/// expires `.journal.invalid` files older than 7 days, and bounds quarantine count/bytes.
pub(crate) fn sweep_resident_recovery_dir(recovery_dir: &Path) {
    sweep_resident_recovery_dir_with_policy(
        recovery_dir,
        SystemTime::now(),
        INVALID_ARTIFACT_MAX_AGE,
        MAX_QUARANTINED_INVALID_FILES,
        MAX_QUARANTINED_INVALID_BYTES,
    );
}

/// Best-effort sweep of `.journal.retired` leftovers when initializing a new journal.
pub(crate) fn sweep_retired_resident_journals(recovery_dir: &Path) {
    let Ok(entries) = fs::read_dir(recovery_dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".journal.retired"))
        {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Limits live `.journal` paths to `MAX_LIVE_RECOVERY_JOURNALS`, keeping the newest files when
/// over capacity while preserving deterministic lexical order for the selected paths.
pub(crate) fn cap_live_recovery_journals(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    if paths.len() <= MAX_LIVE_RECOVERY_JOURNALS {
        paths.sort();
        return paths;
    }
    let mut ranked: Vec<(SystemTime, PathBuf)> = paths
        .into_iter()
        .map(|path| {
            let modified = fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (modified, path)
        })
        .collect();
    ranked.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    let mut selected: Vec<PathBuf> = ranked
        .into_iter()
        .take(MAX_LIVE_RECOVERY_JOURNALS)
        .map(|(_, path)| path)
        .collect();
    selected.sort();
    selected
}

pub(crate) fn sweep_resident_recovery_dir_with_policy(
    recovery_dir: &Path,
    now: SystemTime,
    max_invalid_age: Duration,
    max_invalid_count: usize,
    max_invalid_bytes: u64,
) {
    let Ok(entries) = fs::read_dir(recovery_dir) else {
        return;
    };
    let mut invalid_files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if name.ends_with(".journal.retired") {
            let _ = fs::remove_file(&path);
            continue;
        }
        if let Some(journal_name) = name.strip_suffix(".suppressed")
            && journal_name.ends_with(".journal")
        {
            let paired_journal = path.with_file_name(journal_name);
            match fs::remove_file(&paired_journal) {
                Ok(()) => {
                    let _ = fs::remove_file(&path);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let _ = fs::remove_file(&path);
                }
                Err(_) => {}
            }
            continue;
        }
        if name.ends_with(".journal.invalid") {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let modified = meta.modified().unwrap_or(now);
            let expired = now
                .duration_since(modified)
                .is_ok_and(|age| age > max_invalid_age);
            if expired {
                let _ = fs::remove_file(&path);
            } else {
                invalid_files.push((modified, meta.len(), path));
            }
        }
    }

    if invalid_files.len() <= max_invalid_count
        && invalid_files
            .iter()
            .map(|(_, len, _)| *len)
            .sum::<u64>()
            <= max_invalid_bytes
    {
        return;
    }

    // Oldest quarantined files are pruned first until both count and byte budgets hold.
    invalid_files.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.2.cmp(&right.2)));
    let mut remaining_count = invalid_files.len();
    let mut remaining_bytes: u64 = invalid_files.iter().map(|(_, len, _)| *len).sum();
    for (_, len, path) in invalid_files {
        if remaining_count <= max_invalid_count && remaining_bytes <= max_invalid_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            remaining_count = remaining_count.saturating_sub(1);
            remaining_bytes = remaining_bytes.saturating_sub(len);
        }
    }
}
