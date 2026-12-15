// @author kongweiguang

//! BUG-08 回归测试：窗口级唯一 `OverlayStack` 互斥与焦点恢复不变量。
//! - 瞬态浮层之间严格互斥；
//! - 模态弹窗打开时强制自动收起瞬态浮层，且模态激活期阻止瞬态覆盖；
//! - Escape 按“瞬态优先 -> 可取消模态”收起并在浮层栈清空时恢复原编辑器焦点；
//! - 失焦只收起瞬态浮层，不误伤模态弹窗；
//! - 多窗格渲染时全窗口仅存在单点弹窗层。

mod common;

use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

use gmark_application::workflows::CloseTargetScope;
use gmark_document_core::{DocumentCapabilities, DocumentRevision, FormatId, Transaction};
use gmark_document_runtime::{DocumentId, FileIdentity};
use gmark_workbench::contracts::DocumentDiffHostHandle;
use gmark_workbench::document_diff::{
    BoundWriteError, DiffCapture, DiffScenario, DiffSnapshot, DocumentDiffHost, MergeTarget,
    TargetObservation,
};
use gmark_workbench::{
    CommandPaletteOverlay, ContextMenuOverlay, DocumentCommand, ExportProgressModal,
    ExternalConflictModal, ModalDialogState, OverlayDismissOutcome, OverlayRequest, PaneItemEvent,
    PaneSplitDirection, ResourceTitleModal, TableInsertModal, TransientOverlayState,
    UnsavedChangesModal, Workbench,
};
use gpui::{
    Focusable, Modifiers, Pixels, Point, ScrollDelta, ScrollEvent, TestAppContext, point, px, size,
};
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn overlay_stack_enforces_exclusivity_and_single_window_render(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let doc = MockDocData::new("doc.md", "# Title", None, true);
    visual_cx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open item");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split right");

            // 1. 打开命令面板
            assert!(wb.open_transient(
                TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                    query: "find".into(),
                    selected_index: 0,
                    commands: Vec::new(),
                }),
                cx,
            ));
            assert_eq!(
                wb.overlays()
                    .transient()
                    .map(TransientOverlayState::kind_name),
                Some("command_palette")
            );

            // 2. 再打开上下文菜单 -> 自动替换命令面板（瞬态互斥）
            assert!(wb.open_transient(
                TransientOverlayState::ContextMenu(ContextMenuOverlay {
                    title: None,
                    anchor_x: 40.0,
                    anchor_y: 80.0,
                    items: Vec::new(),
                }),
                cx,
            ));
            assert_eq!(
                wb.overlays()
                    .transient()
                    .map(TransientOverlayState::kind_name),
                Some("context_menu")
            );

            // 3. 打开未保存关闭模态 -> 自动收起上下文菜单
            wb.open_modal(
                ModalDialogState::UnsavedChanges(UnsavedChangesModal {
                    scope: CloseTargetScope::Window,
                    target_pane_tab: None,
                    dirty_count: 1,
                    summary: "Save changes?".into(),
                }),
                cx,
            );
            assert!(wb.overlays().has_modal());
            assert!(!wb.overlays().has_transient());

            // 4. 模态激活期禁止瞬态浮层叠加
            let rejected = wb.open_transient(
                TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                    query: "".into(),
                    selected_index: 0,
                    commands: Vec::new(),
                }),
                cx,
            );
            assert!(!rejected);
            assert!(!wb.overlays().has_transient());
            assert_eq!(
                wb.overlays().modal().map(ModalDialogState::kind_name),
                Some("unsaved_changes")
            );

            // 5. 窗口无障碍快照暴露唯一模态动作集合
            let a11y = wb.accessibility_snapshot(cx);
            assert_eq!(a11y.close_actions, vec!["Cancel", "Discard", "Save"]);
        });
    });

    // 多窗格下执行完整渲染帧，确认单点窗口级浮层栈稳定渲染无 panic。
    visual_cx.run_until_parked();
}

#[gpui::test]
fn escape_and_blur_dismiss_overlays_and_restore_focus(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let doc = MockDocData::new("focus.md", "focus content", None, false);
    let focus_handle = visual_cx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        let handle = item.view_entity.focus_handle(cx);
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open item");
        });
        window.focus(&handle, cx);
        handle
    });
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        assert!(focus_handle.is_focused(window));

        // 打开瞬态浮层，将焦点转给工作台根容器，再按 Escape 应恢复到原编辑器句柄。
        workbench.update(cx, |wb, cx| {
            assert!(wb.open_transient(
                TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                    query: "go".into(),
                    selected_index: 0,
                    commands: Vec::new(),
                }),
                cx,
            ));
            assert!(wb.overlays().saved_focus().is_some());
        });

        let wb_handle = workbench.read_with(cx, gpui::Focusable::focus_handle);
        window.focus(&wb_handle, cx);
        assert!(!focus_handle.is_focused(window));

        let dismissed = workbench.update(cx, |wb, cx| wb.dismiss_escape(window, cx));
        assert_eq!(dismissed, OverlayDismissOutcome::DismissedTransient);
        assert!(
            focus_handle.is_focused(window),
            "closing last overlay via Escape must restore original editor focus"
        );

        // 打开不可取消的导出进度模态 -> Escape 被拦截且 blur 不会关闭模态。
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::ExportProgress(ExportProgressModal {
                    label: "Exporting PDF".into(),
                    progress: Some(0.5),
                    cancellable: false,
                }),
                cx,
            );
            assert!(!wb.dismiss_on_blur(cx));
            assert_eq!(
                wb.dismiss_escape(window, cx),
                OverlayDismissOutcome::BlockedByNonDismissibleModal
            );
            assert!(wb.overlays().has_modal());
        });
    });
}

