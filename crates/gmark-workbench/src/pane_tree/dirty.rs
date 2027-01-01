// @author kongweiguang

//! `PaneTree` Cross-pane dirty document candidate collection and shared document view retrieval.
//!
//! It can be used as an independent query module, allowing single tags, panes, and entire windows
//! to share the same factual source that counts the total number of leases based on `DocumentId`.
//! This will effectively resolve issues BUG-01 and BUG-02.

use std::collections::HashMap;

use gmark_application::workflows::{CloseTargetScope, DirtyDocumentCandidate};
use gmark_document_runtime::DocumentId;
use gpui::App;

use crate::contracts::AnyPaneItem;

use super::ids::{PaneId, TabId};
use super::leaf::PaneTabEntry;
use super::tree::PaneTree;

impl PaneTree {
    /// List all `(PaneId, TabId, AnyPaneItem)` views that hold the specified shared document ID.
    #[must_use]
    pub fn items_for_document(
        &self,
        document_id: DocumentId,
        cx: &App,
    ) -> Vec<(PaneId, TabId, AnyPaneItem)> {
        self.all_tabs()
            .into_iter()
            .filter(|(_, entry)| entry.item.shared_document_id(cx) == Some(document_id))
            .map(|(pane_id, entry)| (pane_id, entry.tab_id, entry.item.clone()))
            .collect()
    }

    /// Collect all candidate dirty documents within the specified exclusion range. Automatically calculate the total number of leases each `DocumentId` has across the entire tree.
    #[must_use]
    pub fn collect_dirty_candidates(
        &self,
        scope: CloseTargetScope,
        explicit_single_target: Option<(PaneId, TabId)>,
        cx: &App,
    ) -> Vec<DirtyDocumentCandidate> {
        let mut lease_totals: HashMap<DocumentId, usize> = HashMap::new();
        for (_, entry) in self.all_tabs() {
            if let Some(doc_id) = entry.item.shared_document_id(cx) {
                *lease_totals.entry(doc_id).or_insert(0) += 1;
            }
        }

        let target_tabs: Vec<(PaneId, &PaneTabEntry)> = match scope {
            CloseTargetScope::SingleTab { .. } => explicit_single_target
                .and_then(|(pane_id, tab_id)| self.tab(pane_id, tab_id).map(|e| vec![(pane_id, e)]))
                .unwrap_or_default(),
            CloseTargetScope::Pane { pane_id } => self
                .all_tabs()
                .into_iter()
                .filter(|(pid, _)| pid.short_u64() == pane_id)
                .collect(),
            CloseTargetScope::Window => self.all_tabs(),
        };

        let mut candidates = Vec::new();
        for (pane_id, entry) in target_tabs {
            if !entry.item.is_dirty(cx) {
                continue;
            }
            let (document_id, total_leases) = match entry.item.shared_document_id(cx) {
                Some(doc_id) => (doc_id, lease_totals.get(&doc_id).copied().unwrap_or(1)),
                None => (DocumentId::from_uuid(entry.tab_id.as_uuid()), 1),
            };
            candidates.push(DirtyDocumentCandidate {
                document_id,
                display_name: entry.item.title(cx).to_string(),
                file_path: entry.item.file_path(cx),
                pane_id: pane_id.short_u64(),
                tab_id: entry.tab_id.short_u64(),
                owned_leases: 1,
                total_leases,
                encoding: entry.item.encoding(cx),
                has_external_conflict: entry.item.has_external_conflict(cx),
            });
        }
        candidates
    }
}
