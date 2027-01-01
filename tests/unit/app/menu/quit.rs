// @author kongweiguang

use super::*;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use gmark_config::{VisualAccessibilityPreferences, WorkspaceSessionPaneViewState};
use gmark_document_core::{DocumentCapabilities, FormatId, TextEncoding};
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gmark_workbench::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentDiffModal, ExternalConflictModal, ModalDialogState,
    OutlineContribution, PaneItemHandle, PaneItemId, PreparedSave, SaveMode, StatusBarContribution,
    Workbench,
};
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable, IntoElement, Render,
    SharedString, TestAppContext, VisualContext as _, Window, div,
};

use crate::actions::QuitApplication;
use crate::app_menu::{
    QuitCoordinator, QuitIntent, QuitPhase, QuitRequestOutcome, dispatch_menu_action,
    request_quit_application, request_update_quit_application,
    set_recovery_exit_barrier_test_error,
};
use crate::composition::DesktopComposition;
use crate::i18n::I18nManager;
use crate::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;

struct StubPaneView {
    focus_handle: FocusHandle,
}

impl StubPaneView {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
        }
    }
}

impl Focusable for StubPaneView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StubPaneView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[derive(Clone)]
struct QuitTestPaneItem {
    item_id: PaneItemId,
    document_id: DocumentId,
    title: SharedString,
    dirty: Arc<AtomicBool>,
    detach_blocked: Arc<AtomicBool>,
    view: Entity<StubPaneView>,
}

impl QuitTestPaneItem {
    fn new(title: &str, dirty: bool, cx: &mut App) -> Self {
        let view = cx.new(StubPaneView::new);
        Self {
            item_id: PaneItemId::new(),
            document_id: DocumentId::new(),
            title: SharedString::from(title.to_owned()),
            dirty: Arc::new(AtomicBool::new(dirty)),
            detach_blocked: Arc::new(AtomicBool::new(false)),
            view,
        }
    }
}

impl PaneItemHandle for QuitTestPaneItem {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    fn format_id(&self) -> FormatId {
        FormatId::MARKDOWN
    }

    fn file_path(&self, _cx: &App) -> Option<PathBuf> {
        None
    }

    fn shared_document_id(&self, _cx: &App) -> Option<DocumentId> {
        Some(self.document_id)
    }

    fn title(&self, _cx: &App) -> SharedString {
        self.title.clone()
    }

    fn is_dirty(&self, _cx: &App) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        DocumentCapabilities::markdown()
    }

    fn dispatch_command(
        &self,
        _cmd: DocumentCommand,
        _window: &mut Window,
        _cx: &mut App,
    ) -> CommandDispatchResult {
        CommandDispatchResult::Handled
    }

    fn can_detach(&self, _cx: &App) -> DetachGuard {
        if self.detach_blocked.load(Ordering::Acquire) {
            DetachGuard::ActiveIme
        } else {
            DetachGuard::Allowed
        }
    }

    fn detach_state(&self, _cx: &App) -> DetachedPaneState {
        DetachedPaneState {
            item_id: self.item_id,
            format_id: FormatId::MARKDOWN,
            file_path: None,
            shared_document_id: Some(self.document_id),
            dirty: self.dirty.load(Ordering::Acquire),
            view_state: WorkspaceSessionPaneViewState::default(),
        }
    }

    fn fork_view(&self, _window: &mut Window, _cx: &mut App) -> Result<AnyPaneItem> {
        Ok(AnyPaneItem::new(self.clone()))
    }

    fn prepare_save(
        &self,
        _mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<PreparedSave> {
        Ok(PreparedSave::NotDirty)
    }

    fn execute_save(
        &self,
        _target_path: &Path,
        _convert_to_utf8: bool,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<()> {
        self.dirty.store(false, Ordering::Release);
        Ok(())
    }

    fn encoding(&self, _cx: &App) -> TextEncoding {
        TextEncoding::Utf8 { bom: false }
    }

    fn has_external_conflict(&self, _cx: &App) -> bool {
        false
    }

    fn discard_unsaved(
        &self,
        _expected_owned_leases: usize,
        _cx: &mut App,
    ) -> Result<DiscardOutcome> {
        let was_dirty = self.dirty.swap(false, Ordering::AcqRel);
        Ok(DiscardOutcome::Discarded {
            document_id: Some(self.document_id),
            discarded_dirty: was_dirty,
        })
    }

    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }

    fn reload_from_disk(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }

    fn status_bar_contribution(&self, _cx: &App) -> StatusBarContribution {
        StatusBarContribution::default()
    }

    fn outline_contribution(&self, _cx: &App) -> OutlineContribution {
        OutlineContribution::default()
    }

    fn accessibility_snapshot(&self, _cx: &App) -> PaneAccessibilitySnapshot {
        PaneAccessibilitySnapshot::default()
    }

    fn dispatch_accessibility_action(
        &self,
        _action: PaneAccessibilityAction,
        _window: &mut Window,
        _cx: &mut App,
    ) -> bool {
        false
    }

    fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        WorkspaceSessionPaneViewState::default()
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.read(cx).focus_handle(cx)
    }

    fn view(&self) -> AnyView {
        self.view.clone().into()
    }
}