/// 可脚本化外部冲突宿主：提供固定差异与写盘计数，验证键盘默认操作绝不落盘。
struct FocusDiffHost {
    document_id: DocumentId,
    target_path: PathBuf,
    base_revision: DocumentRevision,
    disk_identity: FileIdentity,
    old_text: String,
    new_text: String,
    observed_revision: AtomicU64,
    capture_calls: AtomicUsize,
    apply_calls: AtomicUsize,
    write_calls: AtomicUsize,
}

impl FocusDiffHost {
    /// 构造带有可观察修改块和稳定磁盘身份的冲突宿主。
    fn new(document_id: DocumentId, target_path: PathBuf) -> Self {
        Self::new_with_texts(document_id, target_path, "alpha\nbeta\n", "alpha\nBETA\n")
    }

    /// 构造指定两侧文本的冲突宿主，供长行折行预览布局回归使用。
    fn new_with_texts(
        document_id: DocumentId,
        target_path: PathBuf,
        old_text: &str,
        new_text: &str,
    ) -> Self {
        let disk_identity = FileIdentity {
            canonical_path: target_path.clone(),
            len: new_text.len() as u64,
            modified_nanos: Some(2),
            platform_id: Some(Arc::from("disk")),
        };
        Self {
            document_id,
            target_path,
            base_revision: DocumentRevision(1),
            disk_identity,
            old_text: old_text.to_owned(),
            new_text: new_text.to_owned(),
            observed_revision: AtomicU64::new(1),
            capture_calls: AtomicUsize::new(0),
            apply_calls: AtomicUsize::new(0),
            write_calls: AtomicUsize::new(0),
        }
    }

    /// 生成外部冲突快照，供后台差异计算与焦点刷新回归复用。
    fn build_capture(&self) -> DiffCapture {
        let local_identity = FileIdentity {
            canonical_path: self.target_path.clone(),
            len: self.old_text.len() as u64,
            modified_nanos: Some(1),
            platform_id: Some(Arc::from("local")),
        };
        let old = DiffSnapshot::shared(
            self.document_id,
            self.base_revision,
            local_identity,
            self.old_text.clone(),
        );
        let new =
            DiffSnapshot::plain(self.new_text.clone()).with_identity(self.disk_identity.clone());
        let target = MergeTarget {
            document_id: self.document_id,
            target_path: self.target_path.clone(),
            base_revision: self.base_revision,
            disk_identity: self.disk_identity.clone(),
        };
        DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(self.document_id),
            target_path: Some(self.target_path.clone()),
            old,
            new,
            target: Some(target),
            oversize: None,
        }
    }
}

impl DocumentDiffHost for FocusDiffHost {
    fn capture_external_conflict(
        &self,
        _document_id: DocumentId,
        _path: &Path,
    ) -> Result<DiffCapture, String> {
        self.capture_calls.fetch_add(1, Ordering::AcqRel);
        Ok(self.build_capture())
    }

    fn capture_recovery_conflict(
        &self,
        _document_id: DocumentId,
    ) -> Result<Option<DiffCapture>, String> {
        Ok(None)
    }

    fn capture_files(&self, _left: &Path, _right: &Path) -> Result<DiffCapture, String> {
        Err("not used".to_owned())
    }

    fn observe_target(
        &self,
        _document_id: DocumentId,
        _path: &Path,
    ) -> Result<TargetObservation, String> {
        Ok(TargetObservation {
            document_id: self.document_id,
            target_path: self.target_path.clone(),
            local_revision: DocumentRevision(self.observed_revision.load(Ordering::Acquire)),
            disk_identity: Some(self.disk_identity.clone()),
        })
    }

    fn apply_merge_transaction(
        &self,
        _document_id: DocumentId,
        _transaction: &Transaction,
    ) -> Result<DocumentRevision, String> {
        self.apply_calls.fetch_add(1, Ordering::AcqRel);
        let next = self.base_revision.0 + 1;
        self.observed_revision.store(next, Ordering::Release);
        Ok(DocumentRevision(next))
    }

