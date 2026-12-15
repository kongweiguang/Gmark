// @author kongweiguang

//! B 阶段回归：低打扰入口、保存小框（默认查看差异/左更多右取消与查看差异）、
//! 首次保存才发现冲突、自动保存不弹窗、跨标签冻结目标、写前复核与失败重试、
//! 外删分支、另存副本、关闭流程与未保存比较草稿确认。

mod common;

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

/// 可脚本化冲突宿主：记录冻结绑定与写盘次数，支持过期、外删与失败注入。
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
}

impl FakeConflictHost {
    /// 构造外部修改冲突宿主；磁盘身份与修订在打开小框时被冻结。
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
        }
    }

    /// 构造磁盘缺失冲突宿主；端口观察返回 Deleted 且无磁盘身份。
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
}

/// 供 C 独立比较标签使用的脚本化端口；捕获固定本地/磁盘差异，保存固定成功。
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

    // Esc 回原稿：不写盘、不丢编辑。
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
    // 左对齐紧凑菜单：同宽同左缘、30px 行高，文案不再居中参差。
    assert_eq!(use_disk.origin.x, overwrite.origin.x);
    assert_eq!(overwrite.origin.x, save_copy.origin.x);
    assert_eq!(use_disk.size.width, overwrite.size.width);
    assert_eq!(overwrite.size.width, save_copy.size.width);
    assert!(use_disk.size.width > px(280.0));
    assert_eq!(use_disk.size.height, px(30.0));
    // 再次 Space 收起后焦点仍在“更多选项”，Tab 可继续到取消与查看差异。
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

    // Tab 点与底栏入口按原文档身份打开，不误用其他标签。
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
fn more_options_confirm_overwrite_uses_frozen_target_after_focus_moves(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path_a = dir.path().join("alpha.md");
    let path_b = dir.path().join("beta.md");
    let doc_a = MockDocData::new("alpha.md", "alpha body", Some(path_a.clone()), true);
    let doc_b = MockDocData::new("beta.md", "beta body", Some(path_b.clone()), true);
    let id_a = doc_a.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id_a, path_a.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item_a = visual.update(|_, cx| open_doc(&workbench, &doc_a, cx));
    let item_b = visual.update(|_, cx| open_doc(&workbench, &doc_b, cx));
    visual.update(|window, cx| {
        let (pane, tab_a) = workbench
            .read(cx)
            .locate_item(item_a.item_id())
            .expect("alpha tab");
        workbench.update(cx, |wb, cx| {
            let _ = wb.set_active_tab(pane, tab_a, window, cx);
        });
    });

    let _ = trigger_save(&workbench, visual);
    draw(visual);
    // 焦点漂移到另一标签，小框动作仍必须绑定冻结的 alpha 文档。
    visual.update(|window, cx| {
        let (pane, tab_b) = workbench
            .read(cx)
            .locate_item(item_b.item_id())
            .expect("beta tab");
        workbench.update(cx, |wb, cx| {
            let _ = wb.set_active_tab(pane, tab_b, window, cx);
        });
    });
    click_selector(visual, "wb-conflict-chooser-more");
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-more-panel")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-use-disk")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-overwrite")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-save-copy")
            .is_some()
    );
    click_selector(visual, "wb-conflict-chooser-overwrite");
    assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
    assert!(visual.debug_bounds("wb-conflict-chooser-confirm").is_some());
    assert!(visual.debug_bounds("wb-conflict-chooser-back").is_some());
    // 确认阶段默认焦点为安全返回，Enter 不会误覆盖。
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("cancel")
        );
    });
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 1);
        let expected = host
            .last_expected
            .lock()
            .expect("expected")
            .clone()
            .expect("recorded expected");
        assert_eq!(expected.document_id, id_a);
        assert_eq!(expected.path, path_a);
        assert_eq!(expected.document_revision, DocumentRevision(3));
        assert!(expected.disk_identity.is_some());
        assert_eq!(expected.kind, ConflictKind::Modified);
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert!(doc_b.lock().expect("doc").dirty);
        assert_eq!(doc_b.lock().expect("doc").save_count, 0);
        assert!(
            !item_a
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
        );
        assert!(
            !item_b
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
        );
    });
}

