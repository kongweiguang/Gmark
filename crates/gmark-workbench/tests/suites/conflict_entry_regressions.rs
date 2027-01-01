// @author kongweiguang

//! Stage B regression: Low-disruption entry point, save in a small box (default mode for viewing
//! differences/left for more, right for cancel and viewing differences), conflicts only detected
//! during the first save, automatic saving without pop-ups, freezing targets across tags,
//! pre-review before writing and retry if failed, deleting branches externally, saving copies,
//! closing processes, and confirming drafts without saving comparisons.

use crate::common;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use gmark_document_core::{DocumentCapabilities, DocumentRevision, FormatId};
use gmark_document_runtime::{DocumentId, FileIdentity};
use gmark_ui::accessibility::PaneAccessibilityAction;
use gmark_ui::i18n::I18nStrings;
use gmark_workbench::chrome::StandardChromeSlot;
use gmark_workbench::contracts::{
    ConflictExpected, ConflictHost, ConflictHostHandle, ConflictKind, ConflictObservation,
    ConflictWriteError, DocumentCommand,
};
use gmark_workbench::document_diff::{
    ConflictDiffPort, ConflictDiffPortHandle, ConflictDiffRequest, ConflictSaveError,
    ConflictSaveOutcome, ConflictSaveRequest, DiffCapture, DiffScenario, DiffSnapshot, MergeTarget,
    conflict_diff_origin_document_id, has_unsaved_draft, is_conflict_diff_item,
    open_or_focus_conflict_diff,
};
use gmark_workbench::overlay::{ConflictChooserActivity, ConflictChooserKind};
use gmark_workbench::{
    CloseRequestOutcome, ModalDialogState, OverlayRequest, PaneItemEvent, PaneItemHandle as _,
    Workbench,
};
use gpui::{Modifiers, TestAppContext, px, size};
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

/// Scriptable conflict host: Records the number of times freezing binding and writing to disk occur, supports expiration, external deletion, and failure injection.
struct FakeConflictHost {
    document_id: DocumentId,
    path: PathBuf,
    active: AtomicBool,
    kind: Mutex<ConflictKind>,
    revision: Mutex<DocumentRevision>,
    disk_identity: Mutex<Option<FileIdentity>>,
    capture_enabled: AtomicBool,
    observe_override: Mutex<Option<Result<Option<ConflictObservation>, String>>>,
    reload_calls: AtomicUsize,
    overwrite_calls: AtomicUsize,
    save_copy_calls: AtomicUsize,
    last_expected: Mutex<Option<ConflictExpected>>,
    last_destination: Mutex<Option<PathBuf>>,
    failures: Mutex<VecDeque<ConflictWriteError>>,
    observe_calls: AtomicUsize,
    capture_calls: AtomicUsize,
    forgotten_docs: Mutex<Vec<DocumentId>>,
}

impl FakeConflictHost {
    /// Construct an external modification conflict with the host; the disk identity and revisions are frozen when the small box is opened.
    fn modified(document_id: DocumentId, path: PathBuf) -> Self {
        Self {
            document_id,
            path: path.clone(),
            active: AtomicBool::new(true),
            kind: Mutex::new(ConflictKind::Modified),
            revision: Mutex::new(DocumentRevision(3)),
            disk_identity: Mutex::new(Some(disk_identity(&path, 16, 42, "disk"))),
            capture_enabled: AtomicBool::new(true),
            observe_override: Mutex::new(None),
            reload_calls: AtomicUsize::new(0),
            overwrite_calls: AtomicUsize::new(0),
            save_copy_calls: AtomicUsize::new(0),
            last_expected: Mutex::new(None),
            last_destination: Mutex::new(None),
            failures: Mutex::new(VecDeque::new()),
            observe_calls: AtomicUsize::new(0),
            capture_calls: AtomicUsize::new(0),
            forgotten_docs: Mutex::new(Vec::new()),
        }
    }

    /// The disk structure is missing, and there is a conflict with the host. The port observation returns that the disk has been deleted, and no identity is available.
    fn deleted(document_id: DocumentId, path: PathBuf) -> Self {
        let host = Self::modified(document_id, path);
        host.set_kind(ConflictKind::Deleted);
        host
    }

    fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Release);
    }

    fn set_kind(&self, kind: ConflictKind) {
        *self.kind.lock().expect("kind") = kind;
        *self.disk_identity.lock().expect("identity") = if kind == ConflictKind::Deleted {
            None
        } else {
            Some(disk_identity(&self.path, 20, 99, "recreated"))
        };
    }

    fn set_revision(&self, revision: DocumentRevision) {
        *self.revision.lock().expect("revision") = revision;
    }

    fn push_failure(&self, failure: ConflictWriteError) {
        self.failures.lock().expect("failures").push_back(failure);
    }

    fn observation(&self) -> Option<ConflictObservation> {
        if !self.active.load(Ordering::Acquire) {
            return None;
        }
        let kind = *self.kind.lock().expect("kind");
        Some(ConflictObservation {
            kind,
            document_revision: *self.revision.lock().expect("revision"),
            path: self.path.clone(),
            disk_identity: self.disk_identity.lock().expect("identity").clone(),
        })
    }

    fn record_expected(&self, expected: &ConflictExpected) {
        *self.last_expected.lock().expect("expected") = Some(expected.clone());
    }

    fn next_failure(&self) -> Option<ConflictWriteError> {
        self.failures.lock().expect("failures").pop_front()
    }

    fn build_capture(&self) -> Result<DiffCapture, String> {
        let kind = *self.kind.lock().expect("kind");
        if kind == ConflictKind::Deleted {
            return Err("磁盘文件不存在（deleted）".to_owned());
        }
        let revision = *self.revision.lock().expect("revision");
        let identity = self
            .disk_identity
            .lock()
            .expect("identity")
            .clone()
            .ok_or_else(|| "disk identity missing".to_owned())?;
        let local = disk_identity(&self.path, 12, 1, "local");
        Ok(DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(self.document_id),
            target_path: Some(self.path.clone()),
            old: DiffSnapshot::shared(self.document_id, revision, local, "alpha\nbeta\n"),
            new: DiffSnapshot::plain("alpha\nBETA\n").with_identity(identity.clone()),
            target: Some(MergeTarget {
                document_id: self.document_id,
                target_path: self.path.clone(),
                base_revision: revision,
                disk_identity: identity,
            }),
            oversize: None,
        })
    }
}

impl ConflictHost for FakeConflictHost {
    fn conflict_state(&self, document_id: DocumentId, path: &Path) -> Option<ConflictObservation> {
        (document_id == self.document_id && path == self.path)
            .then(|| self.observation())
            .flatten()
    }