    fn write_bound_overwrite(
        &self,
        _document_id: DocumentId,
        _path: &Path,
        _expected_revision: DocumentRevision,
        _expected_disk_identity: &FileIdentity,
    ) -> Result<(), BoundWriteError> {
        self.write_calls.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}

/// 安装隔离差异宿主，仅在当前测试窗口全局生效。
fn install_focus_diff_host(cx: &mut TestAppContext, host: Arc<FocusDiffHost>) {
    cx.update(|cx| {
        cx.set_global(DocumentDiffHostHandle::new(host));
    });
}

/// 通过真实插件事件入口打开外部冲突差异弹窗，覆盖加载态到后台结果刷新。
fn open_focus_conflict_event(
    workbench: &gpui::Entity<Workbench>,
    item: &MockPaneItem,
    visual_cx: &mut gpui::VisualTestContext,
) {
    visual_cx.update(|window, cx| {
        workbench.update(cx, |workbench, cx| {
            workbench.handle_item_event(
                PaneItemEvent::RequestOverlay {
                    item_id: item.item_id,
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
}

/// 返回当前真正持有窗口焦点的模态控件标识。
fn focused_modal_control(
    workbench: &gpui::Entity<Workbench>,
    visual_cx: &mut gpui::VisualTestContext,
) -> Option<&'static str> {
    visual_cx.update(|window, cx| {
        workbench.read_with(cx, |workbench, cx| {
            workbench.overlays().modal_focused_control(&*window, cx)
        })
    })
}

/// 强制完成一帧渲染，使模态布局注册与焦点修正生效。
fn draw_modal_frame(visual_cx: &mut gpui::VisualTestContext) {
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

/// 窄窗深色冲突弹窗：打开即进入默认取消，Tab/Shift+Tab 循环且不惊扰底层编辑器，
/// Enter/Space 仅激活当前聚焦按钮，Esc 关闭后还原原编辑器焦点。
#[gpui::test]
fn conflict_modal_keyboard_focus_traps_keys_and_restores_editor_focus(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.simulate_resize(size(px(680.0), px(620.0)));
    let doc = MockDocData::new(
        "conflict.md",
        "local marker",
        Some(PathBuf::from("conflict.md")),
        true,
    );
    let document_id = doc.lock().expect("doc").document_id;
    let item = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.clone().into_any(), cx)
                .expect("open item");
        });
        item
    });
    let editor_focus = visual_cx.update(|window, cx| {
        let handle = item.view_entity.focus_handle(cx);
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
        handle
    });

    let open_conflict = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::App| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::ExternalConflict(ExternalConflictModal {
                    document_id,
                    target_path: PathBuf::from("conflict.md"),
                    message: "changed on disk".into(),
                }),
                cx,
            );
        });
    };
    visual_cx.update(|window, cx| {
        open_conflict(&workbench, cx);
        window.draw(cx).clear(cx);
    });
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    visual_cx.update(|window, _cx| {
        assert!(
            !editor_focus.is_focused(window),
            "opening conflict modal must take focus away from the editor"
        );
    });

    let cancel_bounds_focused = visual_cx
        .debug_bounds("wb-modal-conflict-cancel")
        .expect("focused cancel bounds");
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("reload"));
    draw_modal_frame(visual_cx);
    let cancel_bounds_blurred = visual_cx
        .debug_bounds("wb-modal-conflict-cancel")
        .expect("blurred cancel bounds");
    assert_eq!(
        cancel_bounds_focused, cancel_bounds_blurred,
        "focus ring must not change the button box geometry"
    );
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("save_as")
    );
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("overwrite")
    );
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    visual_cx.simulate_keystrokes("shift-tab");
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("overwrite")
    );
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_key_downs
            .is_empty(),
        "keys sent to the focused modal must never reach the obscured editor"
    );

    // 默认焦点在取消：Enter 只关闭弹窗，不重新加载也不覆盖磁盘。
    visual_cx.simulate_keystrokes("enter");
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    assert_eq!(doc.lock().expect("doc").save_count, 0);
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_commands
            .is_empty()
    );

    // 只有显式 Tab 到重新加载后 Enter 才触发当前聚焦按钮，且不写盘。
    visual_cx.update(|window, cx| {
        open_conflict(&workbench, cx);
        window.draw(cx).clear(cx);
    });
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("reload"));
    visual_cx.simulate_keystrokes("enter");
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    let commands = item.state.lock().expect("state").received_commands.clone();
    assert_eq!(
        commands,
        vec![DocumentCommand::Custom(
            "document:reload_from_disk".to_owned()
        )]
    );
    assert_eq!(doc.lock().expect("doc").save_count, 0);

    // Esc 取消并还原原焦点，仍不触发底层编辑器。
    visual_cx.update(|window, cx| {
        open_conflict(&workbench, cx);
        window.draw(cx).clear(cx);
    });
    visual_cx.simulate_keystrokes("escape");
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    assert_eq!(doc.lock().expect("doc").save_count, 0);
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_key_downs
            .is_empty()
    );
}