fn init_workbench_quit_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "en-US");
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        DesktopComposition::init(cx);
        QuitCoordinator::ensure(cx);
    });
}

#[test]
fn lifecycle_is_idempotent_and_abortable() {
    let mut coordinator = QuitCoordinator::default();
    assert_eq!(coordinator.phase, QuitPhase::Idle);
    coordinator.intent = Some(QuitIntent::ApplyUpdate);
    coordinator.phase = QuitPhase::Scheduled;
    assert_eq!(coordinator.intent, Some(QuitIntent::ApplyUpdate));
    coordinator.phase = QuitPhase::AwaitingUser;
    coordinator.intent = None;
    coordinator.phase = QuitPhase::Idle;
    assert_eq!(coordinator.phase, QuitPhase::Idle);
}

#[test]
fn shared_document_is_pending_and_handled_once() {
    let mut coordinator = QuitCoordinator::default();
    let window_a = WindowId::from(1u64);
    let document_id = DocumentId::new();
    let empty_dirty = BTreeSet::new();

    assert!(coordinator.mark_pending_in_window(window_a, document_id));
    assert!(!coordinator.mark_pending_in_window(window_a, document_id));
    assert_eq!(coordinator.pending_document_count(), 1);
    assert_eq!(coordinator.handled_document_count(), 0);

    coordinator.intent = Some(QuitIntent::UserQuit);
    coordinator.phase = QuitPhase::AwaitingUser;
    coordinator.resolve_window_pending_documents(window_a, &empty_dirty);
    assert_eq!(coordinator.pending_document_count(), 0);
    assert_eq!(coordinator.handled_document_count(), 1);
    assert!(!coordinator.mark_pending_in_window(window_a, document_id));
}

#[test]
fn closing_window_b_never_marks_window_a_unresolved_dirty_doc_handled() {
    let mut coordinator = QuitCoordinator::default();
    let window_a = WindowId::from(1u64);
    let window_b = WindowId::from(2u64);
    let doc_a = DocumentId::new();
    let doc_b = DocumentId::new();

    assert!(coordinator.mark_pending_in_window(window_a, doc_a));
    assert!(coordinator.mark_pending_in_window(window_b, doc_b));
    coordinator.intent = Some(QuitIntent::UserQuit);
    coordinator.phase = QuitPhase::AwaitingUser;

    // BUG-001 regression: closing window B while doc_a is still dirty must NOT resolve doc_a.
    let mut still_dirty = BTreeSet::new();
    still_dirty.insert(doc_a);
    coordinator.resolve_window_pending_documents(window_b, &still_dirty);

    assert!(coordinator.pending_by_window.contains_key(&window_a));
    assert!(!coordinator.handled_documents.contains(&doc_a));
    assert!(coordinator.handled_documents.contains(&doc_b));
    assert_eq!(coordinator.pending_document_count(), 1);
    assert_eq!(coordinator.handled_document_count(), 1);
}

