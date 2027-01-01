// @author kongweiguang

//! Independent conflict Diff tag integration regression: Tag strategy/deduplicate/non-sequential
//! documents, expired tags, merging and successful closure back to the original manuscript; failed
//! cases are retained as drafts for retrying.

use crate::common;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use gmark_document_core::{DocumentCapabilities, DocumentRevision, FormatId};
use gmark_document_runtime::{DocumentId, FileIdentity};
use gmark_workbench::document_diff::{
    ConflictDiffPort, ConflictDiffPortHandle, ConflictDiffRequest, ConflictSaveError,
    ConflictSaveOutcome, ConflictSaveRequest, DiffCapture, DiffScenario, DiffSnapshot, MergeTarget,
    conflict_diff_origin_document_id, has_unsaved_draft, is_conflict_diff_item,
    mark_conflict_diff_stale, open_or_focus_conflict_diff,
};
use gmark_workbench::{PanePersistencePolicy, Workbench};
use gpui::{Modifiers, TestAppContext, px, size};
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

/// Scripted conflict ports: Capture a fixed pair of local/disk snapshots. The saved results are
/// controlled by the test queue. Each request is recorded to verify the frozen target, draft text,
/// and number of calls.
struct FakeConflictPort {
    document_id: DocumentId,
    target_path: PathBuf,
    capture_calls: AtomicUsize,
    save_calls: AtomicUsize,
    last_save_request: Mutex<Option<ConflictSaveRequest>>,
    capture_results: Mutex<VecDeque<Result<DiffCapture, String>>>,
    save_results: Mutex<VecDeque<Result<ConflictSaveOutcome, ConflictSaveError>>>,
}

impl FakeConflictPort {
    /// A port is created for the specified document. Both local and disk versions have their own areas where modifications can be made.
    fn new(document_id: DocumentId, target_path: PathBuf) -> Self {
        Self {
            document_id,
            target_path,
            capture_calls: AtomicUsize::new(0),
            save_calls: AtomicUsize::new(0),
            last_save_request: Mutex::new(None),
            capture_results: Mutex::new(VecDeque::new()),
            save_results: Mutex::new(VecDeque::new()),
        }
    }

    /// If the reset operation fails, it will simulate the process of continuing to edit the original manuscript. Once confirmation is obtained, the reading operation will be attempted again.
    fn push_capture_result(&self, result: Result<DiffCapture, String>) {
        self.capture_results
            .lock()
            .expect("capture results lock")
            .push_back(result);
    }

    /// Pre-setting the results for the next time (or multiple times), allowing consumption according to the FIFO mechanism, thereby facilitating verification of retry mechanisms and handling expired entries.
    fn push_save_result(&self, result: Result<ConflictSaveOutcome, ConflictSaveError>) {
        self.save_results
            .lock()
            .expect("save results lock")
            .push_back(result);
    }

    /// Return to the most recent save request, which makes it easier to verify the frozen bindings and draft contents.
    fn last_save_request(&self) -> Option<ConflictSaveRequest> {
        self.last_save_request
            .lock()
            .expect("last save lock")
            .clone()
    }

    /// Construct an external conflict capture that matches the requested identity. If there is a failure, return an error message, and the interface will retain the failed state.
    fn build_capture(&self, request: &ConflictDiffRequest) -> Result<DiffCapture, String> {
        if request.document_id != self.document_id {
            return Err("request document mismatch".to_owned());
        }
        let base_revision = DocumentRevision(1);
        let local_identity = FileIdentity {
            canonical_path: self.target_path.clone(),
            len: 11,
            modified_nanos: Some(1),
            platform_id: Some(Arc::from("local")),
        };
        let disk_identity = FileIdentity {
            canonical_path: self.target_path.clone(),
            len: 12,
            modified_nanos: Some(2),
            platform_id: Some(Arc::from("disk")),
        };
        let old = DiffSnapshot::shared(
            self.document_id,
            base_revision,
            local_identity,
            "alpha\nbeta\n",
        );
        let new = DiffSnapshot::plain("alpha\nBETA\n").with_identity(disk_identity.clone());
        let target = MergeTarget {
            document_id: self.document_id,
            target_path: self.target_path.clone(),
            base_revision,
            disk_identity,
        };
        Ok(DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(self.document_id),
            target_path: Some(self.target_path.clone()),
            old,
            new,
            target: Some(target),
            oversize: None,
        })
    }
}

impl ConflictDiffPort for FakeConflictPort {
    /// Simulates changes in the queue during reading, and applies default capture methods in case there are no predefined settings.
    fn capture(&self, request: &ConflictDiffRequest) -> Result<DiffCapture, String> {
        self.capture_calls.fetch_add(1, Ordering::AcqRel);
        match self
            .capture_results
            .lock()
            .expect("capture results lock")
            .pop_front()
        {
            Some(result) => result,
            None => self.build_capture(request),
        }
    }