/// 真实差异弹窗在窄窗加载态与后台结果刷新之间保持安全焦点，Tab 跳过禁用按钮，
/// Space/Enter 仅执行当前聚焦动作且默认取消不写盘。
#[gpui::test]
fn diff_modal_background_refresh_keeps_focus_and_skips_disabled_actions(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = TempDir::new().expect("tempdir");
    let path = temp.path().join("conflict.md");
    let doc = MockDocData::new("conflict.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FocusDiffHost::new(document_id, path));
    install_focus_diff_host(cx, Arc::clone(&host));
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.simulate_resize(size(px(680.0), px(620.0)));
    let item = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.clone().into_any(), cx)
                .expect("open item");
        });
        item
    });
    let editor_focus = visual_cx.update(|window, cx| {
        let handle = item.view_entity.focus_handle(cx);
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
        handle
    });

    open_focus_conflict_event(&workbench, &item, visual_cx);
    draw_modal_frame(visual_cx);
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    visual_cx.run_until_parked();
    draw_modal_frame(visual_cx);
    assert_eq!(host.capture_calls.load(Ordering::Acquire), 1);
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("cancel"),
        "background diff result must keep focus on the still-available safe cancel action"
    );
    for selector in [
        "wb-diff-keep-incoming",
        "wb-diff-cancel",
        "wb-diff-reload",
        "wb-diff-save-as",
        "wb-diff-overwrite",
    ] {
        let bounds = visual_cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing diff action {selector}"));
        assert!(
            bounds.origin.x >= px(0.0)
                && bounds.origin.y >= px(0.0)
                && bounds.right() <= px(680.0)
                && bounds.bottom() <= px(620.0),
            "narrow diff modal action {selector} overflows viewport: {bounds:?}"
        );
    }

    // 跳过禁用的上一处/下一处/应用合并，仅在可用按钮间循环。
    for (keys, expected) in [
        ("tab", "reload"),
        ("tab", "save_as"),
        ("tab", "overwrite"),
        ("tab", "keep_local"),
        ("tab", "keep_incoming"),
        ("tab", "keep_both"),
        ("tab", "cancel"),
        ("shift-tab", "keep_both"),
        ("tab", "cancel"),
    ] {
        visual_cx.simulate_keystrokes(keys);
        assert_eq!(
            focused_modal_control(&workbench, visual_cx),
            Some(expected),
            "after {keys} expected {expected}"
        );
    }
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_key_downs
            .is_empty(),
        "diff modal Tab traversal must not leak keys to the editor"
    );
    visual_cx.simulate_keystrokes("enter");
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    assert_eq!(host.write_calls.load(Ordering::Acquire), 0);
    assert_eq!(host.apply_calls.load(Ordering::Acquire), 0);
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_commands
            .is_empty()
    );

    // 重新打开，显式聚焦到重新加载后 Space 触发当前控件；绝不覆盖磁盘。
    open_focus_conflict_event(&workbench, &item, visual_cx);
    visual_cx.run_until_parked();
    draw_modal_frame(visual_cx);
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("reload"));
    visual_cx.simulate_keystrokes("space");
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_commands
            .contains(&DocumentCommand::Custom(
                "document:reload_from_disk".to_owned()
            ))
    );
    assert_eq!(host.write_calls.load(Ordering::Acquire), 0);
    assert_eq!(host.apply_calls.load(Ordering::Acquire), 0);
}

/// 禁用步进按钮不进入 Tab 循环；聚焦按钮因状态刷新变为禁用时必须自动回退到安全取消。
#[gpui::test]
fn modal_focus_skips_disabled_buttons_and_repairs_after_refresh(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let doc = MockDocData::new("table.md", "", None, false);
    let item = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.clone().into_any(), cx)
                .expect("open item");
        });
        item
    });
    let editor_focus = visual_cx.update(|window, cx| {
        let handle = item.view_entity.focus_handle(cx);
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
        handle
    });
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::TableInsert(TableInsertModal {
                    rows: 1,
                    columns: 1,
                }),
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    // 行减、列减在 1 时禁用：Shift+Tab 必须跳过列减落到列增。
    visual_cx.simulate_keystrokes("shift-tab");
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("table_cols_inc")
    );
    visual_cx.simulate_keystrokes("enter");
    visual_cx.update(|_window, cx| {
        let Some(ModalDialogState::TableInsert(data)) = workbench.read(cx).overlays().modal()
        else {
            panic!("missing table modal");
        };
        assert_eq!((data.rows, data.columns), (1, 2));
    });
    visual_cx.simulate_keystrokes("shift-tab");
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("table_cols_dec")
    );
    visual_cx.simulate_keystrokes("space");
    draw_modal_frame(visual_cx);
    // 列减回到 1 后禁用，焦点自动回到安全取消，避免留在不可用控件上。
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    visual_cx.update(|_window, cx| {
        let Some(ModalDialogState::TableInsert(data)) = workbench.read(cx).overlays().modal()
        else {
            panic!("missing table modal");
        };
        assert_eq!((data.rows, data.columns), (1, 1));
    });
    visual_cx.simulate_keystrokes("escape");
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
}

