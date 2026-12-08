// @author kongweiguang

//! Injectable runtime hooks for `gmark-plugin-typst` (`DocumentService`, lease acquisition,
//! recovery directory, workspace root boundary, and `PaneItemEventSink`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_application::DocumentService;
use gmark_document_core::LoadingPolicy;
use gmark_document_runtime::{DocumentId, DocumentLease};
use gmark_plugin_sdk::PaneItemEventSink;

/// Callback allowing `TypstPluginFactory::create_item` to acquire a shared `DocumentLease`
/// from the host `OpenRouter` / `DocumentService` when opening a `.typ` file by path.
pub type TypstLeaseAcquireCallback =
    Arc<dyn Fn(&Path) -> Option<(DocumentLease, DocumentId)> + Send + Sync>;

/// Shared runtime hooks injected by the host or `TypstPluginFactory` into created Typst views.
#[derive(Clone, Default)]
pub struct TypstHostHooks {
    pub document_service: Option<DocumentService>,
    pub loading_policy: LoadingPolicy,
    pub recovery_dir: Option<PathBuf>,
    pub workspace_root: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
    pub on_acquire_lease: Option<TypstLeaseAcquireCallback>,
}

impl std::fmt::Debug for TypstHostHooks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TypstHostHooks")
            .field("has_document_service", &self.document_service.is_some())
            .field("recovery_dir", &self.recovery_dir)
            .field("workspace_root", &self.workspace_root)
            .field("has_event_sink", &self.event_sink.is_some())
            .field("has_acquire_lease", &self.on_acquire_lease.is_some())
            .finish()
    }
}

impl TypstHostHooks {
    /// Resolves the sandboxed Typst `root_dir` for a document path.
    ///
    /// - Untitled documents (`main_path == None`) always return `None` (no disk reads).
    /// - If `workspace_root` is configured and contains `main_path`, returns `workspace_root`.
    /// - Otherwise returns `main_path.parent()`.
    #[must_use]
    pub fn resolve_root_dir(&self, main_path: Option<&Path>) -> Option<PathBuf> {
        let path = main_path?;
        if let Some(root) = self.workspace_root.as_deref() {
            if path.starts_with(root) {
                return Some(root.to_path_buf());
            }
            if let (Ok(canon_root), Ok(canon_path)) =
                (std::fs::canonicalize(root), std::fs::canonicalize(path))
                && canon_path.starts_with(&canon_root)
            {
                return Some(canon_root);
            }
        }
        path.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
    }
}