    fn observe(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<Option<ConflictObservation>, String> {
        self.observe_calls.fetch_add(1, Ordering::AcqRel);
        if let Some(override_result) = self.observe_override.lock().expect("observe").take() {
            return override_result;
        }
        Ok(self.conflict_state(document_id, path))
    }

    fn capture(&self, document_id: DocumentId, path: &Path) -> Result<DiffCapture, String> {
        self.capture_calls.fetch_add(1, Ordering::AcqRel);
        if document_id != self.document_id || path != self.path {
            return Err("missing target".to_owned());
        }
        if !self.capture_enabled.load(Ordering::Acquire) {
            return Err("capture disabled".to_owned());
        }
        self.build_capture()
    }

    fn save_resolved(
        &self,
        expected: &ConflictExpected,
        _local_identity: &FileIdentity,
        _draft: &str,
    ) -> Result<DocumentRevision, ConflictWriteError> {
        self.record_expected(expected);
        if let Some(failure) = self.next_failure() {
            return Err(failure);
        }
        self.active.store(false, Ordering::Release);
        Ok(DocumentRevision(expected.document_revision.0 + 1))
    }

    fn reload_disk(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError> {
        self.record_expected(expected);
        self.reload_calls.fetch_add(1, Ordering::AcqRel);
        if let Some(failure) = self.next_failure() {
            return Err(failure);
        }
        self.active.store(false, Ordering::Release);
        Ok(())
    }

    fn overwrite(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError> {
        self.record_expected(expected);
        self.overwrite_calls.fetch_add(1, Ordering::AcqRel);
        if let Some(failure) = self.next_failure() {
            return Err(failure);
        }
        self.active.store(false, Ordering::Release);
        Ok(())
    }

    fn save_copy(
        &self,
        expected: &ConflictExpected,
        destination: &Path,
    ) -> Result<(), ConflictWriteError> {
        self.record_expected(expected);
        self.save_copy_calls.fetch_add(1, Ordering::AcqRel);
        *self.last_destination.lock().expect("destination") = Some(destination.to_path_buf());
        if let Some(failure) = self.next_failure() {
            return Err(failure);
        }
        Ok(())
    }

    fn forget_document(&self, document_id: DocumentId) {
        self.forgotten_docs
            .lock()
            .expect("forgotten_docs")
            .push(document_id);
    }
}

/// It serves as a scripted port for comparing tags independently by C. It captures any fixed differences between the local/disk states and records successful comparisons.
struct FakeDiffPort {
    document_id: DocumentId,
    path: PathBuf,
    revision: DocumentRevision,
    capture_calls: AtomicUsize,
}

impl FakeDiffPort {
    fn new(host: &FakeConflictHost) -> Self {
        Self {
            document_id: host.document_id,
            path: host.path.clone(),
            revision: *host.revision.lock().expect("revision"),
            capture_calls: AtomicUsize::new(0),
        }
    }
}

impl ConflictDiffPort for FakeDiffPort {
    fn capture(&self, request: &ConflictDiffRequest) -> Result<DiffCapture, String> {
        if request.document_id != self.document_id {
            return Err("document mismatch".to_owned());
        }
        self.capture_calls.fetch_add(1, Ordering::AcqRel);
        let disk = disk_identity(&self.path, 16, 42, "disk");
        let local = disk_identity(&self.path, 12, 1, "local");
        Ok(DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(self.document_id),
            target_path: Some(self.path.clone()),
            old: DiffSnapshot::shared(self.document_id, self.revision, local, "alpha\nbeta\n"),
            new: DiffSnapshot::plain("alpha\nBETA\n").with_identity(disk.clone()),
            target: Some(MergeTarget {
                document_id: self.document_id,
                target_path: self.path.clone(),
                base_revision: self.revision,
                disk_identity: disk,
            }),
            oversize: None,
        })
    }

    fn save_resolved(
        &self,
        _request: ConflictSaveRequest,
    ) -> Result<ConflictSaveOutcome, ConflictSaveError> {
        Ok(ConflictSaveOutcome {
            saved_revision: DocumentRevision(self.revision.0 + 1),
        })
    }
}

fn disk_identity(path: &Path, len: usize, nanos: u128, tag: &str) -> FileIdentity {
    FileIdentity {
        canonical_path: path.to_path_buf(),
        len: len as u64,
        modified_nanos: Some(nanos),
        platform_id: Some(Arc::from(tag)),
    }
}

fn install_host(cx: &mut TestAppContext, host: Arc<FakeConflictHost>) {
    cx.update(|cx| {
        cx.set_global(ConflictHostHandle::new(host));
    });
}

fn install_diff_port(cx: &mut TestAppContext, host: &FakeConflictHost) {
    cx.update(|cx| {
        cx.set_global(ConflictDiffPortHandle::new(Arc::new(FakeDiffPort::new(
            host,
        ))));
    });
}

fn draw(visual: &mut gpui::VisualTestContext) {
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
}

fn open_doc(
    workbench: &gpui::Entity<Workbench>,
    doc: &Arc<Mutex<MockDocData>>,
    cx: &mut gpui::App,
) -> MockPaneItem {
    let item = MockPaneItem::create(
        FormatId::MARKDOWN,
        DocumentCapabilities::markdown(),
        Arc::clone(doc),
        "live",
        None,
        cx,
    );
    workbench.update(cx, |wb, cx| {
        let pane = wb.focused_pane_id();
        wb.open_item_in_pane(pane, item.clone().into_any(), true, cx)
            .expect("open item");
    });
    item
}

fn trigger_save(
    workbench: &gpui::Entity<Workbench>,
    visual: &mut gpui::VisualTestContext,
) -> gmark_workbench::CommandDispatchResult {
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(DocumentCommand::Save, window, cx)
        })
    })
}

fn click_selector(visual: &mut gpui::VisualTestContext, selector: &'static str) {
    draw(visual);
    let bounds = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing selector {selector}"));
    visual.simulate_click(bounds.center(), Modifiers::none());
    visual.run_until_parked();
    draw(visual);
}

#[test]
fn conflict_strings_are_natural_chinese_and_keep_public_labels() {
    let zh = I18nStrings::zh_cn();
    let en = I18nStrings::en_us();
    assert_eq!(zh.shell.conflict_chooser_modified_title, "文件已在外部修改");
    assert!(
        zh.shell
            .conflict_chooser_modified_body
            .contains("“{name}”在其他应用中发生了变化。你的编辑已保留")
    );
    assert_eq!(zh.shell.conflict_chooser_view_diff, "查看差异");
    assert_eq!(zh.shell.conflict_chooser_cancel, "取消");
    assert_eq!(zh.shell.conflict_chooser_more_options, "更多选项");
    assert_eq!(zh.shell.conflict_chooser_overwrite, "用当前内容覆盖磁盘…");
    assert_eq!(zh.shell.conflict_chooser_safe_close, "安全关闭");
    assert_eq!(zh.shell.conflict_close_draft_keep, "继续编辑");
    assert_eq!(zh.shell.conflict_close_draft_discard, "放弃草稿并关闭");
    assert!(!en.shell.conflict_chooser_modified_body.is_empty());
    assert!(!en.shell.conflict_chooser_deleted_body.is_empty());
    assert_eq!(en.shell.conflict_chooser_view_diff, "View Diff");
}