/// 含输入框的资源标题弹窗保持输入焦点、Tab/Shift+Tab 在输入与按钮间循环，
/// 输入回车仍提交当前输入内容，Esc 取消并还原编辑器焦点。
#[gpui::test]
fn resource_title_modal_keeps_input_focus_and_cycles_tab(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let doc = MockDocData::new("title.md", "", None, false);
    let item = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.clone().into_any(), cx)
                .expect("open item");
        });
        item
    });
    let editor_focus = visual_cx.update(|window, cx| {
        let handle = item.view_entity.focus_handle(cx);
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
        handle
    });
    let open_resource_modal = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::App| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::ResourceTitle(ResourceTitleModal {
                    source_path: PathBuf::from("assets/flow.png"),
                    default_title: "Diagram".into(),
                }),
                cx,
            );
        });
    };
    visual_cx.update(|window, cx| {
        open_resource_modal(&workbench, cx);
        window.draw(cx).clear(cx);
    });
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("resource_input")
    );
    visual_cx.simulate_keystrokes("tab");
    draw_modal_frame(visual_cx);
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    visual_cx.simulate_keystrokes("shift-tab");
    draw_modal_frame(visual_cx);
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("resource_input")
    );
    visual_cx.simulate_keystrokes("shift-tab");
    draw_modal_frame(visual_cx);
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("confirm")
    );
    visual_cx.simulate_keystrokes("tab");
    draw_modal_frame(visual_cx);
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("resource_input")
    );
    visual_cx.simulate_input("x");
    visual_cx.simulate_keystrokes("enter");
    visual_cx.run_until_parked();
    draw_modal_frame(visual_cx);
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    let commands = item.state.lock().expect("state").received_commands.clone();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            DocumentCommand::Custom(raw)
                if raw.starts_with("markdown:insert_resource_with_title:")
                    && raw.ends_with('x')
        )),
        "Enter inside the focused input must submit its text, got {commands:?}"
    );

    visual_cx.update(|window, cx| {
        open_resource_modal(&workbench, cx);
        window.draw(cx).clear(cx);
    });
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("resource_input")
    );
    visual_cx.simulate_keystrokes("escape");
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    assert_eq!(doc.lock().expect("doc").save_count, 0);
}

/// 打开指定宽高的冲突弹窗并选择 KeepIncoming 生成预览，返回保留的窗口与条目上下文。
fn open_keep_incoming_preview<'a>(
    cx: &'a mut TestAppContext,
    file_name: &str,
    old_text: &str,
    new_text: &str,
    width: f32,
    height: f32,
) -> (
    TempDir,
    gpui::Entity<Workbench>,
    MockPaneItem,
    &'a mut gpui::VisualTestContext,
) {
    init_test_app(cx);
    let temp = TempDir::new().expect("tempdir");
    let path = temp.path().join(file_name);
    let doc = MockDocData::new(file_name, old_text, Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FocusDiffHost::new_with_texts(
        document_id,
        path,
        old_text,
        new_text,
    ));
    install_focus_diff_host(cx, host);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.simulate_resize(size(px(width), px(height)));
    let item = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.clone().into_any(), cx)
                .expect("open item");
        });
        item
    });
    visual_cx.update(|window, cx| {
        let handle = item.view_entity.focus_handle(cx);
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
    });
    open_focus_conflict_event(&workbench, &item, visual_cx);
    draw_modal_frame(visual_cx);
    visual_cx.run_until_parked();
    draw_modal_frame(visual_cx);
    // Cancel -> Reload -> Save As -> Overwrite -> Keep Local -> Keep Incoming。
    for _ in 0..5 {
        visual_cx.simulate_keystrokes("tab");
    }
    visual_cx.simulate_keystrokes("space");
    visual_cx.run_until_parked();
    draw_modal_frame(visual_cx);
    visual_cx.run_until_parked();
    draw_modal_frame(visual_cx);
    (temp, workbench, item, visual_cx)
}

/// 在指定窗口坐标发送一次纵向滚轮并完成重绘。
fn send_scroll(
    visual_cx: &mut gpui::VisualTestContext,
    position: Point<Pixels>,
    delta: ScrollDelta,
) {
    visual_cx.simulate_event(ScrollEvent {
        position,
        delta,
        modifiers: Modifiers::none(),
        ..Default::default()
    });
    draw_modal_frame(visual_cx);
}

/// 在指定窗口坐标发送一次像素级纵向滚轮并完成重绘，便于断言精确滚动量。
fn send_wheel(visual_cx: &mut gpui::VisualTestContext, position: Point<Pixels>, delta_y: f32) {
    send_scroll(
        visual_cx,
        position,
        ScrollDelta::Pixels(point(px(0.0), px(delta_y))),
    );
}

/// 返回预览滚动区与外层 body 可见交集内的稳定悬停点，保证滚轮命中预览而非视口外区域。
fn visible_preview_point(visual_cx: &mut gpui::VisualTestContext) -> Point<Pixels> {
    let body = visual_cx
        .debug_bounds("wb-diff-body-scroll")
        .expect("outer body scroll bounds");
    let preview = visual_cx
        .debug_bounds("wb-diff-preview-scroll")
        .expect("preview scroll bounds");
    let top = preview.top().max(body.top());
    let bottom = preview.bottom().min(body.bottom());
    assert!(
        bottom > top,
        "preview must be visibly intersected with outer body: preview={preview:?}, body={body:?}"
    );
    point(preview.center().x, top + px(f32::from(bottom - top) * 0.5))
}

