// @author kongweiguang

//! Markdown 富媒体渲染器（LaTeX、Mermaid 与块级光标辅助）。

use std::fs;
use std::hash::Hasher;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

pub mod block;
pub mod latex;
pub mod layout_cache;
pub mod mermaid;

const FNV1A_128_OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV1A_128_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
const PRUNE_INTERVAL_WRITES: u64 = 32;
const STALE_TMP_AGE: Duration = Duration::from_secs(300);

static CACHE_TMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static CACHE_WRITE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Deterministic 128-bit FNV-1a hasher used for on-disk SVG cache keys so
/// filenames stay stable across Rust versions, processes, and platforms.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StableHasher {
    state: u128,
}

impl Default for StableHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl StableHasher {
    #[must_use]
    pub(crate) const fn new() -> Self {
        Self {
            state: FNV1A_128_OFFSET_BASIS,
        }
    }

    #[must_use]
    pub(crate) fn finish_hex(&self) -> String {
        format!("{:032x}", self.state)
    }
}

impl Hasher for StableHasher {
    fn write(&mut self, bytes: &[u8]) {
        let mut state = self.state;
        for &byte in bytes {
            state ^= u128::from(byte);
            state = state.wrapping_mul(FNV1A_128_PRIME);
        }
        self.state = state;
    }

    fn finish(&self) -> u64 {
        let folded = self.state ^ (self.state >> 64);
        folded as u64
    }
}

/// Resolves a deterministic, bounded fallback cache directory under the OS
/// temp root without leaking a process-static `TempDir` handle.
pub(crate) fn bounded_temp_cache_dir(kind: &str) -> anyhow::Result<PathBuf> {
    let dir = std::env::temp_dir().join("gmark-cache").join(kind);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Writes an SVG cache entry atomically via a sibling temp file and rename,
/// then periodically prunes old files to enforce count and byte bounds.
pub(crate) fn write_cache_file_atomic(
    path: &Path,
    content: &str,
    max_files: usize,
    max_bytes: u64,
) -> anyhow::Result<()> {
    let Some(parent) = path.parent() else {
        fs::write(path, content)?;
        return Ok(());
    };
    fs::create_dir_all(parent)?;
    let seq = CACHE_TMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".tmp-{}-{seq}.svg", std::process::id()));
    fs::write(&tmp_path, content)?;
    let write_result = match fs::rename(&tmp_path, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&tmp_path);
            if path.exists() {
                Ok(())
            } else {
                Err(error.into())
            }
        }
    };
    if write_result.is_ok() {
        let write_count = CACHE_WRITE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        if write_count.is_multiple_of(PRUNE_INTERVAL_WRITES) {
            prune_svg_cache_dir(parent, max_files, max_bytes, Some(path));
        }
    }
    write_result
}

/// Removes stale temp files and evicts oldest `.svg` files until both file
/// count and total bytes fit within the configured bounds.
pub(crate) fn prune_svg_cache_dir(
    dir: &Path,
    max_files: usize,
    max_bytes: u64,
    keep_path: Option<&Path>,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let mut entries: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total_bytes: u64 = 0;

    for entry in read_dir.flatten() {
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if name.starts_with(".tmp-") {
            if now.duration_since(modified).unwrap_or_default() >= STALE_TMP_AGE {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        if !name.ends_with(".svg") {
            continue;
        }
        let len = metadata.len();
        total_bytes = total_bytes.saturating_add(len);
        entries.push((path, len, modified));
    }

    if entries.len() <= max_files && total_bytes <= max_bytes {
        return;
    }

    // Oldest mtime first so eviction preserves actively rendered diagrams.
    entries.sort_by_key(|(_, _, modified)| *modified);
    let mut remaining_files = entries.len();
    for (path, len, _) in entries {
        if remaining_files <= max_files && total_bytes <= max_bytes {
            break;
        }
        if keep_path.is_some_and(|keep| keep == path.as_path()) {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            remaining_files = remaining_files.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::hash::Hash;

    use super::*;

    #[test]
    fn stable_hasher_is_deterministic_across_instances() {
        let hash = |input: &str| {
            let mut h = StableHasher::new();
            input.hash(&mut h);
            h.finish_hex()
        };
        let a = hash("E = mc^2");
        let b = hash("E = mc^2");
        let c = hash("E = mc^3");
        assert_eq!(a.len(), 32);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn prune_svg_cache_dir_enforces_count_and_byte_limits() {
        let Ok(tmp) = tempfile::tempdir() else {
            return;
        };
        for i in 0..6 {
            let p = tmp.path().join(format!("{i}.svg"));
            let _ = fs::write(&p, "0123456789");
        }
        let keep = tmp.path().join("5.svg");
        prune_svg_cache_dir(tmp.path(), 3, 25, Some(&keep));
        let remaining: Vec<_> = fs::read_dir(tmp.path())
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        assert!(remaining.len() <= 2, "remaining={}", remaining.len());
        assert!(keep.exists());
    }
}
