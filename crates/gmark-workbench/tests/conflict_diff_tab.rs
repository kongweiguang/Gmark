// @author kongweiguang

//! 独立冲突 Diff 标签的 GPUI 集成回归：标签策略/去重/不串文档、过期标记与
//! 合并并保存成功关闭回原稿、失败保留草稿可重试。

mod common;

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

/// 脚本化冲突端口：捕获固定一对本地/磁盘快照，保存结果由测试队列控制，
/// 并记录每次请求以验证冻结目标、草稿文本与调用次数。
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
    /// 为指定文档构造端口，本地与磁盘各有一个修改块。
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

    /// 预置重比捕获或失败，模拟原稿继续编辑及确认重置后的读取失败。
    fn push_capture_result(&self, result: Result<DiffCapture, String>) {
        self.capture_results
            .lock()
            .expect("capture results lock")
            .push_back(result);
    }

    /// 预置下一次（或多次）保存结果，按 FIFO 消费以便验证重试与过期路径。
    fn push_save_result(&self, result: Result<ConflictSaveOutcome, ConflictSaveError>) {
        self.save_results
            .lock()
            .expect("save results lock")
            .push_back(result);
    }

    /// 返回最近一次保存请求，便于核对冻结绑定与草稿内容。
    fn last_save_request(&self) -> Option<ConflictSaveRequest> {
        self.last_save_request
            .lock()
            .expect("last save lock")
            .clone()
    }

    /// 构造与请求身份一致的外部冲突捕获；失败时返回错误由界面保留失败态。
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
    /// 按队列模拟原稿变化和读取失败，无预置时沿用默认捕获。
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

/// 安装脚本化端口全局句柄；每个测试独立全局避免串数据。
fn install_port(cx: &mut TestAppContext, port: &Arc<FakeConflictPort>) {
    let handle: Arc<dyn ConflictDiffPort> = port.clone();
    cx.update(|cx| {
        cx.set_global(ConflictDiffPortHandle::new(handle));
    });
}

/// 打开原始文档并返回真实条目句柄；直接使用 `MockPaneItem` 不包 Entity。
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

/// 打开 Diff 标签并等待后台捕获完成，再绘制一帧以安装布局/调试选择器边界。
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

/// 点击带 debug selector 的按钮；未找到边界时直接失败，避免静默跳过交互验证。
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

/// 标签必须是真实 Ephemeral 工具页：无共享文档/路径/租约、不进会话、重复打开只聚焦，
/// 另一目标文档不会复用同一标签；过期标记显示且禁用保存。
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

    // 切回原稿后重复打开同一目标：复用既有标签并聚焦，不新增标签、不重新创建。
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

    // 另一目标文档打开独立 Diff 标签，不复用同一 PaneItemId/标签。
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

    // 切回原文档的 Diff 标签并标陈旧：显示过期徽标且保存按钮点击不再发出保存请求。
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

/// 主按钮“合并并保存”经端口保存成功后自动关闭 Diff 标签并回焦原稿。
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

/// 保存 Failed 保留标签、错误行与草稿脏状态；编辑后重试成功才关闭并回原稿。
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
    // 点击进入结果编辑器并键入一个字，验证保存失败后草稿脏状态与文本不丢失。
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