/// 在当前预览可见交集中心发送一次纵向滚轮，避免调用方同时借用测试上下文。
fn send_preview_wheel(visual_cx: &mut gpui::VisualTestContext, delta_y: f32) {
    let point = visible_preview_point(visual_cx);
    send_wheel(visual_cx, point, delta_y);
}

/// 在当前预览可见交集中心发送任意单位滚轮（标准行或微小像素），保持测试复用。
fn send_preview_scroll(visual_cx: &mut gpui::VisualTestContext, delta: ScrollDelta) {
    let point = visible_preview_point(visual_cx);
    send_scroll(visual_cx, point, delta);
}

/// 切换测试窗口缩放因子并重绘到稳定状态，用于覆盖 150% DPI 下的像素滚动。
fn scale_and_redraw(visual_cx: &mut gpui::VisualTestContext, scale: f32) {
    visual_cx.simulate_scale_factor_change(scale);
    draw_modal_frame(visual_cx);
    visual_cx.run_until_parked();
    draw_modal_frame(visual_cx);
}

/// 打开长文本溢出预览并处于 150% 缩放因子，供标准/分数步进边界回归复用。
fn open_standard_boundary_preview<'a>(
    cx: &'a mut TestAppContext,
    file_name: &str,
) -> (
    TempDir,
    gpui::Entity<Workbench>,
    MockPaneItem,
    &'a mut gpui::VisualTestContext,
) {
    let paragraph =
        "长行折行预览混合 English words 用于验证窄窗内多行换行不重叠也不被压扁。".repeat(6);
    let trailing = (0..5)
        .map(|index| format!("共同段落 {index}：{paragraph}"))
        .collect::<Vec<_>>()
        .join("\n");
    let old_text = format!("旧标题\n{trailing}");
    let new_text = format!("新标题\n{trailing}");
    let (temp, workbench, item, visual_cx) =
        open_keep_incoming_preview(cx, file_name, &old_text, &new_text, 680.0, 570.0);
    scale_and_redraw(visual_cx, 1.5);
    (temp, workbench, item, visual_cx)
}

/// 从预览内层起点按给定步进滚到底部，断言内层滚动期间外层不动，
/// 到边界后的同一事件只向外层传递一次完整步进量。
fn assert_preview_boundary_handoff(
    visual_cx: &mut gpui::VisualTestContext,
    mut step: impl FnMut() -> ScrollDelta,
    expected_pixels: f32,
    max_steps: usize,
    label: &str,
) {
    let preview_start = visual_cx
        .debug_bounds("wb-diff-preview-scroll")
        .expect("preview bounds at start");
    let line_start = visual_cx
        .debug_bounds("wb-diff-preview-line-0")
        .expect("line bounds at start");
    let relative_start = line_start.top() - preview_start.top();
    send_preview_scroll(visual_cx, step());
    let preview = visual_cx
        .debug_bounds("wb-diff-preview-scroll")
        .expect("preview bounds after first step");
    let line = visual_cx
        .debug_bounds("wb-diff-preview-line-0")
        .expect("line bounds after first step");
    let mut relative = line.top() - preview.top();
    assert!(
        relative < relative_start,
        "{label}: first step must scroll inner preview"
    );
    assert!(
        (preview.top() - preview_start.top()).abs() < px(0.5),
        "{label}: outer body moved while inner could scroll"
    );
    let mut container_top = preview.top();
    for _ in 0..max_steps {
        send_preview_scroll(visual_cx, step());
        let preview = visual_cx
            .debug_bounds("wb-diff-preview-scroll")
            .expect("preview bounds in loop");
        let line = visual_cx
            .debug_bounds("wb-diff-preview-line-0")
            .expect("line bounds in loop");
        let next_relative = line.top() - preview.top();
        if (next_relative - relative).abs() < px(0.05) {
            let outer_shift = f32::from(container_top - preview.top());
            assert!(
                (outer_shift - expected_pixels).abs() < 0.75,
                "{label}: boundary must pass exact {expected_pixels}px to outer once, got {outer_shift}"
            );
            return;
        }
        assert!(
            (preview.top() - container_top).abs() < px(0.5),
            "{label}: outer body moved while preview still had scroll room"
        );
        let shift = f32::from(relative - next_relative);
        assert!(
            shift > 0.0 && shift <= expected_pixels + 0.75,
            "{label}: inner scroll step out of range: {shift}"
        );
        relative = next_relative;
        container_top = preview.top();
    }
    panic!("{label}: preview never reached its bottom boundary");
}