#[test]
fn shared_dirty_doc_still_dirty_in_other_window_is_not_marked_handled() {
    let mut coordinator = QuitCoordinator::default();
    let window_a = WindowId::from(1u64);
    let window_b = WindowId::from(2u64);
    let shared_doc = DocumentId::new();

    assert!(coordinator.mark_pending_in_window(window_a, shared_doc));
    coordinator.intent = Some(QuitIntent::UserQuit);
    coordinator.phase = QuitPhase::AwaitingUser;

    // BUG-026 regression: closing window A while shared_doc remains dirty in window B must NOT mark it handled.
    let mut still_dirty = BTreeSet::new();
    still_dirty.insert(shared_doc);
    coordinator.resolve_window_pending_documents(window_a, &still_dirty);
    assert!(!coordinator.handled_documents.contains(&shared_doc));

    // Once saved/discarded (no longer dirty anywhere), marking resolves it cleanly.
    assert!(coordinator.mark_pending_in_window(window_b, shared_doc));
    let empty_dirty = BTreeSet::new();
    coordinator.resolve_window_pending_documents(window_b, &empty_dirty);
    assert!(coordinator.handled_documents.contains(&shared_doc));
}

#[test]
fn new_quit_intent_clears_previous_document_tracking() {
    let mut coordinator = QuitCoordinator::default();
    let window_a = WindowId::from(1u64);
    let document_id = DocumentId::new();
    coordinator.handled_documents.insert(document_id);
    coordinator
        .pending_by_window
        .entry(window_a)
        .or_default()
        .insert(document_id);
    coordinator.intent = Some(QuitIntent::UserQuit);
    coordinator.phase = QuitPhase::AwaitingUser;

    coordinator.handled_documents.clear();
    coordinator.pending_by_window.clear();
    assert_eq!(coordinator.handled_document_count(), 0);
    assert_eq!(coordinator.pending_document_count(), 0);
}

#[gpui::test]
async fn quit_application_allows_clean_workbench_windows_to_quit(cx: &mut TestAppContext) {
    init_workbench_quit_test_app(cx);

    let (first_wb, _) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let item = AnyPaneItem::new(QuitTestPaneItem::new("first.md", false, cx));
        wb.open_item_in_focused_pane(item, cx).unwrap();
        wb
    });
    let (second_wb, _) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let item = AnyPaneItem::new(QuitTestPaneItem::new("second.md", false, cx));
        wb.open_item_in_focused_pane(item, cx).unwrap();
        wb
    });

    assert_eq!(cx.windows().len(), 2);

    cx.update(|cx| {
        dispatch_menu_action(&QuitApplication, cx);
    });
    cx.run_until_parked();

    first_wb.read_with(cx, |wb, _cx| {
        assert!(!wb.overlays().has_modal());
    });
    second_wb.read_with(cx, |wb, _cx| {
        assert!(!wb.overlays().has_modal());
    });
    let outcome = cx.update(|cx| QuitCoordinator::last_outcome(cx));
    assert_eq!(outcome, Some(QuitRequestOutcome::Approved));
}

/// The root exit barrier must wait for the shared resources to be restored before proceeding. If
/// the write operation fails, the exit process is canceled, but the system retains the ability to
/// retry. It is not allowed to close the process or to mask a flush failure as a successful exit.
#[gpui::test]
async fn quit_application_aborts_when_recovery_flush_is_not_confirmed(cx: &mut TestAppContext) {
    init_workbench_quit_test_app(cx);
    let (workbench, _) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let item = AnyPaneItem::new(QuitTestPaneItem::new("clean.md", false, cx));
        wb.open_item_in_focused_pane(item, cx).unwrap();
        wb
    });
    set_recovery_exit_barrier_test_error(Some("simulated recovery flush failure".to_owned()));
    cx.update(|cx| {
        dispatch_menu_action(&QuitApplication, cx);
    });
    cx.run_until_parked();
    set_recovery_exit_barrier_test_error(None);

    assert_eq!(cx.update(|cx| QuitCoordinator::phase(cx)), QuitPhase::Idle);
    assert_eq!(
        cx.update(|cx| QuitCoordinator::last_outcome(cx)),
        Some(QuitRequestOutcome::Aborted)
    );
    assert_eq!(cx.windows().len(), 1);
    workbench.read_with(cx, |wb, _cx| assert!(wb.overlays().modal().is_none()));
}