/// 手改必须被随后尝试的逐块动作和过期重新比较保留：不清空草稿、不静默覆盖手改，
/// 重新比较后显示已保留草稿/块动作暂停提示，并仍能用最新绑定保存手改内容。
#[gpui::test]
fn manual_draft_survives_block_attempt_and_stale_recompare(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("preserve.md");
    let doc = MockDocData::new("preserve.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    port.push_save_result(Ok(ConflictSaveOutcome {
        saved_revision: DocumentRevision(4),
    }));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin_item, _origin_pane, _origin_tab) = open_origin(&workbench, visual, &doc);
    let (diff_pane, diff_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    // 打开后默认焦点在结果编辑器，按 Enter 不会误触保存或块动作。
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(
        port.save_calls.load(Ordering::Acquire),
        0,
        "default focus must not activate save"
    );

    // 直接手改草稿后尝试“采用磁盘”：触碰了当前块，自动动作必须禁用且不能抹掉手改。
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("X");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        visual.debug_bounds("conflict-diff-status-line").is_some(),
        "manual edit must immediately explain why block actions paused"
    );
    click_selector(visual, "conflict-diff-use-disk");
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
            "hand edit must keep draft dirty"
        );
    });

    // 过期后重新比较：新快照仍是原本地文本，草稿已被手改，必须保留草稿并暂停块动作。
    visual.update(|_window, cx| {
        workbench.update(cx, |workbench, cx| {
            mark_conflict_diff_stale(workbench, document_id, cx);
        });
    });
    click_selector(visual, "conflict-diff-recompare");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        visual.debug_bounds("conflict-diff-status-line").is_some(),
        "preserved-draft hint must be visible after recompare"
    );
    // 再尝试一次块动作也不得覆盖手改。
    click_selector(visual, "conflict-diff-use-disk");
    visual.run_until_parked();
    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let request = port.last_save_request().expect("save request");
    assert!(
        request.resolved_text.contains('X'),
        "hand edit must survive block action attempt and recompare: {:?}",
        request.resolved_text
    );
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        assert!(wb.pane_tree().tab(diff_pane, diff_tab).is_none());
    });
}

/// 手改与原稿重叠时，Ctrl+S、取消和捕获失败都不得丢草稿；确认后只用新原稿重建。
#[gpui::test]
fn recompare_conflict_requires_confirmed_discard_and_preserves_on_failure(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("rebase.md");
    let doc = MockDocData::new("rebase.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin, _, _) = open_origin(&workbench, visual, &doc);
    let request = ConflictDiffRequest::new(document_id, path);
    let (diff_pane, diff_tab) = open_diff_and_pump(&workbench, visual, request.clone());
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("X");
    visual.run_until_parked();

    let mut changed = port.build_capture(&request).expect("new capture");
    let new_revision = DocumentRevision(2);
    let identity = changed.old.identity.clone().expect("local identity");
    changed.old = DiffSnapshot::shared(document_id, new_revision, identity, "THE NEW ORIGINAL\n");
    changed.target.as_mut().expect("target").base_revision = new_revision;
    port.push_capture_result(Ok(changed.clone()));
    visual.update(|_window, cx| {
        workbench.update(cx, |wb, cx| mark_conflict_diff_stale(wb, document_id, cx))
    });
    click_selector(visual, "conflict-diff-recompare");
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    assert_eq!(
        port.save_calls.load(Ordering::Acquire),
        0,
        "shortcut must not save old draft"
    );
    visual.update(|_window, cx| {
        let item = &workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("draft tab")
            .item;
        assert!(has_unsaved_draft(item, cx));
    });

    // 首次选择放弃仅展示确认，默认焦点为取消；Enter 和 Esc 都保留草稿。
    click_selector(visual, "conflict-diff-discard-draft");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    click_selector(visual, "conflict-diff-discard-draft");
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert_eq!(port.capture_calls.load(Ordering::Acquire), 2);
    assert_eq!(port.save_calls.load(Ordering::Acquire), 0);
    // 关闭仍按未保存草稿确认，选择继续编辑后保留比较稿。
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.request_close_tab(diff_pane, diff_tab, window, cx);
        });
    });
    click_selector(visual, "wb-conflict-draft-keep");
    visual.update(|_window, cx| {
        let item = &workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("draft after close cancel")
            .item;
        assert!(has_unsaved_draft(item, cx));
    });

    // 确认后捕获失败，草稿和关闭时的脏状态仍存在，仍可取消或再次尝试。
    port.push_capture_result(Err("capture failed".to_owned()));
    click_selector(visual, "conflict-diff-discard-draft");
    click_selector(visual, "conflict-diff-confirm-discard");
    visual.update(|_window, cx| {
        let item = &workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("draft tab")
            .item;
        assert!(has_unsaved_draft(item, cx));
    });
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    assert_eq!(port.save_calls.load(Ordering::Acquire), 0);

    port.push_capture_result(Ok(changed));
    click_selector(visual, "conflict-diff-discard-draft");
    click_selector(visual, "conflict-diff-confirm-discard");
    visual.update(|_window, cx| {
        let item = &workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("fresh tab")
            .item;
        assert!(!has_unsaved_draft(item, cx));
    });
    click_selector(visual, "conflict-diff-save");
    let saved = port.last_save_request().expect("fresh save");
    assert_eq!(saved.target.base_revision, new_revision);
    assert_eq!(saved.resolved_text, "THE NEW ORIGINAL\n");
}