#[gpui::test]
fn manual_save_known_conflict_opens_chooser_with_default_view_diff_and_compact_order(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("工作笔记.md");
    let doc = MockDocData::new("工作笔记.md", "local body", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(document_id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1180.0), px(760.0)));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    let outcome = trigger_save(&workbench, visual);
    assert_eq!(outcome, gmark_workbench::CommandDispatchResult::Handled);
    draw(visual);
    visual.update(|window, cx| {
        let wb = workbench.read(cx);
        match wb.overlays().modal().expect("chooser open") {
            ModalDialogState::ConflictChooser(chooser) => {
                assert_eq!(chooser.target.document_id, document_id);
                assert_eq!(chooser.target.path, path);
                assert_eq!(chooser.target.display_name.as_ref(), "工作笔记.md");
                assert!(chooser.confirm.is_none());
            }
            other => panic!("unexpected modal: {other:?}"),
        }
        assert_eq!(
            wb.overlays().modal_focused_control(window, cx),
            Some("conflict_view_diff")
        );
    });
    assert!(visual.debug_bounds("wb-modal-conflict-chooser").is_some());
    assert!(visual.debug_bounds("wb-conflict-chooser-title").is_some());
    assert!(visual.debug_bounds("wb-conflict-chooser-detail").is_some());
    assert!(visual.debug_bounds("wb-diff-apply").is_none());
    let more = visual
        .debug_bounds("wb-conflict-chooser-more")
        .expect("more");
    let cancel = visual
        .debug_bounds("wb-conflict-chooser-cancel")
        .expect("cancel");
    let view_diff = visual
        .debug_bounds("wb-conflict-chooser-view-diff")
        .expect("view diff");
    assert!(
        more.center().x < cancel.center().x && cancel.center().x < view_diff.center().x,
        "expected left More, right Cancel/View Diff ordering"
    );
    assert!(
        !item
            .state
            .lock()
            .expect("state")
            .received_commands
            .contains(&DocumentCommand::Save)
    );

    // Esc: Go back to the original text. No need to save or discard any files; the editor will handle everything.
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        workbench.update(cx, |wb, _| {
            assert!(wb.overlays().modal().is_none());
            assert!(doc.lock().expect("doc").dirty);
            assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
            assert_eq!(host.reload_calls.load(Ordering::Acquire), 0);
        });
    });
}

#[gpui::test]
fn modal_keyboard_tab_space_and_escape_keep_focus_visible_and_operable(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("keys.md");
    let doc = MockDocData::new("keys.md", "keys body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path));
    install_host(cx, host);
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let _ = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    let _ = trigger_save(&workbench, visual);
    draw(visual);
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("conflict_view_diff")
        );
    });
    visual.simulate_keystrokes("shift-tab");
    draw(visual);
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("cancel")
        );
    });
    visual.simulate_keystrokes("shift-tab");
    draw(visual);
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("conflict_more_options")
        );
    });
    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    draw(visual);
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-more-panel")
            .is_some()
    );
    let use_disk = visual
        .debug_bounds("wb-conflict-chooser-use-disk")
        .expect("use disk row");
    let overwrite = visual
        .debug_bounds("wb-conflict-chooser-overwrite")
        .expect("overwrite row");
    let save_copy = visual
        .debug_bounds("wb-conflict-chooser-save-copy")
        .expect("save copy row");
    // Left-aligned compact menu: The same width and left edge, with a row height of 30px. The text is no longer centered unevenly.
    assert_eq!(use_disk.origin.x, overwrite.origin.x);
    assert_eq!(overwrite.origin.x, save_copy.origin.x);
    assert_eq!(use_disk.size.width, overwrite.size.width);
    assert_eq!(overwrite.size.width, save_copy.size.width);
    assert!(use_disk.size.width > px(280.0));
    assert_eq!(use_disk.size.height, px(30.0));
    // When pressing Space again to hide the focus, the "More Options" option will still be displayed. Pressing Tab will allow you to continue to cancel or view the differences.
    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    draw(visual);
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-more-panel")
            .is_none()
    );
    visual.simulate_keystrokes("tab");
    draw(visual);
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("cancel")
        );
    });
    visual.simulate_keystrokes("tab");
    draw(visual);
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("conflict_view_diff")
        );
    });
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert!(doc.lock().expect("doc").dirty);
    });
}