#[gpui::test]
fn cross_pane_focus_switch_keeps_chooser_bound_to_conflicted_document(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("panes.md");
    let doc = MockDocData::new("panes.md", "pane body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1180.0), px(760.0)));
    let _ = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.split_focused(
                gmark_workbench::PaneSplitDirection::Right,
                true,
                None,
                window,
                cx,
            )
            .expect("split shared document");
        });
    });
    draw(visual);
    let _ = trigger_save(&workbench, visual);
    draw(visual);
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.focus_adjacent(gmark_workbench::FocusDirection::Left, window, cx);
        });
    });
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-overwrite");
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 1);
        let expected = host
            .last_expected
            .lock()
            .expect("expected")
            .clone()
            .expect("recorded expected");
        assert_eq!(expected.document_id, id);
        assert_eq!(expected.path, path);
        assert!(workbench.read(cx).overlays().modal().is_none());
    });
}

#[gpui::test]
fn stale_before_write_is_rejected_and_failed_write_retries(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("retry.md");
    let doc = MockDocData::new("retry.md", "retry body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let _ = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    let _ = trigger_save(&workbench, visual);
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-use-disk");
    host.set_revision(DocumentRevision(9));
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.reload_calls.load(Ordering::Acquire), 0);
        assert!(doc.lock().expect("doc").dirty);
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ));
    });
    assert!(visual.debug_bounds("wb-conflict-chooser-error").is_some());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    draw(visual);

    host.push_failure(ConflictWriteError::Failed("sharing violation".to_owned()));
    let _ = trigger_save(&workbench, visual);
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-overwrite");
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 1);
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ));
        assert!(doc.lock().expect("doc").dirty);
    });
    assert!(visual.debug_bounds("wb-conflict-chooser-error").is_some());
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 2);
        assert!(workbench.read(cx).overlays().modal().is_none());
    });
}

#[gpui::test]
fn deleted_conflict_omits_view_diff_and_use_disk_and_confirms_recreate_safe_close(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("gone.md");
    let doc = MockDocData::new("gone.md", "keep me", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::deleted(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    let _ = trigger_save(&workbench, visual);
    draw(visual);
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-view-diff")
            .is_none()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-save-copy")
            .is_some()
    );
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("conflict_save_copy")
        );
    });
    click_selector(visual, "wb-conflict-chooser-more");
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-use-disk")
            .is_none()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-recreate")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("wb-conflict-chooser-safe-close")
            .is_some()
    );

    // 外删重建前同名文件重新出现：旧确认必须失效，不覆盖新文件。
    click_selector(visual, "wb-conflict-chooser-recreate");
    host.set_kind(ConflictKind::Modified);
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
        assert!(workbench.read(cx).overlays().has_modal());
        assert!(doc.lock().expect("doc").dirty);
    });
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    draw(visual);

    // 安全关闭走既有未保存确认，取消后标签与编辑仍在。
    host.set_kind(ConflictKind::Deleted);
    let _ = trigger_save(&workbench, visual);
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-safe-close");
    visual.update(|_, cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::UnsavedChanges(_))
        ));
        assert!(workbench.read(cx).locate_item(item.item_id()).is_some());
    });
}

#[gpui::test]
fn save_copy_prompts_path_and_calls_protected_port_with_original_binding(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("note.md");
    let dest = dir.path().join("note (copy).md");
    let doc = MockDocData::new("note.md", "local body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let _ = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    let _ = trigger_save(&workbench, visual);
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    draw(visual);
    let save_copy = visual
        .debug_bounds("wb-conflict-chooser-save-copy")
        .expect("save copy");
    visual.simulate_click(save_copy.center(), Modifiers::none());
    visual.simulate_new_path_selection(|_| Some(dest.clone()));
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        assert_eq!(host.save_copy_calls.load(Ordering::Acquire), 1);
        let expected = host
            .last_expected
            .lock()
            .expect("expected")
            .clone()
            .expect("recorded expected");
        assert_eq!(expected.document_id, id);
        assert_eq!(expected.path, path);
        assert_eq!(
            host.last_destination.lock().expect("dest").as_deref(),
            Some(dest.as_path())
        );
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert!(doc.lock().expect("doc").dirty);
    });
}