/// 通过实际按钮选块后，重比和再次重比都必须把原稿独立新输入带入保存请求。
#[gpui::test]
fn selected_block_recompare_preserves_new_original_through_ctrl_s(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("selected-rebase.md");
    let doc = MockDocData::new(
        "selected-rebase.md",
        "local-one\nkeep\nlocal-two\n",
        Some(path.clone()),
        true,
    );
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    let request = ConflictDiffRequest::new(document_id, path);
    let mut first = port.build_capture(&request).expect("first capture");
    let local_identity = first.old.identity.clone().expect("local identity");
    let disk_identity = first.new.identity.clone().expect("disk identity");
    first.old = DiffSnapshot::shared(
        document_id,
        DocumentRevision(1),
        local_identity.clone(),
        "local-one\nkeep\nlocal-two\n",
    );
    first.new = DiffSnapshot::plain("disk-one\nkeep\nlocal-two\n").with_identity(disk_identity);
    port.push_capture_result(Ok(first.clone()));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin, _, _) = open_origin(&workbench, visual, &doc);
    open_diff_and_pump(&workbench, visual, request);
    click_selector(visual, "conflict-diff-use-disk");

    let mut changed = first;
    changed.old = DiffSnapshot::shared(
        document_id,
        DocumentRevision(2),
        local_identity,
        "local-one\nkeep\nNEW ORIGINAL\n",
    );
    changed.target.as_mut().expect("target").base_revision = DocumentRevision(2);
    port.push_capture_result(Ok(changed.clone()));
    visual.update(|_window, cx| {
        workbench.update(cx, |wb, cx| mark_conflict_diff_stale(wb, document_id, cx))
    });
    click_selector(visual, "conflict-diff-recompare");
    port.push_capture_result(Ok(changed));
    click_selector(visual, "conflict-diff-recompare");
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    let saved = port.last_save_request().expect("merged save");
    assert_eq!(saved.target.base_revision, DocumentRevision(2));
    assert_eq!(saved.resolved_text, "disk-one\nkeep\nNEW ORIGINAL\n");
}

