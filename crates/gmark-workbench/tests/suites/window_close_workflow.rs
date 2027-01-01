// @author kongweiguang

//! BUG-02 regression and window-level close-save workflow tests:
//! - With multiple panes containing duplicated shared documents, writes are deduplicated precisely by `DocumentId` so each dirty document is saved only once;
//! - Covers untitled-document Save As, non-UTF-8 encoding confirmation, and external on-disk conflict decision branches.

use crate::common;

use gmark_application::workflows::{EncodingConversionDecision, ExternalConflictDecision};
use gmark_document_core::{DocumentCapabilities, FormatId, TextEncoding};
use gmark_workbench::{
    CloseRequestOutcome, CloseStepOutcome, ModalDialogState, PaneSplitDirection, Workbench,
};
use gpui::TestAppContext;
use tempfile::tempdir;

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn window_save_and_close_saves_all_dirty_pane_tabs_and_closes_window(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let path_a = dir.path().join("alpha.md");
    let path_b = dir.path().join("beta.md");

    let doc_a = MockDocData::new("alpha.md", "# Alpha updated", Some(path_a.clone()), true);
    let doc_b = MockDocData::new("beta.md", "# Beta updated", Some(path_b.clone()), true);

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    visual_cx.update(|window, cx| {
        let item_a = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc_a.clone(),
            "live",
            None,
            cx,
        );
        let item_b = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc_b.clone(),
            "source",
            None,
            cx,
        );

        workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, item_a.into_any(), true, cx)
                .expect("open alpha on left");
            // Split out a right pane, fork alpha to form a duplicated shared-document view, then open beta in the right pane.
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split right with forked alpha");
            wb.open_item_in_pane(right, item_b.into_any(), true, cx)
                .expect("open beta on right");
        });

        let req = workbench.update(cx, |wb, cx| wb.request_close_window(window, cx));
        // The whole tree has 3 dirty tabs (left alpha + right alpha copy + right beta); after deduplicating by DocumentId there should be 2.
        assert_eq!(req, CloseRequestOutcome::PromptingUser { dirty_count: 2 });
        workbench.read_with(cx, |wb, _| {
            assert_eq!(wb.pending_close_dirty_count(), 2);
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::UnsavedChanges(_))
            ));
        });

        let step = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
        assert_eq!(step, CloseStepOutcome::Completed);

        workbench.read_with(cx, |wb, _| {
            assert!(wb.window_close_completed());
            assert!(!wb.overlays().has_modal());
        });
    });

    assert_eq!(
        std::fs::read_to_string(&path_a).expect("read alpha"),
        "# Alpha updated"
    );
    assert_eq!(
        std::fs::read_to_string(&path_b).expect("read beta"),
        "# Beta updated"
    );
    assert_eq!(doc_a.lock().expect("doc_a").save_count, 1);
    assert_eq!(doc_b.lock().expect("doc_b").save_count, 1);
    assert!(!doc_a.lock().expect("doc_a").dirty);
    assert!(!doc_b.lock().expect("doc_b").dirty);
}

#[gpui::test]
fn window_close_handles_save_as_encoding_and_external_conflict_gates(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let save_as_path = dir.path().join("untitled-saved.md");
    let legacy_path = dir.path().join("legacy.txt");

    let doc_untitled = MockDocData::new("Untitled", "new draft", None, true);
    let doc_legacy = MockDocData::new("legacy.txt", "gbk content", Some(legacy_path.clone()), true);
    {
        let mut legacy = doc_legacy.lock().expect("legacy lock");
        legacy.encoding = TextEncoding::Legacy("gb18030".to_owned());
        legacy.has_external_conflict = true;
    }

    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    visual_cx.update(|window, cx| {
        let item_untitled = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc_untitled.clone(),
            "live",
            None,
            cx,
        );
        let item_legacy = MockPaneItem::create(
            FormatId::PLAIN_TEXT,
            DocumentCapabilities::source_text(),
            doc_legacy.clone(),
            "source",
            None,
            cx,
        );

        workbench.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            wb.open_item_in_pane(pane, item_untitled.into_any(), true, cx)
                .expect("open untitled");
            wb.open_item_in_pane(pane, item_legacy.into_any(), false, cx)
                .expect("open legacy");
        });

        let req = workbench.update(cx, |wb, cx| wb.request_close_window(window, cx));
        assert_eq!(req, CloseRequestOutcome::PromptingUser { dirty_count: 2 });

        // The first untitled document requires a Save As path first.
        let step1 = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
        assert_eq!(step1, CloseStepOutcome::AwaitingUserInput);

        // After the Save As path is provided, document 1 is written and the flow pauses at document 2's external-conflict confirmation.
        let step2 = workbench.update(cx, |wb, cx| {
            wb.provide_close_save_as_path(save_as_path.clone(), window, cx)
        });
        assert_eq!(step2, CloseStepOutcome::AwaitingUserInput);
        workbench.read_with(cx, |wb, _| {
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::ExternalConflict(_))
            ));
        });

        // After confirming overwrite of the external change, the flow proceeds to the non-UTF-8 encoding-conversion confirmation.
        let step3 = workbench.update(cx, |wb, cx| {
            wb.resolve_close_external_conflict(ExternalConflictDecision::OverwriteDisk, window, cx)
        });
        assert_eq!(step3, CloseStepOutcome::AwaitingUserInput);
        workbench.read_with(cx, |wb, _| {
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::EncodingConversion(_))
            ));
        });

        // Confirm conversion to UTF-8, finishing document 2's write and completing the whole-window close.
        let step4 = workbench.update(cx, |wb, cx| {
            wb.confirm_close_encoding_conversion(
                EncodingConversionDecision::ConvertToUtf8,
                window,
                cx,
            )
        });
        assert_eq!(step4, CloseStepOutcome::Completed);
        workbench.read_with(cx, |wb, _| {
            assert!(wb.window_close_completed());
        });
    });

    assert_eq!(
        std::fs::read_to_string(&save_as_path).expect("read saved untitled"),
        "new draft"
    );
    assert_eq!(
        std::fs::read_to_string(&legacy_path).expect("read saved legacy"),
        "gbk content"
    );
    assert_eq!(
        doc_legacy.lock().expect("legacy").encoding,
        TextEncoding::Utf8 { bom: false }
    );
}