#[gpui::test]
fn first_save_discovered_conflict_opens_chooser_but_autosave_event_does_not(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("first.md");
    let doc = MockDocData::new("first.md", "first body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    host.set_active(false);
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    // 已知状态为空，手动保存派发给插件；插件随后回传首次发现的外部冲突事件。
    let _ = trigger_save(&workbench, visual);
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_commands
            .contains(&DocumentCommand::Save)
    );
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item.item_id(),
                    request: OverlayRequest::OpenCustomModal {
                        kind: "external_conflict".into(),
                        title: "Conflict".into(),
                        detail: "changed on disk".into(),
                    },
                },
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();
    draw(visual);
    visual.update(|window, cx| {
        match workbench.read(cx).overlays().modal() {
            Some(ModalDialogState::ConflictChooser(chooser)) => {
                assert_eq!(chooser.target.document_id, id);
                assert_eq!(chooser.target.path, path);
                assert_eq!(chooser.target.kind, ConflictChooserKind::Modified);
                assert_eq!(chooser.activity, ConflictChooserActivity::Ready);
                assert!(chooser.target.disk_identity.is_some());
            }
            other => panic!("expected new chooser, got {other:?}"),
        }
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

    // 自动保存/后台检测回传同类事件时不得弹窗或回流旧模态。
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item.item_id(),
                    request: OverlayRequest::OpenCustomModal {
                        kind: "external_conflict".into(),
                        title: "Conflict".into(),
                        detail: "changed on disk".into(),
                    },
                },
                window,
                cx,
            );
        });
    });
    draw(visual);
    visual.update(|_, cx| {
        assert!(workbench.read(cx).overlays().modal().is_none());
    });
}

#[gpui::test]
fn old_external_conflict_modal_is_never_opened_when_conflict_host_is_installed(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("legacy.md");
    let doc = MockDocData::new("legacy.md", "legacy body", Some(path.clone()), false);
    let id = doc.lock().expect("doc").document_id;
    install_host(cx, Arc::new(FakeConflictHost::modified(id, path)));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item.item_id(),
                    request: OverlayRequest::OpenCustomModal {
                        kind: "external_conflict".into(),
                        title: "Conflict".into(),
                        detail: "changed on disk".into(),
                    },
                },
                window,
                cx,
            );
        });
    });
    draw(visual);
    visual.update(|_, cx| {
        assert!(!matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ExternalConflict(_) | ModalDialogState::DocumentDiff(_))
        ));
    });
}

#[gpui::test]
fn close_flow_cancel_aborts_and_overwrite_continues_close(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("close.md");
    let doc = MockDocData::new("close.md", "dirty close", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    doc.lock().expect("doc").has_external_conflict = true;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));

    visual.update(|window, cx| {
        let (pane, tab) = workbench.read(cx).locate_item(item.item_id()).expect("tab");
        let outcome = workbench.update(cx, |wb, cx| wb.request_close_tab(pane, tab, window, cx));
        assert!(matches!(
            outcome,
            CloseRequestOutcome::PromptingUser { dirty_count: 1 }
        ));
        let _ = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
    });
    draw(visual);
    visual.update(|_, cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(chooser)) if chooser.target.close_flow
        ));
    });
    click_selector(visual, "wb-conflict-chooser-cancel");
    visual.update(|_, cx| {
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert!(workbench.read(cx).locate_item(item.item_id()).is_some());
        assert!(doc.lock().expect("doc").dirty);
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
    });

    visual.update(|window, cx| {
        let (pane, tab) = workbench.read(cx).locate_item(item.item_id()).expect("tab");
        let _ = workbench.update(cx, |wb, cx| wb.request_close_tab(pane, tab, window, cx));
        let _ = workbench.update(cx, |wb, cx| wb.confirm_close_save(window, cx));
    });
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-overwrite");
    click_selector(visual, "wb-conflict-chooser-confirm");
    visual.update(|_, cx| {
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 1);
        assert!(workbench.read(cx).locate_item(item.item_id()).is_none());
    });
}