    fn save_resolved(
        &self,
        request: ConflictSaveRequest,
    ) -> Result<ConflictSaveOutcome, ConflictSaveError> {
        self.save_calls.fetch_add(1, Ordering::AcqRel);
        *self.last_save_request.lock().expect("last save lock") = Some(request);
        self.save_results
            .lock()
            .expect("save results lock")
            .pop_front()
            .unwrap_or(Ok(ConflictSaveOutcome {
                saved_revision: DocumentRevision(2),
            }))
    }
}

/// Install the script-based global handle for ports; ensure that each test has its own global handle to avoid data duplication.
fn install_port(cx: &mut TestAppContext, port: &Arc<FakeConflictPort>) {
    let handle: Arc<dyn ConflictDiffPort> = port.clone();
    cx.update(|cx| {
        cx.set_global(ConflictDiffPortHandle::new(handle));
    });
}

/// Open the original document and return the actual entry handle; directly using `MockPaneItem` does not include the Entity.
fn open_origin(
    workbench: &gpui::Entity<Workbench>,
    visual: &mut gpui::VisualTestContext,
    doc: &Arc<Mutex<MockDocData>>,
) -> (
    MockPaneItem,
    gmark_workbench::PaneId,
    gmark_workbench::TabId,
) {
    visual.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(doc),
            "live",
            None,
            cx,
        );
        let (pane, tab) = workbench.update(cx, |workbench, cx| {
            let pane = workbench.focused_pane_id();
            let tab = workbench
                .open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open origin document");
            (pane, tab)
        });
        (item, pane, tab)
    })
}

/// Open the Diff tab and wait for the background capture to complete. Then, draw a frame to install the layout/debugging selector boundary.
fn open_diff_and_pump(
    workbench: &gpui::Entity<Workbench>,
    visual: &mut gpui::VisualTestContext,
    request: ConflictDiffRequest,
) -> (gmark_workbench::PaneId, gmark_workbench::TabId) {
    let opened = visual.update(|window, cx| {
        workbench
            .update(cx, |workbench, cx| {
                open_or_focus_conflict_diff(workbench, request, window, cx)
            })
            .expect("open conflict diff")
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.run_until_parked();
    opened
}

/// Click the button with the debug selector; if the boundary is not found, it will fail directly, preventing silent skipping of interactive verification.
fn click_selector(visual: &mut gpui::VisualTestContext, selector: &'static str) {
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let bounds = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing bounds for {selector}"));
    visual.simulate_click(bounds.center(), Modifiers::none());
    visual.run_until_parked();
}

/// The tag must be a real, ephemeral tool page: no shared documents/path/leases, no session
/// participation, repeated opening focuses only on one target document; the same tag will not be
/// reused for other target documents. Expired tags are displayed and saving is disabled.
#[gpui::test]
fn conflict_diff_tab_is_ephemeral_deduped_and_marks_stale(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("note.md");
    let doc = MockDocData::new("note.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (origin_item, origin_pane, origin_tab) = open_origin(&workbench, visual, &doc);

    let (diff_pane, diff_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()).with_source_item(origin_item.item_id),
    );
    visual.update(|_window, cx| {
        let workbench_ref = workbench.read(cx);
        let entry = workbench_ref
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("diff tab");
        assert!(is_conflict_diff_item(&entry.item, cx));
        assert_eq!(entry.item.shared_document_id(cx), None);
        assert_eq!(entry.item.file_path(cx), None);
        assert_eq!(
            entry.item.persistence_policy(),
            PanePersistencePolicy::Ephemeral
        );
        assert_eq!(entry.item.title(cx).as_ref(), "Compare · note.md");
        assert!(!entry.item.is_dirty(cx));
        assert!(!has_unsaved_draft(&entry.item, cx));
        assert_eq!(
            conflict_diff_origin_document_id(&entry.item, cx),
            Some(document_id)
        );
        let session = workbench_ref.serialize_session(cx);
        let persisted_tabs: usize = session.panes.values().map(|pane| pane.tabs.len()).sum();
        assert_eq!(
            persisted_tabs, 1,
            "diff tab must not enter session recovery"
        );
        assert_eq!(workbench_ref.pane_tree().all_tabs().len(), 2);
    });

    // After returning to the original manuscript, open the same target again: reuse existing tags and focus on them. No new tags should be created, nor should any new instances be created.
    let reopen_calls = port.capture_calls.load(Ordering::Acquire);
    visual.update(|window, cx| {
        workbench.update(cx, |workbench, cx| {
            workbench
                .set_active_tab(origin_pane, origin_tab, window, cx)
                .expect("focus origin");
            let (pane, tab) = open_or_focus_conflict_diff(
                workbench,
                ConflictDiffRequest::new(document_id, path.clone()),
                window,
                cx,
            )
            .expect("focus existing diff");
            assert_eq!((pane, tab), (diff_pane, diff_tab));
            assert_eq!(workbench.focused_pane_id(), diff_pane);
            assert_eq!(workbench.pane_tree().all_tabs().len(), 2);
        });
    });
    assert_eq!(port.capture_calls.load(Ordering::Acquire), reopen_calls);

    // The other target document opens a separate diff tab, without reusing the same PaneItemId/tag.
    let other_doc = MockDocData::new("other.md", "x\n", None, true);
    let other_id = other_doc.lock().expect("doc").document_id;
    let other_port = Arc::new(FakeConflictPort::new(other_id, dir.path().join("other.md")));
    let other_handle: Arc<dyn ConflictDiffPort> = other_port.clone();
    visual.update(|_window, cx| {
        cx.set_global(ConflictDiffPortHandle::new(other_handle));
    });
    let (other_pane, other_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(other_id, dir.path().join("other.md")),
    );
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        assert_ne!(other_tab, diff_tab);
        assert_eq!(wb.pane_tree().all_tabs().len(), 3);
        let other_entry = wb
            .pane_tree()
            .tab(other_pane, other_tab)
            .expect("other tab");
        assert_eq!(other_entry.item.title(cx).as_ref(), "Compare · other.md");
        assert!(wb.pane_tree().tab(diff_pane, diff_tab).is_some());
    });

    // Return to the diff label of the original document and mark it as outdated: Display an expired icon, and the save button no longer triggers a save request.
    visual.update(|window, cx| {
        workbench.update(cx, |workbench, cx| {
            workbench
                .set_active_tab(diff_pane, diff_tab, window, cx)
                .expect("focus first diff");
            mark_conflict_diff_stale(workbench, document_id, cx);
            mark_conflict_diff_stale(workbench, document_id, cx);
        });
    });
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        visual.debug_bounds("conflict-diff-stale-badge").is_some(),
        "stale badge must render after stale mark"
    );
    let saves_before = port.save_calls.load(Ordering::Acquire);
    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    assert_eq!(port.save_calls.load(Ordering::Acquire), saves_before);
}

