// @author kongweiguang

//! 3.3 返工回归：只读/编码锁定合并门禁、捕获失败后的重试与显式覆盖、
//! 以及后台标签冲突另存为不得误用当前焦点文档。

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use gmark_document_core::{DocumentCapabilities, DocumentRevision, FormatId, Transaction};
use gmark_document_runtime::{DocumentId, FileIdentity};
use gmark_workbench::contracts::DocumentDiffHostHandle;
use gmark_workbench::document_diff::{
    BoundWriteError, DiffCapture, DiffScenario, DiffSnapshot, DocumentDiffHost, MergeTarget,
    TargetObservation,
};
use gmark_workbench::{
    CloseRequestOutcome, DocumentEditBlock, ExternalConflictModal, ModalDialogState, NoticeLevel,
    OverlayRequest, PaneItemEvent, SaveAsPromptRequest, Workbench,
};
use gpui::{Modifiers, TestAppContext, px, size};
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

/// 可脚本化成功或失败的差异宿主，仅模拟快照与确认门禁而不触碰真实文件。
struct FakeDiffHost {
    document_id: DocumentId,
    target_path: PathBuf,
    base_revision: DocumentRevision,
    disk_identity: FileIdentity,
    capture_error: Option<String>,
    observed_revision: AtomicU64,
    capture_calls: AtomicUsize,
    apply_calls: AtomicUsize,
    write_calls: AtomicUsize,
    forget_calls: AtomicUsize,
}

impl FakeDiffHost {
    /// 构造外部冲突捕获宿主；`capture_error` 为 Some 时模拟解码/文件读取失败。
    fn new(document_id: DocumentId, target_path: PathBuf, capture_error: Option<&str>) -> Self {
        let disk_identity = FileIdentity {
            canonical_path: target_path.clone(),
            len: 12,
            modified_nanos: Some(2),
            platform_id: Some(Arc::from("disk")),
        };
        Self {
            document_id,
            target_path,
            base_revision: DocumentRevision(1),
            disk_identity,
            capture_error: capture_error.map(str::to_owned),
            observed_revision: AtomicU64::new(1),
            capture_calls: AtomicUsize::new(0),
            apply_calls: AtomicUsize::new(0),
            write_calls: AtomicUsize::new(0),
            forget_calls: AtomicUsize::new(0),
        }
    }

    /// 构造包含一个修改块的外部冲突捕获，目标身份与观察结果保持一致。
    fn build_capture(&self) -> DiffCapture {
        let local_identity = FileIdentity {
            canonical_path: self.target_path.clone(),
            len: 11,
            modified_nanos: Some(1),
            platform_id: Some(Arc::from("local")),
        };
        let old = DiffSnapshot::shared(
            self.document_id,
            self.base_revision,
            local_identity,
            "alpha\nbeta\n",
        );
        let new = DiffSnapshot::plain("alpha\nBETA\n").with_identity(self.disk_identity.clone());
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

impl DocumentDiffHost for FakeDiffHost {
    fn capture_external_conflict(
        &self,
        _document_id: DocumentId,
        _path: &Path,
    ) -> Result<DiffCapture, String> {
        self.capture_calls.fetch_add(1, Ordering::AcqRel);
        if let Some(error) = &self.capture_error {
            return Err(error.clone());
        }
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

    fn forget_document(&self, _document_id: DocumentId) {
        self.forget_calls.fetch_add(1, Ordering::AcqRel);
    }
}

/// 安装脚本化差异宿主，供工作台全局桥接在后台任务中读取。
fn install_diff_host(cx: &mut TestAppContext, host: Arc<FakeDiffHost>) {
    cx.update(|cx| {
        cx.set_global(DocumentDiffHostHandle::new(host));
    });
}

/// 通过插件事件入口为指定条目打开外部冲突差异弹窗。
fn open_external_conflict_event(
    workbench: &gpui::Entity<Workbench>,
    item: &MockPaneItem,
    visual: &mut gpui::VisualTestContext,
) {
    visual.update(|window, cx| {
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

/// 只读与编码锁定必须在合并事务前拒绝，解除门禁后才允许宿主应用合并。
#[gpui::test]
fn read_only_and_encoding_locked_merge_are_rejected_before_apply(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("note.md");
    let doc = MockDocData::new("note.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeDiffHost::new(document_id, path, None));
    install_diff_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));

    let item = visual.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |workbench, cx| {
            let pane = workbench.focused_pane_id();
            workbench
                .open_item_in_pane(pane, item.clone().into_any(), true, cx)
                .expect("open item");
        });
        item
    });
    open_external_conflict_event(&workbench, &item, visual);
    visual.run_until_parked();
    assert_eq!(host.capture_calls.load(Ordering::Acquire), 1);
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let incoming = visual
        .debug_bounds("wb-diff-keep-incoming")
        .expect("keep incoming button");
    visual.simulate_click(incoming.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });

    item.state.lock().expect("state").edit_block = Some(DocumentEditBlock::ReadOnly);
    let apply = visual
        .debug_bounds("wb-diff-apply")
        .expect("apply merge button");
    visual.simulate_click(apply.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.apply_calls.load(Ordering::Acquire), 0);
        let notice = workbench.read(cx).last_notice().cloned();
        assert!(matches!(notice, Some((NoticeLevel::Warning, _))));
        let (_, message) = notice.expect("read-only notice");
        assert!(
            message.to_ascii_lowercase().contains("read-only"),
            "unexpected read-only notice: {message}"
        );
    });

    item.state.lock().expect("state").edit_block = Some(DocumentEditBlock::EncodingLocked);
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let apply = visual
        .debug_bounds("wb-diff-apply")
        .expect("apply merge button after encoding lock");
    visual.simulate_click(apply.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.apply_calls.load(Ordering::Acquire), 0);
        let notice = workbench.read(cx).last_notice().cloned();
        let (_, message) = notice.expect("encoding notice");
        assert!(
            message.to_ascii_lowercase().contains("encoding"),
            "unexpected encoding notice: {message}"
        );
    });

    item.state.lock().expect("state").edit_block = None;
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let apply = visual
        .debug_bounds("wb-diff-apply")
        .expect("enabled apply merge button");
    visual.simulate_click(apply.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.apply_calls.load(Ordering::Acquire), 1);
        assert!(
            workbench
                .read(cx)
                .overlays()
                .modal()
                .is_some_and(|modal| modal.kind_name() == "external_conflict")
        );
    });

    item.state.lock().expect("state").edit_block = Some(DocumentEditBlock::ReadOnly);
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let write = visual
        .debug_bounds("wb-diff-write")
        .expect("write disk button with read-only target");
    visual.simulate_click(write.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.write_calls.load(Ordering::Acquire), 0);
        assert!(workbench.read(cx).overlays().modal().is_some());
        let (_, message) = workbench
            .read(cx)
            .last_notice()
            .cloned()
            .expect("read-only write notice");
        assert!(
            message.to_ascii_lowercase().contains("read-only"),
            "unexpected read-only write notice: {message}"
        );
    });

    item.state.lock().expect("state").edit_block = Some(DocumentEditBlock::EncodingLocked);
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let write = visual
        .debug_bounds("wb-diff-write")
        .expect("write disk button with encoding lock");
    visual.simulate_click(write.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.write_calls.load(Ordering::Acquire), 0);
        assert!(workbench.read(cx).overlays().modal().is_some());
        let (_, message) = workbench
            .read(cx)
            .last_notice()
            .cloned()
            .expect("encoding write notice");
        assert!(
            message.to_ascii_lowercase().contains("encoding"),
            "unexpected encoding write notice: {message}"
        );
    });

    item.state.lock().expect("state").edit_block = None;
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let write = visual
        .debug_bounds("wb-diff-write")
        .expect("write disk button");
    visual.simulate_click(write.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert_eq!(host.forget_calls.load(Ordering::Acquire), 1);
    });
}