#[gpui::test]
fn tab_and_status_entries_are_clickable_and_bound_to_original_document(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("entry.md");
    let doc = MockDocData::new("entry.md", "entry body", Some(path.clone()), false);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    install_diff_port(cx, &host);
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1180.0), px(760.0)));
    visual.update(|_, cx| {
        workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(
                Box::new(StandardChromeSlot::for_workbench(cx.entity().downgrade())),
                cx,
            );
        });
    });
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    draw(visual);
    assert!(visual.debug_bounds("wb-status-conflict").is_some());
    assert!(visual.debug_bounds("ui-tab-conflict-0").is_some());

    // 底栏点击打开原文档比较，不触发保存。
    click_selector(visual, "wb-status-conflict");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        let wb = workbench.read(cx);
        let diff_tab = wb
            .pane_tree()
            .all_tabs()
            .into_iter()
            .find(|(_, entry)| is_conflict_diff_item(&entry.item, cx));
        let (pane, entry) = diff_tab.expect("status entry opens conflict diff");
        assert_eq!(conflict_diff_origin_document_id(&entry.item, cx), Some(id));
        assert!(wb.overlays().modal().is_none());
        assert!(
            !item
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
        );
        // 关闭干净比较标签回到原稿，再点 Tab 琥珀点仍能打开同一比较。
        let _ = (pane, entry.tab_id);
    });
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
        let _ = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(diff_pane, diff_tab, window, cx)
        });
    });
    draw(visual);
    assert!(visual.debug_bounds("ui-tab-conflict-0").is_some());
    click_selector(visual, "ui-tab-conflict-0");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        let wb = workbench.read(cx);
        assert!(wb.pane_tree().all_tabs().into_iter().any(|(_, entry)| {
            is_conflict_diff_item(&entry.item, cx)
                && conflict_diff_origin_document_id(&entry.item, cx) == Some(id)
        }));
    });
}

#[gpui::test]
fn render_path_never_calls_disk_observe_and_working_modal_blocks_duplicate_and_escape(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("slow.md");
    let doc = MockDocData::new("slow.md", "slow body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path));
    install_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let _ = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    // 多帧渲染只允许读内存冲突状态，不得触发磁盘 observe/capture。
    for _ in 0..3 {
        draw(visual);
    }
    assert_eq!(host.observe_calls.load(Ordering::Acquire), 0);
    assert_eq!(host.capture_calls.load(Ordering::Acquire), 0);

    let _ = trigger_save(&workbench, visual);
    draw(visual);
    click_selector(visual, "wb-conflict-chooser-more");
    click_selector(visual, "wb-conflict-chooser-overwrite");
    assert_eq!(host.observe_calls.load(Ordering::Acquire), 0);
    // 进入 Working 状态（后台写盘尚未完成）：Esc 与取消必须被阻止，按钮不可重复触发。
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            if let Some(ModalDialogState::ConflictChooser(chooser)) = wb.overlays().modal().cloned()
            {
                let mut working = chooser;
                working.set_activity(ConflictChooserActivity::Working);
                wb.open_modal(ModalDialogState::ConflictChooser(working), cx);
            }
            let handled = wb.dismiss_escape(window, cx);
            assert_eq!(
                handled,
                gmark_workbench::OverlayDismissOutcome::BlockedByNonDismissibleModal
            );
            assert!(wb.dispatch_modal_accessibility_action(0, window, cx));
            assert!(matches!(
                wb.overlays().modal(),
                Some(ModalDialogState::ConflictChooser(chooser))
                    if chooser.activity == ConflictChooserActivity::Working
            ));
        });
    });
    draw(visual);
    let confirm = visual
        .debug_bounds("wb-conflict-chooser-confirm")
        .expect("confirm button");
    visual.simulate_click(confirm.center(), Modifiers::none());
    visual.update(|_, cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(chooser))
                if chooser.activity == ConflictChooserActivity::Working
        ));
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
    });
    // 恢复 Ready 后 Esc 可正常回原稿，不暗中写盘。
    visual.update(|_, cx| {
        workbench.update(cx, |wb, cx| {
            if let Some(ModalDialogState::ConflictChooser(chooser)) = wb.overlays().modal().cloned()
            {
                let mut ready = chooser;
                ready.set_activity(ConflictChooserActivity::Ready);
                wb.open_modal(ModalDialogState::ConflictChooser(ready), cx);
            }
        });
    });
    draw(visual);
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert_eq!(host.overwrite_calls.load(Ordering::Acquire), 0);
        assert!(doc.lock().expect("doc").dirty);
    });
}