/// The "Merge and Save" button will automatically close the Diff panel and refocus on the original document after the merge process is completed successfully.
#[gpui::test]
fn merge_and_save_success_closes_tab_and_focuses_origin(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("save.md");
    let doc = MockDocData::new("save.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin_item, origin_pane, origin_tab) = open_origin(&workbench, visual, &doc);
    let (diff_pane, diff_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        assert_eq!(port.save_calls.load(Ordering::Acquire), 1);
        let request = port.last_save_request().expect("save request");
        assert_eq!(request.target.document_id, document_id);
        assert_eq!(request.target.target_path, path);
        assert_eq!(request.target.base_revision, DocumentRevision(1));
        assert_eq!(request.local_identity.platform_id.as_deref(), Some("local"));
        assert_eq!(request.resolved_text, "alpha\nbeta\n");
        assert!(
            wb.pane_tree().tab(diff_pane, diff_tab).is_none(),
            "diff tab must close after successful save"
        );
        assert_eq!(wb.focused_pane_id(), origin_pane);
        assert_eq!(
            wb.pane_tree().focused_tab().map(|entry| entry.tab_id),
            Some(origin_tab)
        );
    });
}

/// Saving failed. Tags, error rows, and draft status remains intact. Please try again after making necessary edits. Only after successful completion can the process be completed and the original document restored.
#[gpui::test]
fn save_failure_keeps_draft_then_retry_success_closes(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("retry.md");
    let doc = MockDocData::new("retry.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    port.push_save_result(Err(ConflictSaveError::Failed {
        message: "disk busy".to_owned(),
    }));
    port.push_save_result(Ok(ConflictSaveOutcome {
        saved_revision: DocumentRevision(3),
    }));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin_item, origin_pane, origin_tab) = open_origin(&workbench, visual, &doc);
    let (diff_pane, diff_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    // Click to enter the result editor and type a word. Verify that the draft remains intact after the save operation fails, and that the text is not lost.
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("X");
    visual.run_until_parked();
    visual.update(|_window, cx| {
        let entry = workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("diff tab")
            .item
            .clone();
        assert!(
            has_unsaved_draft(&entry, cx),
            "typing must mark draft dirty"
        );
    });
    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        let entry = wb
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("tab remains after failure")
            .item
            .clone();
        assert_eq!(port.save_calls.load(Ordering::Acquire), 1);
        assert!(has_unsaved_draft(&entry, cx));
        let first_request = port.last_save_request().expect("first request");
        assert!(
            first_request.resolved_text.contains('X'),
            "edited draft must be captured in save request: {:?}",
            first_request.resolved_text
        );
    });
    assert!(
        visual.debug_bounds("conflict-diff-status-line").is_some(),
        "failure status line must be visible while draft is kept"
    );

    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        assert_eq!(port.save_calls.load(Ordering::Acquire), 2);
        assert!(wb.pane_tree().tab(diff_pane, diff_tab).is_none());
        assert_eq!(wb.focused_pane_id(), origin_pane);
        assert_eq!(
            wb.pane_tree().focused_tab().map(|entry| entry.tab_id),
            Some(origin_tab)
        );
    });
}

#[path = "conflict_diff_tab/draft.rs"]
mod draft;