/// 同一 DocumentId 的其他窗格处于 IME/保存态时，合并与落盘都必须被拒绝。
#[gpui::test]
fn multi_pane_diff_gate_checks_every_view_sharing_document(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("shared.md");
    let doc = MockDocData::new("shared.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let host = Arc::new(FakeDiffHost::new(document_id, path, None));
    install_diff_host(cx, Arc::clone(&host));
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));

    let (first, second) = visual.update(|_window, cx| {
        let first = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        let second = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |workbench, cx| {
            let pane = workbench.focused_pane_id();
            workbench
                .open_item_in_pane(pane, first.clone().into_any(), true, cx)
                .expect("open first view");
            workbench
                .open_item_in_pane(pane, second.clone().into_any(), false, cx)
                .expect("open second view");
        });
        (first, second)
    });
    open_external_conflict_event(&workbench, &first, visual);
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let incoming = visual
        .debug_bounds("wb-diff-keep-incoming")
        .expect("keep incoming button");
    visual.simulate_click(incoming.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // 仅第二个窗格处于 IME，合并也必须被整体拒绝。
    second.state.lock().expect("state").edit_block = Some(DocumentEditBlock::ActiveIme);
    let apply = visual
        .debug_bounds("wb-diff-apply")
        .expect("apply button with second-pane ime");
    visual.simulate_click(apply.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.apply_calls.load(Ordering::Acquire), 0);
        let (_, message) = workbench
            .read(cx)
            .last_notice()
            .cloned()
            .expect("gate notice");
        assert!(
            message.to_ascii_lowercase().contains("ime"),
            "unexpected multi-pane gate notice: {message}"
        );
    });

    second.state.lock().expect("state").edit_block = None;
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let apply = visual.debug_bounds("wb-diff-apply").expect("enabled apply");
    visual.simulate_click(apply.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, _cx| {
        assert_eq!(host.apply_calls.load(Ordering::Acquire), 1);
    });

    // 合并后再让另一窗格进入保存态，绑定写盘同样必须被拒绝。
    second.state.lock().expect("state").edit_block = Some(DocumentEditBlock::Saving);
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let write = visual
        .debug_bounds("wb-diff-write")
        .expect("write button with second-pane saving");
    visual.simulate_click(write.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.write_calls.load(Ordering::Acquire), 0);
        assert!(
            workbench.read(cx).overlays().modal().is_some(),
            "blocked write must keep diff modal open"
        );
    });

    second.state.lock().expect("state").edit_block = None;
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let write = visual.debug_bounds("wb-diff-write").expect("enabled write");
    visual.simulate_click(write.center(), Modifiers::none());
    visual.run_until_parked();
    visual.update(|_window, cx| {
        assert_eq!(host.write_calls.load(Ordering::Acquire), 1);
        assert!(!workbench.read(cx).overlays().has_modal());
    });
}

#[path = "document_diff_rework_regressions/readonly.rs"]
mod readonly;
