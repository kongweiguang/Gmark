// @author kongweiguang

//! 链接补全视图侧有界缓存：复用工作区索引快照与明确目标标题读取结果。
//!
//! 缓存只保留单一最近工作区与单一最近目标文件，避免跨工作区/多窗口无限增长；
//! 每次命中都核对由根目录和文件集合派生的索引代次或文件元数据指纹，变化即重建。

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use crate::link_completion::{
    MAX_TARGET_HEADING_BYTES, MarkdownHeading, WorkspaceLinkIndex, read_target_headings_bounded,
    same_workspace_file_path,
};

struct CachedWorkspaceIndex {
    root: PathBuf,
    generation: u64,
    index: Arc<WorkspaceLinkIndex>,
}

struct CachedTargetHeadings {
    path: PathBuf,
    fingerprint: u64,
    headings: Vec<MarkdownHeading>,
}

thread_local! {
    static WORKSPACE_CACHE: RefCell<Option<CachedWorkspaceIndex>> = const { RefCell::new(None) };
    static TARGET_CACHE: RefCell<Option<CachedTargetHeadings>> = const { RefCell::new(None) };
}

/// 按当前工作区快照代次复用只读索引；快照变化时重建并淘汰旧快照。
pub(super) fn workspace_index(root: &Path, files: &[PathBuf]) -> Arc<WorkspaceLinkIndex> {
    let generation = WorkspaceLinkIndex::snapshot_generation(root, files);
    WORKSPACE_CACHE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(cached) = slot.as_ref()
            && cached.generation == generation
            && cached.root == root
        {
            return Arc::clone(&cached.index);
        }
        let index = Arc::new(WorkspaceLinkIndex::new(
            root.to_path_buf(),
            files.iter().cloned(),
        ));
        let generation = index.generation();
        *slot = Some(CachedWorkspaceIndex {
            root: root.to_path_buf(),
            generation,
            index: Arc::clone(&index),
        });
        index
    })
}

/// 计算当前工作区快照索引代次，供确认前与补全会话记录的代次比对。
pub(super) fn workspace_generation(root: &Path, files: &[PathBuf]) -> u64 {
    WorkspaceLinkIndex::snapshot_generation(root, files)
}

/// 读取明确目标文档标题：补全输入过程复用元数据相同的缓存，确认时强制重读校验锚点。
pub(super) fn target_headings(path: &Path, force_refresh: bool) -> Option<Vec<MarkdownHeading>> {
    let fingerprint = target_fingerprint(path)?;
    if !force_refresh {
        let cached = TARGET_CACHE.with(|cell| {
            cell.borrow()
                .as_ref()
                .filter(|cached| {
                    same_workspace_file_path(&cached.path, path)
                        && cached.fingerprint == fingerprint
                })
                .map(|cached| cached.headings.clone())
        });
        if let Some(headings) = cached {
            return Some(headings);
        }
    }
    let headings = match read_target_headings_bounded(path, MAX_TARGET_HEADING_BYTES) {
        Ok(headings) => headings,
        Err(_) => {
            TARGET_CACHE.with(|cell| {
                *cell.borrow_mut() = None;
            });
            return None;
        }
    };
    TARGET_CACHE.with(|cell| {
        *cell.borrow_mut() = Some(CachedTargetHeadings {
            path: path.to_path_buf(),
            fingerprint,
            headings: headings.clone(),
        });
    });
    Some(headings)
}

/// 由路径、长度与修改时间生成目标文件指纹；元数据不可读时返回 `None`，不缓存失败读取。
fn target_fingerprint(path: &Path) -> Option<u64> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let mut hash = 0xcbf29ce484222325u64;
    for byte in path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    for byte in metadata.len().to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    for byte in modified.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Some(hash)
}