/// 窄窗长行合并预览在超过 140px 预览视口时必须保持折行行高与滚动溢出，
/// 不得因 flex 压缩导致相邻行重叠或贴到边框。
#[gpui::test]
fn diff_preview_long_wrapped_lines_keep_line_height_without_overlap(cx: &mut TestAppContext) {
    let long_line =
        "长行折行预览混合 English words 用于验证窄窗内多行换行不重叠也不被压扁。".repeat(14);
    let old_text = format!("{long_line}\nOLD_TAIL");
    let new_text = format!("{long_line}\nNEW_TAIL");
    let (_temp, _workbench, _item, visual_cx) =
        open_keep_incoming_preview(cx, "preview-wrap.md", &old_text, &new_text, 680.0, 620.0);

    let scroll = visual_cx
        .debug_bounds("wb-diff-preview-scroll")
        .expect("preview scroll bounds");
    let first = visual_cx
        .debug_bounds("wb-diff-preview-line-0")
        .expect("first preview line bounds");
    let second = visual_cx
        .debug_bounds("wb-diff-preview-line-1")
        .expect("second preview line bounds");
    assert!(
        first.size.height > px(140.0),
        "wrapped long preview line must keep its natural wrapped height instead of flex-shrinking: {first:?}"
    );
    assert!(
        second.top() >= first.bottom(),
        "wrapped preview lines must not overlap: first={first:?}, second={second:?}"
    );
    assert!(
        first.bottom() > scroll.bottom(),
        "long preview must overflow and remain scrollable inside the bounded panel: line={first:?}, scroll={scroll:?}"
    );
}

/// 预览内层有滚动余量时滚轮只移动预览精确滚动量，外层 body 不动；
/// 预览到达上/下边界后同一滚轮量自然传递给外层并可回滚恢复原位置。
#[gpui::test]
fn diff_preview_wheel_is_isolated_then_chains_at_scroll_boundaries(cx: &mut TestAppContext) {
    let paragraph =
        "长行折行预览混合 English words 用于验证窄窗内多行换行不重叠也不被压扁。".repeat(6);
    let trailing = (0..5)
        .map(|index| format!("共同段落 {index}：{paragraph}"))
        .collect::<Vec<_>>()
        .join("\n");
    let old_text = format!("旧标题\n{trailing}");
    let new_text = format!("新标题\n{trailing}");
    let (_temp, _workbench, _item, visual_cx) =
        open_keep_incoming_preview(cx, "preview-wheel.md", &old_text, &new_text, 680.0, 620.0);

    let preview_before = visual_cx
        .debug_bounds("wb-diff-preview-scroll")
        .expect("preview scroll bounds");
    let line_before = visual_cx
        .debug_bounds("wb-diff-preview-line-0")
        .expect("first preview line bounds");

    send_preview_wheel(visual_cx, -24.0);
    let preview_after = visual_cx
        .debug_bounds("wb-diff-preview-scroll")
        .expect("preview bounds after wheel");
    let line_after = visual_cx
        .debug_bounds("wb-diff-preview-line-0")
        .expect("line bounds after wheel");
    assert!(
        (preview_after.top() - preview_before.top()).abs() < px(0.5),
        "preview wheel must not move outer body while inner can scroll: before={preview_before:?}, after={preview_after:?}"
    );
    let first_scroll = f32::from(line_before.top() - line_after.top());
    assert!(
        (first_scroll - 24.0).abs() < 0.6,
        "inner preview must consume exact wheel amount, got {first_scroll}"
    );

    let mut relative = line_after.top() - preview_after.top();
    let mut container_top = preview_after.top();
    let mut chained_bottom = false;
    for _ in 0..80 {
        send_preview_wheel(visual_cx, -24.0);
        let preview = visual_cx
            .debug_bounds("wb-diff-preview-scroll")
            .expect("preview bounds at bottom loop");
        let line = visual_cx
            .debug_bounds("wb-diff-preview-line-0")
            .expect("line bounds at bottom loop");
        let next_relative = line.top() - preview.top();
        if (next_relative - relative).abs() < px(0.1) {
            let outer_shift = f32::from(container_top - preview.top());
            assert!(
                (outer_shift - 24.0).abs() < 0.6,
                "bottom boundary wheel must pass exact amount to outer body, got {outer_shift}"
            );
            chained_bottom = true;
            container_top = preview.top();
            break;
        }
        assert!(
            (preview.top() - container_top).abs() < px(0.5),
            "outer body moved while preview still had remaining scroll room"
        );
        let step = f32::from(relative - next_relative);
        assert!(
            step > 0.0 && step <= 24.1,
            "inner preview scroll step out of range: {step}"
        );
        relative = next_relative;
        container_top = preview.top();
    }
    assert!(chained_bottom, "preview never reached its bottom boundary");

    let mut chained_top = false;
    for _ in 0..120 {
        send_preview_wheel(visual_cx, 24.0);
        let preview = visual_cx
            .debug_bounds("wb-diff-preview-scroll")
            .expect("preview bounds at top loop");
        let line = visual_cx
            .debug_bounds("wb-diff-preview-line-0")
            .expect("line bounds at top loop");
        let next_relative = line.top() - preview.top();
        if (next_relative - relative).abs() < px(0.1) {
            let outer_shift = f32::from(preview.top() - container_top);
            assert!(
                (outer_shift - 24.0).abs() < 0.6,
                "top boundary wheel must pass exact amount to outer body, got {outer_shift}"
            );
            chained_top = true;
            break;
        }
        assert!(
            (preview.top() - container_top).abs() < px(0.5),
            "outer body moved while preview scrolled back up"
        );
        let step = f32::from(next_relative - relative);
        assert!(
            step > 0.0 && step <= 24.1,
            "inner preview up-scroll step out of range: {step}"
        );
        relative = next_relative;
        container_top = preview.top();
    }
    assert!(chained_top, "preview never reached its top boundary");
    let preview_restored = visual_cx
        .debug_bounds("wb-diff-preview-scroll")
        .expect("preview bounds after return");
    assert!(
        (preview_restored.top() - preview_before.top()).abs() < px(0.6),
        "outer body should return to original offset after boundary chaining: before={preview_before:?}, restored={preview_restored:?}"
    );
}