#[gpui::test]
fn accessibility_save_action_routes_through_conflict_chooser(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("uia.md");
    let doc = MockDocData::new("uia.md", "uia body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path));
    install_host(cx, host);
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    let handled = visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.dispatch_accessibility_action(PaneAccessibilityAction::ActivateSave, window, cx)
        })
    });
    assert!(handled);
    draw(visual);
    visual.update(|_, cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ));
        assert!(
            !item
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
        );
    });
}

#[gpui::test]
fn ctrl_s_keybinding_uses_same_conflict_chooser_path(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("shortcut.md");
    let doc = MockDocData::new("shortcut.md", "shortcut body", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path));
    install_host(cx, host);
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    let item = visual.update(|window, cx| {
        let item = open_doc(&workbench, &doc, cx);
        window.focus(&item.focus_handle(cx), cx);
        item
    });
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    draw(visual);
    visual.update(|_, cx| {
        assert!(matches!(
            workbench.read(cx).overlays().modal(),
            Some(ModalDialogState::ConflictChooser(_))
        ));
        assert!(
            !item
                .state
                .lock()
                .expect("state")
                .received_commands
                .contains(&DocumentCommand::Save)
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
fn dirty_conflict_diff_tab_close_requires_confirmation_and_cancel_keeps_draft(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("draft.md");
    let doc = MockDocData::new("draft.md", "alpha\nbeta\n", Some(path.clone()), true);
    let id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeConflictHost::modified(id, path.clone()));
    install_host(cx, Arc::clone(&host));
    install_diff_port(cx, &host);
    let (workbench, visual) = cx.add_window_view(|_, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let origin_item = visual.update(|_, cx| open_doc(&workbench, &doc, cx));
    let (diff_pane, diff_tab) = visual.update(|window, cx| {
        workbench
            .update(cx, |wb, cx| {
                open_or_focus_conflict_diff(
                    wb,
                    ConflictDiffRequest::new(id, path.clone())
                        .with_source_item(origin_item.item_id()),
                    window,
                    cx,
                )
            })
            .expect("open diff")
    });
    visual.run_until_parked();
    draw(visual);
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("X");
    visual.run_until_parked();
    let diff_item = visual.update(|_, cx| {
        let entry = workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("diff tab")
            .item
            .clone();
        assert!(has_unsaved_draft(&entry, cx));
        entry
    });

    let outcome = visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.request_close_tab(diff_pane, diff_tab, window, cx)
        })
    });
    assert_eq!(
        outcome,
        CloseRequestOutcome::PromptingUser { dirty_count: 1 }
    );
    draw(visual);
    assert!(
        visual
            .debug_bounds("wb-modal-conflict-draft-close")
            .is_some()
    );
    assert!(visual.debug_bounds("wb-conflict-draft-keep").is_some());
    assert!(visual.debug_bounds("wb-conflict-draft-discard").is_some());
    visual.update(|window, cx| {
        assert_eq!(
            workbench
                .read(cx)
                .overlays()
                .modal_focused_control(window, cx),
            Some("cancel")
        );
    });
    click_selector(visual, "wb-conflict-draft-keep");
    visual.update(|_, cx| {
        assert!(workbench.read(cx).overlays().modal().is_none());
        assert!(
            workbench
                .read(cx)
                .pane_tree()
                .tab(diff_pane, diff_tab)
                .is_some()
        );
        assert!(has_unsaved_draft(&diff_item, cx));
    });

    visual.update(|window, cx| {
        let _ = workbench.update(cx, |wb, cx| {
            wb.request_close_tab(diff_pane, diff_tab, window, cx)
        });
    });
    draw(visual);
    click_selector(visual, "wb-conflict-draft-discard");
    visual.update(|window, cx| {
        let wb = workbench.read(cx);
        assert!(wb.pane_tree().tab(diff_pane, diff_tab).is_none());
        assert!(wb.overlays().modal().is_none());
        let (origin_pane, origin_tab) = wb
            .locate_item(origin_item.item_id())
            .expect("origin still mounted");
        assert_eq!(wb.focused_pane_id(), origin_pane);
        assert_eq!(
            wb.pane_tree().focused_tab().map(|entry| entry.tab_id),
            Some(origin_tab)
        );
        let _ = window;
    });
}