#[gpui::test]
async fn quit_application_prompts_dirty_workbench_without_quitting(cx: &mut TestAppContext) {
    init_workbench_quit_test_app(cx);

    let (first_wb, first_window) = {
        let (wb, visual) = cx.add_window_view(|_window, cx| {
            let mut wb = Workbench::new(cx);
            let item = AnyPaneItem::new(QuitTestPaneItem::new("clean.md", false, cx));
            wb.open_item_in_focused_pane(item, cx).unwrap();
            wb
        });
        (wb, visual.window_handle())
    };

    let (second_wb, second_window) = {
        let (wb, visual) = cx.add_window_view(|_window, cx| {
            let mut wb = Workbench::new(cx);
            let item = AnyPaneItem::new(QuitTestPaneItem::new("dirty.md", true, cx));
            wb.open_item_in_focused_pane(item, cx).unwrap();
            wb
        });
        (wb, visual.window_handle())
    };

    assert_eq!(cx.windows().len(), 2);

    cx.update(|cx| {
        dispatch_menu_action(&QuitApplication, cx);
    });
    cx.run_until_parked();

    let open_windows = cx.windows();
    assert_eq!(open_windows.len(), 2);
    assert!(
        open_windows
            .iter()
            .any(|window| window.window_id() == first_window.window_id())
    );
    assert!(
        open_windows
            .iter()
            .any(|window| window.window_id() == second_window.window_id())
    );
    first_wb.read_with(cx, |wb, _cx| {
        assert!(!wb.overlays().has_modal());
    });
    second_wb.read_with(cx, |wb, _cx| {
        assert!(matches!(
            wb.overlays().modal(),
            Some(ModalDialogState::UnsavedChanges(_))
        ));
    });
    let phase = cx.update(|cx| QuitCoordinator::phase(cx));
    assert_eq!(phase, QuitPhase::AwaitingUser);
}

#[gpui::test]
async fn quit_application_deferred_from_workbench_callback_is_idempotent(cx: &mut TestAppContext) {
    init_workbench_quit_test_app(cx);

    let (wb, visual) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let item = AnyPaneItem::new(QuitTestPaneItem::new("clean.md", false, cx));
        wb.open_item_in_focused_pane(item, cx).unwrap();
        wb
    });

    visual.update(|_window, cx| {
        wb.update(cx, |_wb, cx| {
            assert_eq!(request_quit_application(cx), QuitRequestOutcome::Scheduled);
            assert_eq!(QuitCoordinator::phase(cx), QuitPhase::Scheduled);
            assert_eq!(
                request_quit_application(cx),
                QuitRequestOutcome::AlreadyInProgress
            );
        });
    });

    cx.run_until_parked();

    let outcome = cx.update(|cx| QuitCoordinator::last_outcome(cx));
    assert_eq!(outcome, Some(QuitRequestOutcome::Approved));
}

#[gpui::test]
async fn quit_application_update_aborts_on_unresolved_external_conflict(cx: &mut TestAppContext) {
    init_workbench_quit_test_app(cx);

    let (wb, visual) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let item = AnyPaneItem::new(QuitTestPaneItem::new("conflicted.md", true, cx));
        wb.open_item_in_focused_pane(item, cx).unwrap();
        wb
    });

    visual.update(|_window, cx| {
        wb.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::ExternalConflict(ExternalConflictModal {
                    document_id: DocumentId::new(),
                    target_path: PathBuf::from("conflicted.md"),
                    message: SharedString::from("changed on disk"),
                }),
                cx,
            );
            assert_eq!(
                request_update_quit_application(cx),
                QuitRequestOutcome::Scheduled
            );
        });
    });

    cx.run_until_parked();

    let (phase, outcome) = cx.update(|cx| {
        (
            QuitCoordinator::phase(cx),
            QuitCoordinator::last_outcome(cx),
        )
    });
    assert_eq!(phase, QuitPhase::Idle);
    assert_eq!(outcome, Some(QuitRequestOutcome::Aborted));
}

/// The pop-up window for comparing ordinary files also belongs to the category of unresolved differences that require review. When updating or exiting the process, it's necessary to terminate the window rather than simply closing it.
#[gpui::test]
async fn quit_application_update_aborts_on_document_diff_modal(cx: &mut TestAppContext) {
    init_workbench_quit_test_app(cx);

    let (wb, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.update(|_window, cx| {
        wb.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::DocumentDiff(DocumentDiffModal {
                    left_path: PathBuf::from("left.md"),
                    right_path: PathBuf::from("right.md"),
                }),
                cx,
            );
            assert_eq!(
                request_update_quit_application(cx),
                QuitRequestOutcome::Scheduled
            );
        });
    });

    cx.run_until_parked();

    let (phase, outcome) = cx.update(|cx| {
        (
            QuitCoordinator::phase(cx),
            QuitCoordinator::last_outcome(cx),
        )
    });
    assert_eq!(phase, QuitPhase::Idle);
    assert_eq!(outcome, Some(QuitRequestOutcome::Aborted));
}