#[gpui::test]
fn default_view_diff_enter_opens_conflict_tab_and_cancel_tab_focus_returns(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("note.md");
    let doc = MockDocData::new("note.md", "local body", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(document_id, path.clone()));
    install_host(cx, Arc::clone(&host));
    install_diff_port(cx, &host);
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    let _ = trigger_save(&workbench, visual);
    draw(visual);
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("conflict_view_diff")
        );
    });
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    draw(visual);
    visual.run_until_parked();
    visual.update(|_, cx| {
        let wb = workbench.read(cx);
        assert!(wb.overlays().modal().is_none());
        let diff_tab = wb
            .pane_tree()
            .all_tabs()
            .into_iter()
            .find(|(_, entry)| is_conflict_diff_item(&entry.item, cx));
        let (_, entry) = diff_tab.expect("conflict diff tab opened");
        assert_eq!(
            conflict_diff_origin_document_id(&entry.item, cx),
            Some(document_id)
        );
        assert!(!has_unsaved_draft(&entry.item, cx));
        assert!(
            !item
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
        );
        assert!(doc.lock().expect("doc").dirty);
    });

    // The Tab key and the entries in the bottom bar are opened according to the original document's structure. Ensure that no other tabs are accidentally used instead.
    let (diff_pane, diff_tab) = visual.update(|_, cx| {
        workbench
            .read(cx)
            .pane_tree()
            .all_tabs()
            .into_iter()
            .find(|(_, entry)| is_conflict_diff_item(&entry.item, cx))
            .map(|(pane, entry)| (pane, entry.tab_id))
            .expect("diff tab location")
    });
    visual.update(|window, cx| {
        let (origin_pane, origin_tab) = workbench
            .read(cx)
            .locate_item(item.item_id())
            .expect("origin location");
        let outcome = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(diff_pane, diff_tab, window, cx)
        });
        assert_eq!(outcome, CloseRequestOutcome::ClosedImmediately);
        let wb = workbench.read(cx);
        assert!(wb.pane_tree().tab(diff_pane, diff_tab).is_none());
        assert_eq!(wb.focused_pane_id(), origin_pane);
        assert_eq!(
            wb.pane_tree().focused_tab().map(|entry| entry.tab_id),
            Some(origin_tab)
        );
    });
}

#[gpui::test]
fn closing_last_conflict_tab_forgets_diff_document_state(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("conflict-forget.md");
    let doc = MockDocData::new(
        "conflict-forget.md",
        "local body",
        Some(path.clone()),
        false,
    );
    let document_id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(document_id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    // Closing the last tag that holds this document must be handled through ConflictHostHandle::forget_document.
    visual.update(|window, cx| {
        let (pane_id, tab_id) = workbench
            .read(cx)
            .locate_item(item.item_id())
            .expect("item location");
        let outcome = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(pane_id, tab_id, window, cx)
        });
        assert_eq!(outcome, CloseRequestOutcome::ClosedImmediately);
    });
    assert!(
        host.forgotten_docs
            .lock()
            .expect("forgotten_docs")
            .contains(&document_id),
        "expected ConflictHostHandle::forget_document to be called on close"
    );

    // If the host registers custom hooks through WorkbenchHostHooks, then the hooks will be executed first.
    let hook_docs = Arc::new(Mutex::new(Vec::new()));
    let hook_docs_clone = Arc::clone(&hook_docs);
    let doc2 = MockDocData::new("conflict-hook.md", "local body", Some(path), false);
    let second_doc = doc2.lock().expect("doc2").document_id;
    visual.update(|_, cx| {
        workbench.update(cx, |wb, _| {
            wb.set_on_forget_diff_document(Arc::new(move |doc_id, _cx| {
                hook_docs_clone.lock().expect("hook_docs").push(doc_id);
            }));
        });
    });
    let item2 = visual.update(|_, cx| open_doc(&workbench, &doc2, cx));
    visual.update(|window, cx| {
        let (pane_id, tab_id) = workbench
            .read(cx)
            .locate_item(item2.item_id())
            .expect("item2 location");
        let outcome = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(pane_id, tab_id, window, cx)
        });
        assert_eq!(outcome, CloseRequestOutcome::ClosedImmediately);
    });
    assert_eq!(*hook_docs.lock().expect("hook_docs"), vec![second_doc]);
}

#[path = "conflict_entry_regressions/entries.rs"]
mod entries;
#[path = "conflict_entry_regressions/options.rs"]
mod options;