/// 真实软折行测量必须用于左侧差异行的最小高度，后续上下文才能与右侧基线对齐。
#[gpui::test]
fn wide_long_draft_line_aligns_following_disk_context(cx: &mut TestAppContext) {
    use gmark_ui::text::{source_line_number_gutter_width, source_monospace_font_family};
    use gmark_ui::theme::ThemeManager;
    use gpui::{SharedString, TextRun, font};

    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("aligned.md");
    let original = format!(
        "标题\n\n当前{}\n\n本周重点\n\n备注\n原稿第二处\n",
        "长文本".repeat(75)
    );
    let disk = "标题\n\n磁盘短段落\n\n本周重点\n\n备注\n磁盘第二处\n";
    let doc = MockDocData::new("aligned.md", &original, Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    let request = ConflictDiffRequest::new(document_id, path);
    let mut capture = port.build_capture(&request).expect("capture");
    let local_identity = capture.old.identity.clone().expect("local identity");
    let disk_identity = capture.new.identity.clone().expect("disk identity");
    capture.old = DiffSnapshot::shared(
        document_id,
        DocumentRevision(1),
        local_identity,
        original.as_str(),
    );
    capture.new = DiffSnapshot::plain(disk).with_identity(disk_identity);
    port.push_capture_result(Ok(capture));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1280.0), px(900.0)));
    let (_origin, _, _) = open_origin(&workbench, visual, &doc);
    open_diff_and_pump(&workbench, visual, request);
    for width in [1280.0, 1020.0] {
        visual.simulate_resize(size(px(width), px(900.0)));
        for _ in 0..2 {
            visual.update(|window, cx| {
                let _ = window.draw(cx);
            });
            visual.run_until_parked();
        }
        let editor = visual
            .debug_bounds("conflict-diff-editor-host")
            .expect("editor host");
        let first = visual
            .debug_bounds("conflict-diff-disk-line-1")
            .expect("disk line 1");
        let changed = visual
            .debug_bounds("conflict-diff-disk-line-3")
            .expect("disk line 3");
        let after = visual
            .debug_bounds("conflict-diff-disk-line-4")
            .expect("disk line 4");
        let second = visual
            .debug_bounds("conflict-diff-disk-line-8")
            .expect("second diff line");
        let (expected_changed_height, expected_after_top, expected_second_top) =
            visual.update(|window, cx| {
                let theme = cx.global::<ThemeManager>().current_arc();
                let body_size = theme.typography.dialog_body_size.clamp(12.0, 14.0);
                let font_size = (body_size * 0.86).max(11.0);
                let line_height = px((font_size * 1.5).max(20.0));
                let gutter =
                    source_line_number_gutter_width(original.split('\n').count(), px(font_size));
                let wrap_width = (editor.size.width - gutter).max(px(1.0));
                let run = TextRun {
                    len: original.len(),
                    font: font(source_monospace_font_family()),
                    color: theme.colors.workbench.text_primary,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let lines = window
                    .text_system()
                    .shape_text(
                        SharedString::from(original.clone()),
                        px(font_size),
                        &[run],
                        Some(wrap_width),
                        None,
                    )
                    .expect("shape draft");
                let height_before = |count| {
                    lines
                        .iter()
                        .take(count)
                        .map(|line| f32::from(line.size(line_height).height))
                        .sum::<f32>()
                };
                (
                    f32::from(lines[2].size(line_height).height),
                    f32::from(editor.top()) + height_before(3),
                    f32::from(editor.top()) + height_before(7),
                )
            });
        assert!((f32::from(first.top()) - f32::from(editor.top())).abs() < 1.0);
        assert!(expected_changed_height > 20.0, "fixture must really wrap");
        assert!(
            (f32::from(changed.size.height) - expected_changed_height).abs() < 1.0,
            "disk row must reserve the draft's measured height"
        );
        assert!(
            (f32::from(after.top()) - expected_after_top).abs() < 1.0,
            "following context must stay aligned"
        );
        assert!(
            (f32::from(second.top()) - expected_second_top).abs() < 1.0,
            "the second change must stay aligned after a resize"
        );
    }
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    assert_eq!(
        port.last_save_request().expect("save").resolved_text,
        original
    );
}

/// 保存返回 Stale 保留标签与草稿，显示过期状态并禁止旧绑定再次保存；重新比较后可继续。
#[gpui::test]
fn save_stale_marks_tab_stale_and_keeps_draft(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("stale.md");
    let doc = MockDocData::new("stale.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    port.push_save_result(Err(ConflictSaveError::Stale {
        message: "disk changed".to_owned(),
    }));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin_item, _origin_pane, _origin_tab) = open_origin(&workbench, visual, &doc);
    let (diff_pane, diff_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("Y");
    visual.run_until_parked();
    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(port.save_calls.load(Ordering::Acquire), 1);
    assert!(
        visual.debug_bounds("conflict-diff-stale-badge").is_some(),
        "stale badge must appear after save Stale"
    );
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        let entry = wb
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("tab remains after stale")
            .item
            .clone();
        assert!(has_unsaved_draft(&entry, cx));
        let request = port.last_save_request().expect("save request");
        assert!(request.resolved_text.contains('Y'));
    });
    // 过期后主按钮禁用；再次点击不能复用旧绑定发出保存。
    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    assert_eq!(port.save_calls.load(Ordering::Acquire), 1);
}