struct UnsupportedSavePaneItem {
    inner: MockPaneItem,
}

impl gmark_workbench::PaneItemHandle for UnsupportedSavePaneItem {
    fn item_id(&self) -> gmark_workbench::PaneItemId {
        self.inner.item_id()
    }
    fn format_id(&self) -> FormatId {
        self.inner.format_id()
    }
    fn file_path(&self, cx: &gpui::App) -> Option<std::path::PathBuf> {
        self.inner.file_path(cx)
    }
    fn shared_document_id(&self, cx: &gpui::App) -> Option<gmark_document_runtime::DocumentId> {
        self.inner.shared_document_id(cx)
    }
    fn title(&self, cx: &gpui::App) -> gpui::SharedString {
        self.inner.title(cx)
    }
    fn is_dirty(&self, cx: &gpui::App) -> bool {
        self.inner.is_dirty(cx)
    }
    fn capabilities(&self, cx: &gpui::App) -> DocumentCapabilities {
        self.inner.capabilities(cx)
    }
    fn dispatch_command(
        &self,
        cmd: gmark_workbench::DocumentCommand,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> gmark_workbench::CommandDispatchResult {
        self.inner.dispatch_command(cmd, window, cx)
    }
    fn can_detach(&self, cx: &gpui::App) -> gmark_workbench::DetachGuard {
        self.inner.can_detach(cx)
    }
    fn detach_state(&self, cx: &gpui::App) -> gmark_workbench::DetachedPaneState {
        self.inner.detach_state(cx)
    }
    fn fork_view(
        &self,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> anyhow::Result<gmark_workbench::AnyPaneItem> {
        self.inner.fork_view(window, cx)
    }
    fn prepare_save(
        &self,
        _mode: gmark_workbench::SaveMode,
        _window: &mut gpui::Window,
        _cx: &mut gpui::App,
    ) -> anyhow::Result<gmark_workbench::PreparedSave> {
        Ok(gmark_workbench::PreparedSave::Unsupported(
            "unsupported view cannot save".to_owned(),
        ))
    }
    fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        cx: &mut gpui::App,
    ) -> anyhow::Result<gmark_workbench::DiscardOutcome> {
        self.inner.discard_unsaved(expected_owned_leases, cx)
    }
    fn checkpoint_discarded_recovery(&self, cx: &mut gpui::App) -> anyhow::Result<()> {
        self.inner.checkpoint_discarded_recovery(cx)
    }
    fn reload_from_disk(&self, cx: &mut gpui::App) -> anyhow::Result<()> {
        self.inner.reload_from_disk(cx)
    }
    fn status_bar_contribution(&self, cx: &gpui::App) -> gmark_workbench::StatusBarContribution {
        self.inner.status_bar_contribution(cx)
    }
    fn outline_contribution(&self, cx: &gpui::App) -> gmark_workbench::OutlineContribution {
        self.inner.outline_contribution(cx)
    }
    fn accessibility_snapshot(
        &self,
        cx: &gpui::App,
    ) -> gmark_ui::accessibility::PaneAccessibilitySnapshot {
        self.inner.accessibility_snapshot(cx)
    }
    fn dispatch_accessibility_action(
        &self,
        action: gmark_ui::accessibility::PaneAccessibilityAction,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> bool {
        self.inner.dispatch_accessibility_action(action, window, cx)
    }
    fn serialize_view_state(&self, cx: &gpui::App) -> gmark_config::WorkspaceSessionPaneViewState {
        self.inner.serialize_view_state(cx)
    }
    fn focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
        self.inner.focus_handle(cx)
    }
    fn view(&self) -> gpui::AnyView {
        self.inner.view()
    }
}

#[gpui::test]
fn default_execute_save_rejects_unsupported_prepare_save_instead_of_silently_succeeding(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("readonly.svg");
    std::fs::write(&path, "old").expect("seed file");

    let doc = MockDocData::new("readonly.svg", "updated", Some(path.clone()), true);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    visual_cx.update(|window, cx| {
        let inner = MockPaneItem::create(
            FormatId::SVG,
            DocumentCapabilities::read_only_media(),
            doc.clone(),
            "preview",
            None,
            cx,
        );
        let item = gmark_workbench::AnyPaneItem::new(UnsupportedSavePaneItem { inner });
        let save_err = item.execute_save(&path, false, window, cx);
        assert!(
            save_err.is_err(),
            "default PaneItemHandle::execute_save must fail on PreparedSave::Unsupported"
        );

        let (pane_id, tab_id) = workbench.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            let tab = wb
                .open_item_in_pane(pane, item, true, cx)
                .expect("open dirty unsupported item");
            (pane, tab)
        });

        let req = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(pane_id, tab_id, window, cx)
        });
        assert_eq!(req, CloseRequestOutcome::PromptingUser { dirty_count: 1 });
        let step = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
        assert!(
            matches!(step, CloseStepOutcome::Aborted(_)),
            "save failure must abort close instead of dropping dirty tab, got {step:?}"
        );
        workbench.read_with(cx, |wb, _| {
            assert!(
                wb.pane_tree().tab(pane_id, tab_id).is_some(),
                "dirty tab must stay open when execute_save fails"
            );
        });
    });
}
