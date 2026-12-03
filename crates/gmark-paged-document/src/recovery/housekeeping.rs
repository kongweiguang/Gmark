// @author kongweiguang

//! Startup housekeeping and bounded-capacity protection for paged recovery directories.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Quarantined `.large-journal.invalid` files older than 7 days are automatically swept on startup.
pub(crate) const PAGED_INVALID_ARTIFACT_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Maximum number of `.large-journal.invalid` files retained in `recovery/`.
pub(crate) const MAX_PAGED_INVALID_FILES: usize = 64;
/// Upper bound on live `.large-journal` files scanned on startup.
pub(crate) const MAX_LIVE_PAGED_JOURNALS: usize = 128;

/// Cleans `.large-journal.retired` leftovers, orphan `.large-journal.suppressed` markers,
/// and expired `.large-journal.invalid` files while bounding quarantine count.
pub(crate) fn sweep_paged_recovery_dir(recovery_dir: &Path) {
    let now = SystemTime::now();
    let Ok(entries) = fs::read_dir(recovery_dir) else {
        return;
    };
    let mut invalid_files: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if name.ends_with(".large-journal.retired") {
            let _ = fs::remove_file(&path);
            continue;
        }
        if let Some(journal_name) = name.strip_suffix(".suppressed")
            && journal_name.ends_with(".large-journal")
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
        if name.ends_with(".large-journal.invalid") {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let modified = meta.modified().unwrap_or(now);
            let expired = now
                .duration_since(modified)
                .is_ok_and(|age| age > PAGED_INVALID_ARTIFACT_MAX_AGE);
            if expired {
                let _ = fs::remove_file(&path);
            } else {
                invalid_files.push((modified, path));
            }
        }
    }

    if invalid_files.len() > MAX_PAGED_INVALID_FILES {
        invalid_files
            .sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
        let excess = invalid_files.len() - MAX_PAGED_INVALID_FILES;
        for (_, path) in invalid_files.into_iter().take(excess) {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Bounds scanned `.large-journal` files to `MAX_LIVE_PAGED_JOURNALS`, preferring newest files.
pub(crate) fn cap_live_paged_journals(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    if paths.len() <= MAX_LIVE_PAGED_JOURNALS {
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
        .take(MAX_LIVE_PAGED_JOURNALS)
        .map(|(_, path)| path)
        .collect();
    selected.sort();
    selected
}