/// 窄窗两行差异应随内容收缩并保留足够结果编辑高度，同时保持行内 `-`/`+` 布局可定位。
#[gpui::test]
fn narrow_layout_shrinks_diff_area_and_preserves_editor_space(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("narrow.md");
    let doc = MockDocData::new("narrow.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    open_origin(&workbench, visual, &doc);
    open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    visual.simulate_resize(size(px(520.0), px(820.0)));
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        visual.debug_bounds("conflict-diff-inline-layout").is_some(),
        "narrow pane must use inline layout"
    );
    assert!(
        visual.debug_bounds("conflict-diff-inline-scroll").is_some(),
        "inline diff list must stay present and scrollable"
    );
    let inline_height = f32::from(
        visual
            .debug_bounds("conflict-diff-inline-layout")
            .expect("inline layout bounds")
            .size
            .height,
    );
    let editor_height = f32::from(
        visual
            .debug_bounds("conflict-diff-editor-pane")
            .expect("editor pane bounds")
            .size
            .height,
    );
    assert!(
        inline_height < 160.0,
        "short inline diff must shrink instead of occupying half the body: {inline_height}"
    );
    assert!(
        editor_height > inline_height * 2.0,
        "result editor must keep the remaining height: inline={inline_height}, editor={editor_height}"
    );
}

/// 键盘焦点必须能从编辑器进入工具栏并用 Enter 激活逐块动作与唯一保存按钮，
/// 同时验证保存成功后自动关闭并回到原稿；Ctrl+S 必须走同一合并保存入口。
#[gpui::test]
fn keyboard_tab_actions_save_and_ctrl_s_work(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("keys.md");
    let doc = MockDocData::new("keys.md", "alpha\nbeta\n", Some(path.clone()), true);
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
    // 先点击进入结果编辑器，确认焦点从编辑器进入工具条。
    click_selector(visual, "conflict-diff-editor-host");
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let choice_selectors = [
        "conflict-diff-use-disk",
        "conflict-diff-keep-current",
        "conflict-diff-keep-both",
    ];
    let before_choice_bounds: Vec<_> = choice_selectors
        .iter()
        .map(|selector| {
            visual
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing bounds for {selector}"))
        })
        .collect();
    // 单块差异下上一处/下一处禁用，第一次 Tab 必须落到“采用磁盘”，Enter 只改草稿不写盘。
    visual.simulate_keystrokes("tab");
    visual.run_until_parked();
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(
        port.save_calls.load(Ordering::Acquire),
        0,
        "activating a block choice must not write to disk"
    );
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    // 选中态只移动固定图标槽里的勾号，不插入脏徽标、不改变任何选择按钮的几何位置。
    for (selector, before) in choice_selectors.iter().zip(before_choice_bounds.iter()) {
        let after = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing bounds for {selector} after selection"));
        assert_eq!(after.left(), before.left(), "{selector} left shifted");
        assert_eq!(after.right(), before.right(), "{selector} width shifted");
        assert_eq!(after.top(), before.top(), "{selector} top shifted");
    }
    visual.update(|_window, cx| {
        let entry = workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("diff still open")
            .item
            .clone();
        assert!(has_unsaved_draft(&entry, cx));
    });
    // 焦点顺序：采用磁盘 → 保留当前 → 两者保留 → 重新比较 → 合并并保存。
    for _ in 0..4 {
        visual.simulate_keystrokes("tab");
        visual.run_until_parked();
    }
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        assert_eq!(port.save_calls.load(Ordering::Acquire), 1);
        let request = port.last_save_request().expect("save request");
        assert_eq!(request.resolved_text, "alpha\nBETA\n");
        assert!(wb.pane_tree().tab(diff_pane, diff_tab).is_none());
        assert_eq!(wb.focused_pane_id(), origin_pane);
        assert_eq!(
            wb.pane_tree().focused_tab().map(|entry| entry.tab_id),
            Some(origin_tab)
        );
    });

    // 新开一份比较验证 Ctrl+S：保留手改并走同一个保存端口。
    let ctrl_port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    let handle: Arc<dyn ConflictDiffPort> = ctrl_port.clone();
    visual.update(|_window, cx| {
        cx.set_global(ConflictDiffPortHandle::new(handle));
    });
    let (ctrl_pane, ctrl_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("Z");
    visual.run_until_parked();
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        assert_eq!(ctrl_port.save_calls.load(Ordering::Acquire), 1);
        let request = ctrl_port.last_save_request().expect("ctrl-s request");
        assert!(request.resolved_text.contains('Z'));
        assert!(wb.pane_tree().tab(ctrl_pane, ctrl_tab).is_none());
    });
}