/// 150% 缩放因子下标准 3 行滚轮（-120 notch）在预览底边必须精确向外层交接一次。
#[gpui::test]
fn diff_preview_boundary_handoff_standard_notch_at_fractional_dpi(cx: &mut TestAppContext) {
    let (_temp, _workbench, _item, visual_cx) =
        open_standard_boundary_preview(cx, "preview-standard-dpi.md");
    let line_height = visual_cx.update(|window, _cx| f32::from(window.line_height()));
    let expected = line_height * 3.0;
    assert_preview_boundary_handoff(
        visual_cx,
        || ScrollDelta::Lines(point(0.0, -3.0)),
        expected,
        80,
        "standard notch at 150% DPI",
    );
}

/// 150% 分数像素标准步进（等价缩放到非整数逻辑像素的 -120 notch）在底边不得被浮点残差吞掉。
#[gpui::test]
fn diff_preview_boundary_handoff_fractional_standard_step_crosses_boundary(
    cx: &mut TestAppContext,
) {
    let (_temp, _workbench, _item, visual_cx) =
        open_standard_boundary_preview(cx, "preview-fractional-standard.md");
    assert_preview_boundary_handoff(
        visual_cx,
        || ScrollDelta::Pixels(point(px(0.0), px(-78.3))),
        78.3,
        80,
        "fractional standard step at 150% DPI",
    );
}

/// 150% 缩放因子下微小 1px 步进同样保持精确内滚与边界单次交接，不依赖固定步长。
#[gpui::test]
fn diff_preview_boundary_handoff_micro_step_at_fractional_dpi(cx: &mut TestAppContext) {
    let long_line =
        "长行折行预览混合 English words 用于验证窄窗内多行换行不重叠也不被压扁。".repeat(12);
    let old_text = format!("{long_line}\nOLD_TAIL");
    let new_text = format!("{long_line}\nNEW_TAIL");
    let (_temp, _workbench, _item, visual_cx) = open_keep_incoming_preview(
        cx,
        "preview-micro-dpi.md",
        &old_text,
        &new_text,
        680.0,
        560.0,
    );
    scale_and_redraw(visual_cx, 1.5);
    assert_preview_boundary_handoff(
        visual_cx,
        || ScrollDelta::Pixels(point(px(0.0), px(-1.0))),
        1.0,
        120,
        "micro pixel step at 150% DPI",
    );
}

/// 预览内容不足一屏时内层不消费滚轮，滚轮自然传给外层 body；
/// 外层自身区域滚轮仍保持原有滚动能力。
#[gpui::test]
fn diff_preview_without_overflow_passes_wheel_to_outer_body(cx: &mut TestAppContext) {
    let trailing = (0..4)
        .map(|index| format!("共同短段 {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    let old_text = format!("旧标题\n{trailing}");
    let new_text = format!("新标题\n{trailing}");
    let (_temp, _workbench, _item, visual_cx) =
        open_keep_incoming_preview(cx, "preview-pass.md", &old_text, &new_text, 680.0, 590.0);

    let preview_before = visual_cx
        .debug_bounds("wb-diff-preview-scroll")
        .expect("preview bounds");
    let line_before = visual_cx
        .debug_bounds("wb-diff-preview-line-0")
        .expect("preview line bounds");
    let relative_before = line_before.top() - preview_before.top();

    send_preview_wheel(visual_cx, -24.0);
    let preview_after = visual_cx
        .debug_bounds("wb-diff-preview-scroll")
        .expect("preview bounds after outer pass");
    let line_after = visual_cx
        .debug_bounds("wb-diff-preview-line-0")
        .expect("preview line bounds after outer pass");
    assert!(
        ((line_after.top() - preview_after.top()) - relative_before).abs() < px(0.5),
        "non-overflowing preview must not consume vertical scroll"
    );
    assert!(
        (f32::from(preview_before.top() - preview_after.top()) - 24.0).abs() < 0.6,
        "wheel over non-scrollable preview must pass exact delta to outer body"
    );

    let body = visual_cx
        .debug_bounds("wb-diff-body-scroll")
        .expect("outer body bounds");
    let outside = point(body.left() + px(8.0), body.top() + px(8.0));
    send_wheel(visual_cx, outside, 24.0);
    let preview_restored = visual_cx
        .debug_bounds("wb-diff-preview-scroll")
        .expect("preview bounds after outer wheel");
    assert!(
        (preview_restored.top() - preview_before.top()).abs() < px(0.6),
        "outer body wheel outside preview must remain scrollable"
    );
}
