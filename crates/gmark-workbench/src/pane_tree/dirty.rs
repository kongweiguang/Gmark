// @author kongweiguang

//! `PaneTree` 跨窗格脏文档候选收集与共享文档视图检索。
//!
//! 独立成纯查询模块，供单标签、窗格与整窗关闭工作流共享同一份按 `DocumentId` 统计租约
//! 总数的事实来源，根治 BUG-01 与 BUG-02。

use std::collections::HashMap;

use gmark_application::workflows::{CloseTargetScope, DirtyDocumentCandidate};
use gmark_document_runtime::DocumentId;
use gpui::App;

use crate::contracts::AnyPaneItem;

use super::ids::{PaneId, TabId};
use super::leaf::PaneTabEntry;
use super::tree::PaneTree;

impl PaneTree {
    /// 列出所有持有指定共享文档 ID 的 `(PaneId, TabId, AnyPaneItem)` 视图。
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

    /// 收集指定关闭范围内的全部脏文档候选，自动统计每份 `DocumentId` 在整棵树中的真实租约总数。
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
