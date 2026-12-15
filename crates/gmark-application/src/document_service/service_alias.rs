// @author kongweiguang

//! 打开时确认的路径别名，供渲染路径无需磁盘访问地识别同一文档。

use std::path::{Path, PathBuf};

use gmark_document_runtime::{DocumentHandle, DocumentId, WeakDocumentHandle};

use super::runtime::{file_key, simplify_verbatim_path};
use super::service::DocumentService;

#[derive(Clone)]
pub(super) struct OpenPathAlias {
    document_id: DocumentId,
    canonical_path: PathBuf,
    handle: WeakDocumentHandle,
}

impl DocumentService {
    /// 只记录已成功打开的别名与身份，弱引用不延长租约，后续打开时回收失效项。
    pub(super) fn remember_open_path_alias(
        &self,
        requested: &Path,
        canonical: &Path,
        document_id: DocumentId,
        handle: &DocumentHandle,
    ) {
        let Ok(absolute) = std::path::absolute(requested) else {
            return;
        };
        let alias_key = file_key(&simplify_verbatim_path(absolute));
        let canonical_key = file_key(canonical);
        let mut aliases = self
            .open_path_aliases
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        aliases.retain(|_, entry| {
            entry
                .handle
                .upgrade()
                .is_some_and(|handle| handle.lease_count() > 0)
        });
        if alias_key != canonical_key {
            aliases.insert(
                alias_key,
                OpenPathAlias {
                    document_id,
                    canonical_path: canonical.to_path_buf(),
                    handle: handle.downgrade(),
                },
            );
        }
    }

    /// 只复用打开时绑定的路径，并复核当前身份与租约，避免关闭或另存后复用陈旧别名。
    pub fn resolve_open_path_alias(&self, path: &Path, document_id: DocumentId) -> Option<PathBuf> {
        let absolute = simplify_verbatim_path(std::path::absolute(path).ok()?);
        let alias = self
            .open_path_aliases
            .lock()
            .ok()?
            .get(&file_key(&absolute))?
            .clone();
        if alias.document_id != document_id {
            return None;
        }
        let handle = alias.handle.upgrade()?;
        if handle.lease_count() == 0 {
            return None;
        }
        let controller = handle.lock().ok()?;
        if controller.document_id() != document_id
            || file_key(&simplify_verbatim_path(
                controller.session().file_identity.canonical_path.clone(),
            )) != file_key(&alias.canonical_path)
        {
            return None;
        }
        Some(alias.canonical_path)
    }
}