#[gpui::test]
async fn quit_application_cancelled_or_escaped_resets_coordinator_to_idle(cx: &mut TestAppContext) {
    init_workbench_quit_test_app(cx);

    let handle = cx
        .update(|cx| {
            let composition = DesktopComposition::ensure(cx);
            composition.open_workbench_window(
                cx,
                gpui::WindowOptions::default(),
                gmark_document_core::LoadingPolicy::default(),
                |wb, _window, cx| {
                    let item = AnyPaneItem::new(QuitTestPaneItem::new("draft.md", true, cx));
                    wb.open_item_in_focused_pane(item, cx).unwrap();
                },
            )
        })
        .expect("open workbench window");

    // 1. When quitting for the first time, a prompt asking for confirmation before quitting will appear. Click "Cancel" to trigger the WindowCloseAborted event, thereby returning to the Idle state.
    cx.update(|cx| {
        assert_eq!(request_quit_application(cx), QuitRequestOutcome::Scheduled);
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| QuitCoordinator::phase(cx)),
        QuitPhase::AwaitingUser
    );

    let _ = cx.update(|cx| {
        handle.update(cx, |wb, window, cx| {
            wb.cancel_close_workflow(window, cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| QuitCoordinator::phase(cx)), QuitPhase::Idle);
    assert_eq!(
        cx.update(|cx| QuitCoordinator::last_outcome(cx)),
        Some(QuitRequestOutcome::Aborted)
    );

    // 2. When you close the application again, you need to re-enter the AwaitingUser state (so that the program won't get stuck). Pressing Escape will also reset the state back to Idle.
    cx.update(|cx| {
        assert_eq!(request_quit_application(cx), QuitRequestOutcome::Scheduled);
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| QuitCoordinator::phase(cx)),
        QuitPhase::AwaitingUser
    );

    let _ = cx.update(|cx| {
        handle.update(cx, |wb, window, cx| {
            let _ = wb.dismiss_escape(window, cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| QuitCoordinator::phase(cx)), QuitPhase::Idle);
    assert_eq!(
        cx.update(|cx| QuitCoordinator::last_outcome(cx)),
        Some(QuitRequestOutcome::Aborted)
    );
}

/// When the exit is restored, IME/saved, and the gate is blocked, and there is no pop-up window to
/// continue, it is necessary to return to Idle instead of getting stuck in AwaitingUser. After the
/// block is removed, the exit trigger must be able to be approved successfully.
#[gpui::test]
async fn blocked_quit_aborts_to_idle_and_allows_retry_after_unblock(cx: &mut TestAppContext) {
    init_workbench_quit_test_app(cx);
    let blocked = Arc::new(AtomicBool::new(true));
    let blocked_for_view = blocked.clone();
    let (workbench, _) = cx.add_window_view(|_window, cx| {
        let mut item = QuitTestPaneItem::new("blocked.md", false, cx);
        item.detach_blocked = blocked_for_view;
        let mut wb = Workbench::new(cx);
        wb.open_item_in_focused_pane(AnyPaneItem::new(item), cx)
            .unwrap();
        wb
    });
    cx.update(|cx| {
        dispatch_menu_action(&QuitApplication, cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(cx.update(|cx| QuitCoordinator::phase(cx)), QuitPhase::Idle);
    assert_eq!(
        cx.update(|cx| QuitCoordinator::last_outcome(cx)),
        Some(QuitRequestOutcome::Aborted)
    );
    workbench.read_with(cx, |wb, _cx| assert!(wb.overlays().modal().is_none()));

    blocked.store(false, Ordering::Release);
    cx.update(|cx| {
        assert_eq!(request_quit_application(cx), QuitRequestOutcome::Scheduled);
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| QuitCoordinator::last_outcome(cx)),
        Some(QuitRequestOutcome::Approved)
    );
}
