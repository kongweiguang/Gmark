// @author kongweiguang

//! Live 范围事务、DocumentMutationMap 重定位、原始源码保护、待恢复输入、恢复 UI 与 IME 提交回归测试。

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::{
    BlockEvent, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownViewConfig, MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_application::OpenEntryPoint;
use gmark_document_core::{FormatId, SourceSelection};
use gmark_document_runtime::load_resident_recovery_documents;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{DiscardOutcome, DocumentOpenRequest, SaveMode};
use gpui::{
    App, ClipboardItem, CompositionEnd, Context, Entity, EntityInputHandler as _, IntoElement,
    KeyDownEvent, Keystroke, ParentElement as _, Render, Styled as _, TestAppContext,
    VisualTestContext, Window, div,
};
use tempfile::TempDir;

use super::context_menu::clipboard_paste::PastedImageFile;
use super::live_transaction::PendingLiveRecovery;
use crate::blocks::BlockKind;
use crate::blocks::InlineTextTree;
use crate::blocks::interactions::deletion_clipboard::smart_paste::PasteIntent;
use crate::tree::live_range::LiveEditPlan;
use crate::view::{CrossBlockSelection, MarkdownView};

fn init_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

struct MarkdownViewHost(Entity<MarkdownView>);

impl Render for MarkdownViewHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn open_view<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("live-transaction.md");
    std::fs::write(&path, content).expect("write markdown fixture");
    cx.update(init_test_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let view = cx.update(|cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown view");
        handle.markdown_view().clone()
    });
    let host_view = view.clone();
    let (_, vcx) = cx.add_window_view(move |_, _| MarkdownViewHost(host_view));
    vcx.run_until_parked();
    (dir, view, vcx)
}

/// 打开带隔离恢复目录的测试视图，供验证待恢复清理后的恢复日志队列顺序。
fn open_view_with_recovery<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    PathBuf,
    Entity<MarkdownView>,
    &'a mut VisualTestContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let path = dir.path().join("live-transaction.md");
    std::fs::write(&path, content).expect("write markdown fixture");
    cx.update(init_test_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..MarkdownOpenOptions::default()
    });
    let view = cx.update(|cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown view");
        handle.markdown_view().clone()
    });
    let host_view = view.clone();
    let (_, vcx) = cx.add_window_view(move |_, _| MarkdownViewHost(host_view));
    vcx.run_until_parked();
    (dir, recovery_dir, view, vcx)
}

/// 推进测试执行器时钟并运行待处理前景任务，确定性触发 250ms 恢复防抖而无需 sleep。
fn advance_recovery_debounce(vcx: &VisualTestContext) {
    vcx.executor().advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
}

/// 通过共享恢复 worker 的 Flush 屏障确认已入队任务处理完成，再返回落盘日志正文。
fn flushed_recovery_sources(
    view: &Entity<MarkdownView>,
    vcx: &VisualTestContext,
    recovery_dir: &Path,
) -> Vec<String> {
    let recovery = vcx.read(|cx| view.read(cx).document().recovery_state());
    recovery
        .retry_failed(Duration::from_secs(2))
        .expect("recovery flush barrier");
    load_resident_recovery_documents(recovery_dir)
        .expect("scan recovered")
        .into_iter()
        .map(|document| document.source)
        .collect()
}

/// 通过视图公开备份入口复制恢复载荷，返回是否回读一致并清理待恢复状态。
fn backup_pending_recovery(view: &Entity<MarkdownView>, vcx: &mut VisualTestContext) -> bool {
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.backup_pending_recovery_to_clipboard(cx))
    })
}

/// 为无差异待恢复载荷测试登记视图待恢复状态，避免依赖真实提交失败构造空编辑载荷。
fn mark_noop_pending_recovery(
    view: &Entity<MarkdownView>,
    vcx: &mut VisualTestContext,
    reason: &str,
    visible_markdown: &str,
) {
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            let base_revision = view.document().revision();
            view.pending_live_recovery = Some(PendingLiveRecovery {
                base_revision,
                reason: reason.to_owned(),
                edits: Vec::new(),
                visible_markdown: visible_markdown.to_owned(),
                owned_images: Vec::new(),
            });
            view.document.mark_live_recovery_pending(reason.to_owned());
            cx.notify();
        });
    });
}

fn block_entity_by_text(
    view: &Entity<MarkdownView>,
    text: &str,
    vcx: &mut VisualTestContext,
) -> Entity<crate::Block> {
    vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).display_text() == text)
            .expect("target block")
            .entity
            .clone()
    })
}

fn emit_block_text_change(
    block: &Entity<crate::Block>,
    updated: &str,
    vcx: &mut VisualTestContext,
) {
    let updated = updated.to_owned();
    vcx.update(|_window, cx| {
        block.update(cx, |block, cx| {
            block.record.set_title(InlineTextTree::plain(updated));
            block.sync_render_cache();
            cx.emit(BlockEvent::Changed);
        });
    });
}

fn replace_block_text(
    view: &Entity<MarkdownView>,
    original: &str,
    updated: &str,
    vcx: &mut VisualTestContext,
) {
    let block = block_entity_by_text(view, original, vcx);
    emit_block_text_change(&block, updated, vcx);
}

#[gpui::test]
fn live_range_commit_preserves_unedited_source_and_rebinds_offsets(cx: &mut TestAppContext) {
    let source = "*  保留原标记\n\nAlpha\n\n尾部保持\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let baseline = vcx.read(|cx| view.read(cx).tree().live_root_bindings().to_vec());
    assert_eq!(baseline.len(), 3);
    let original_revision = vcx.read(|cx| view.read(cx).document().revision());

    replace_block_text(&view, "Alpha", "Alpha2", vcx);

    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.document().text(),
            "*  保留原标记\n\nAlpha2\n\n尾部保持\n",
            "未编辑根块的原始列表标记、空行与文末换行必须保持原样"
        );
        assert_eq!(view_ref.document().revision(), original_revision + 1);
        assert!(!view_ref.has_pending_recovery_input());
        let after = view_ref.tree().live_root_bindings();
        let text = view_ref.document().text();
        let slice = |range: &std::ops::Range<u64>| {
            text.get(range.start as usize..range.end as usize)
                .expect("baseline slice must be valid UTF-8")
        };
        assert_eq!(after[0].range, baseline[0].range);
        assert_eq!(after[0].source_len, baseline[0].source_len);
        assert_eq!(after[1].source_len, "Alpha2".len() as u64);
        assert_eq!(
            slice(
                &view_ref
                    .tree()
                    .live_root_range_at(1)
                    .expect("edited root range")
            ),
            "Alpha2"
        );
        assert_eq!(
            slice(
                &view_ref
                    .tree()
                    .live_root_range_at(2)
                    .expect("suffix root range")
            ),
            "尾部保持"
        );
        assert_eq!(
            view_ref
                .tree()
                .live_root_range_at(2)
                .expect("suffix range")
                .start,
            baseline[2].range.start + 1
        );
    });

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.document().undo().expect("shared undo"));
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).document().text(),
            source,
            "一次撤销恢复编辑前原始源码"
        );
    });
}

#[gpui::test]
fn stale_live_commit_keeps_pending_input_blocks_save_and_backup_restores_authority(
    cx: &mut TestAppContext,
) {
    let (dir, view, vcx) = open_view("First\n\nSecond\n", cx);

    // 兄弟视图在同一根块尾部继续输入：mutation map 与受保护根块交叠，拒绝覆盖。
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(13..13, "X")
            .expect("sibling edit");
    });
    replace_block_text(&view, "Second", "Second2", vcx);

    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "First\n\nSecondX\n");
        assert!(
            view_ref.document().request_save_snapshot().is_err(),
            "待恢复输入未处理前禁止保存"
        );
        assert!(
            view_ref
                .source_surface()
                .read(cx)
                .document()
                .request_save_snapshot()
                .is_err(),
            "嵌入 Source 必须共享同一保存门禁，不能绕过 Markdown 写出旧正文"
        );
        assert!(matches!(
            view_ref
                .source_surface()
                .read(cx)
                .prepare_save(SaveMode::Save),
            Ok(gmark_workbench::PreparedSave::Unsupported(_))
        ));
        assert!(matches!(
            view_ref.prepare_save(SaveMode::Save),
            Ok(gmark_workbench::PreparedSave::Unsupported(_))
        ));
        assert!(
            !view_ref.can_detach(cx).is_allowed(),
            "待恢复输入必须阻止分离/关闭"
        );
        assert!(
            !view_ref.document().undo().expect("undo while pending"),
            "待恢复文字未备份前撤销不能覆盖可见内容"
        );
        assert!(
            view_ref
                .tree()
                .visible_blocks()
                .iter()
                .any(|visible| visible.entity.read(cx).display_text() == "Second2"),
            "可见树必须保留用户输入"
        );
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(
                !view.sync_from_shared_document(cx),
                "待恢复期间不得用权威投影覆盖可见树"
            );
            assert!(
                !view.commit_replaced_text("First\n\nSecond2\n", 0, cx),
                "待恢复期间整树/查找替换路径同样必须拒绝写入"
            );
            view.set_view_mode(MarkdownViewMode::Source, cx);
            assert_eq!(view.view_mode(), MarkdownViewMode::Live);
            assert!(
                view.document()
                    .normalize_line_endings(gmark_document::LineEnding::Lf)
                    .is_err()
            );
            assert!(view.discard_unsaved(1).is_err());
            assert!(view.reload_from_disk(cx).is_err());
            view.rebuild_projection_from_document(cx);
            assert!(
                view.tree().visible_blocks().iter().any(|visible| visible
                    .entity
                    .read(cx)
                    .display_text()
                    == "Second2"),
                "待恢复期间强制定向重建不得覆盖可见树"
            );
            let save_path = view.file_path().expect("file path");
            assert!(
                view.execute_save(&save_path, false, cx).is_err(),
                "执行保存入口必须在置位 saving 前拒绝"
            );
            assert!(!view.has_active_ime_composition(cx));
        });
    });
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), "First\n\nSecondX\n"));

    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("markdown-live-recovery-banner").is_some());
    assert!(vcx.debug_bounds("markdown-live-recovery-retry").is_some());
    let copy_bounds = vcx
        .debug_bounds("markdown-live-recovery-copy")
        .expect("recovery copy button bounds");

    let backup_text = vcx.read(|cx| {
        view.read(cx)
            .pending_recovery_backup_text()
            .expect("pending backup")
    });
    assert!(backup_text.contains("SecondX"));
    assert!(backup_text.contains("Second2"));
    vcx.simulate_click(copy_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.read(|cx| {
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(clipboard.as_deref(), Some(backup_text.as_str()));
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(
            view_ref.document().text(),
            "First\n\nSecondX\n",
            "备份只读恢复权威投影，不把未提交文字写入共享历史"
        );
        assert!(
            view_ref
                .tree()
                .visible_blocks()
                .iter()
                .any(|visible| visible.entity.read(cx).display_text() == "SecondX")
        );
    });
    let _ = dir;
}

#[gpui::test]
fn pending_live_recovery_retry_rejects_overlapping_chain_and_keeps_pending(
    cx: &mut TestAppContext,
) {
    let source = "First\n\nSecond\n";
    let (_dir, view, vcx) = open_view(source, cx);
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(7..13, "Changed")
            .expect("sibling edit");
    });
    replace_block_text(&view, "Second", "Second2", vcx);
    vcx.read(|cx| assert!(view.read(cx).has_pending_recovery_input()));

    // 即使之后把权威正文改回原文本，mutation 链仍证明目标根块被交叠改写，重试必须继续拒绝。
    vcx.update(|_window, cx| {
        let doc = view.read(cx).document();
        let len = doc.len();
        doc.replace_range(0..len, source)
            .expect("restore authority");
    });
    let retried = vcx
        .update(|_window, cx| view.update(cx, |view, cx| view.retry_pending_recovery_commit(cx)));
    assert!(!retried, "交叠链不得被重试绕过");
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), source);
        assert!(
            view_ref
                .pending_recovery_backup_text()
                .expect("backup")
                .contains("Second2")
        );
    });
}

#[gpui::test]
fn missing_mutation_chain_rejects_stale_edit_and_keeps_pending(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Before\n\nTarget\n", cx);
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(0..0, "PRE ")
            .expect("sibling edit");
        view.read(cx)
            .document()
            .forget_live_mutation_chain_for_test();
    });
    replace_block_text(&view, "Target", "Target2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "PRE Before\n\nTarget\n");
        assert!(
            view_ref
                .tree()
                .visible_blocks()
                .iter()
                .any(|visible| visible.entity.read(cx).display_text() == "Target2")
        );
    });
    let retried = vcx
        .update(|_window, cx| view.update(cx, |view, cx| view.retry_pending_recovery_commit(cx)));
    assert!(!retried, "无 mutation 链时重试仍然拒绝");
}

#[gpui::test]
fn stale_revision_relocates_verified_root_and_preserves_sibling_edit(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("First\n\nSecond\n", cx);
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(0..0, "PRE ")
            .expect("sibling edit before target root");
    });
    replace_block_text(&view, "Second", "Second2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "PRE First\n\nSecond2\n");
        assert!(
            view_ref
                .tree()
                .visible_blocks()
                .iter()
                .any(|visible| visible.entity.read(cx).display_text() == "PRE First")
        );
        assert!(
            view_ref
                .tree()
                .visible_blocks()
                .iter()
                .any(|visible| visible.entity.read(cx).display_text() == "Second2")
        );
    });
}

#[gpui::test]
fn duplicate_paragraph_edit_uses_mutation_chain_to_target_correct_root(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Same\n\nSame\n", cx);
    let second = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .get(1)
            .expect("second duplicate paragraph")
            .entity
            .clone()
    });
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(0..4, "First")
            .expect("sibling changes first duplicate paragraph");
    });
    emit_block_text_change(&second, "Same2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "First\n\nSame2\n");
    });
}

#[gpui::test]
fn duplicate_paragraph_conflict_rejects_wrong_sibling_target(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Same\n\nSame\n", cx);
    let second = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .get(1)
            .expect("second duplicate paragraph")
            .entity
            .clone()
    });
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(6..10, "Other")
            .expect("sibling changes the same target root");
    });
    emit_block_text_change(&second, "Same2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "Same\n\nOther\n");
        assert!(
            view_ref
                .pending_recovery_backup_text()
                .expect("backup")
                .contains("Same2")
        );
    });
}

#[gpui::test]
fn delete_then_reinsert_same_text_is_rejected_by_mutation_overlap(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Keep\n\nTarget\n", cx);
    vcx.update(|_window, cx| {
        let doc = view.read(cx).document();
        doc.replace_range(6..12, "Other")
            .expect("sibling deletes target text");
        doc.replace_range(6..11, "Target")
            .expect("sibling reinserts same text");
    });
    replace_block_text(&view, "Target", "Target2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "Keep\n\nTarget\n");
        assert!(
            view_ref
                .pending_recovery_backup_text()
                .expect("backup")
                .contains("Target2")
        );
    });
}

#[gpui::test]
fn interleaved_edits_across_two_views_map_through_mutation_chain(cx: &mut TestAppContext) {
    let (_dir, view_a, vcx) = open_view("Alpha\n\nBeta\n\nGamma\n", cx);
    let view_b = vcx.update(|_window, cx| {
        MarkdownView::fork_from_existing(&view_a, MarkdownViewConfig::default(), cx)
            .expect("fork second view")
    });
    replace_block_text(&view_a, "Alpha", "Alpha2", vcx);
    replace_block_text(&view_b, "Beta", "Beta2", vcx);
    vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| {
            assert!(view.sync_from_shared_document(cx));
        });
    });
    replace_block_text(&view_a, "Gamma", "Gamma2", vcx);
    vcx.update(|_window, cx| {
        view_b.update(cx, |view, cx| {
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| {
        let expected = "Alpha2\n\nBeta2\n\nGamma2\n";
        assert_eq!(view_a.read(cx).document().text(), expected);
        assert_eq!(view_b.read(cx).document().text(), expected);
        assert!(!view_a.read(cx).has_pending_recovery_input());
        assert!(!view_b.read(cx).has_pending_recovery_input());
    });
}

/// 双窗格交错提交使 view_a 的派生修订一次跳过两级：字数必须按共享 mutation 链折叠增量，
/// 不在 UI 线程全文读取或回退同步全文计数。
#[gpui::test]
fn cross_revision_derived_count_folds_mutation_chain_without_ui_full_read(cx: &mut TestAppContext) {
    let (_dir, view_a, vcx) = open_view("Alpha\n\nBeta\n\nGamma\n", cx);
    let view_b = vcx.update(|_window, cx| {
        MarkdownView::fork_from_existing(&view_a, MarkdownViewConfig::default(), cx)
            .expect("fork second view")
    });
    replace_block_text(&view_b, "Beta", "Beta2", vcx);
    replace_block_text(&view_b, "Gamma", "Gamma2", vcx);
    vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| {
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| {
        let expected_text = "Alpha\n\nBeta2\n\nGamma2\n";
        let view_ref = view_a.read(cx);
        assert_eq!(view_ref.document().text(), expected_text);
        assert_eq!(
            view_ref.derived_character_count(),
            crate::count_characters(expected_text)
        );
        let metrics = view_ref.derived_info_metrics();
        assert!(
            metrics.incremental_char_updates >= 1,
            "cross-revision count must fold the mutation chain incrementally"
        );
        assert_eq!(metrics.full_char_recomputes, 0, "UI 线程不得做全文计数回退");
        assert_eq!(metrics.background_char_recomputes, 0);
        assert_eq!(metrics.mutation_fallbacks, 0);
        assert_eq!(
            view_ref.cached_character_count(),
            crate::count_characters(expected_text)
        );
    });
}

/// 跨修订 mutation 链不可用时，字数计数必须转到后台并按最新修订校验安装；
/// UI 线程读取旧缓存且全程不进行同步全文重算。
#[gpui::test]
fn missing_cross_revision_chain_counts_in_background_and_validates_revision(
    cx: &mut TestAppContext,
) {
    let (_dir, view_a, vcx) = open_view("Alpha\n\nBeta\n\nGamma\n", cx);
    let view_b = vcx.update(|_window, cx| {
        MarkdownView::fork_from_existing(&view_a, MarkdownViewConfig::default(), cx)
            .expect("fork second view")
    });
    replace_block_text(&view_b, "Beta", "Beta2", vcx);
    replace_block_text(&view_b, "Gamma", "Gamma2", vcx);
    let stale_count = vcx.read(|cx| view_a.read(cx).derived_character_count());
    vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| {
            view.document().forget_live_mutation_chain_for_test();
            assert!(view.sync_from_shared_document(cx));
            assert_eq!(
                view.derived_character_count(),
                stale_count,
                "后台计数完成前 UI 线程只返回缓存值，不物化全文"
            );
        });
    });
    vcx.run_until_parked();
    vcx.update(|_window, cx| {
        view_a.update(cx, |view, _cx| {
            let expected_text = "Alpha\n\nBeta2\n\nGamma2\n";
            assert_eq!(
                view.derived_character_count(),
                crate::count_characters(expected_text)
            );
            let metrics = view.derived_info_metrics();
            assert_eq!(metrics.full_char_recomputes, 0);
            assert!(
                metrics.background_char_recomputes >= 1,
                "missing chain must recompute in background"
            );
            assert_eq!(metrics.mutation_fallbacks, 1);
            assert_eq!(
                view.cached_character_count(),
                crate::count_characters(expected_text)
            );
        });
    });
}

#[gpui::test]
fn secondary_input_during_recovery_is_preserved_in_backup_payload(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("One\n\nTwo\n", cx);
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(8..8, "X")
            .expect("sibling edit on target root");
    });
    replace_block_text(&view, "Two", "Two2", vcx);
    vcx.read(|cx| assert!(view.read(cx).has_pending_recovery_input()));
    // 恢复期间继续编辑另一根块：不得写入权威正文，但必须并入待恢复载荷与备份。
    replace_block_text(&view, "One", "One2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "One\n\nTwoX\n");
        let backup = view_ref.pending_recovery_backup_text().expect("backup");
        assert!(backup.contains("One2"));
        assert!(backup.contains("Two2"));
        assert!(backup.contains("TwoX"));
    });
}

#[gpui::test]
fn stale_find_matches_are_rejected_until_recomputed(cx: &mut TestAppContext) {
    let source = "Alpha\n\nBeta";
    let (_dir, view, vcx) = open_view(source, cx);
    let (query_input, replace_input) = vcx.read(|cx| {
        let state = &view.read(cx).find_state;
        (state.query_input.clone(), state.replace_input.clone())
    });
    vcx.update(|_window, cx| {
        query_input.update(cx, |input, cx| input.set_text("Alpha", cx));
        replace_input.update(cx, |input, cx| input.set_text("New", cx));
        view.update(cx, |view, _cx| view.find_state.open(false));
    });
    vcx.run_until_parked();
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.recompute_find_highlights(cx);
            assert_eq!(view.find_state.matches.len(), 1);
        });
        view.read(cx)
            .document()
            .replace_range(source.len() as u64..source.len() as u64, "X")
            .expect("sibling edit after matches computed");
    });
    let first =
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.replace_current_match(cx)));
    assert!(!first, "旧 revision 的查找命中必须先拒绝并重算");
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), "Alpha\n\nBetaX"));
    let second =
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.replace_current_match(cx)));
    assert!(second, "重算后的命中有新 revision 时可正常替换");
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), "New\n\nBetaX"));
}

#[gpui::test]
fn structural_live_commit_preserves_untouched_source_and_supports_followup_edit(
    cx: &mut TestAppContext,
) {
    let source = "*  保留原标记\n\nAlpha\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let alpha = block_entity_by_text(&view, "Alpha", vcx);
    vcx.update(|_window, cx| {
        alpha.update(cx, |_block, cx| {
            cx.emit(BlockEvent::RequestNewline {
                trailing: InlineTextTree::plain("Beta"),
                source_already_mutated: false,
                insert_before: false,
            });
        });
    });
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).document().text(),
            "*  保留原标记\n\nAlpha\n\nBeta\n"
        );
        assert!(!view.read(cx).has_pending_recovery_input());
    });

    replace_block_text(&view, "Beta", "Beta2", vcx);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).document().text(),
            "*  保留原标记\n\nAlpha\n\nBeta2\n"
        );
    });
}

#[gpui::test]
fn ime_preedit_does_not_write_document_until_final_commit(cx: &mut TestAppContext) {
    let source = "Before\n\nTail\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let block = vcx.read(|cx| view.read(cx).tree().visible_blocks()[0].entity.clone());

    vcx.update(|window, cx| {
        window.activate_window();
        block.update(cx, |block, cx| {
            block.focus_handle.focus(window, cx);
            block.composition_started(window, cx);
            block.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text(), source);
        assert_eq!(view_ref.document().revision(), 0);
        assert!(!view_ref.document().is_dirty());
    });

    vcx.update(|window, cx| {
        block.update(cx, |block, cx| {
            block.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
    });
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), source));

    vcx.update(|window, cx| {
        block.update(cx, |block, cx| {
            block.composition_started(window, cx);
            block.replace_text_in_range(None, "中文", window, cx);
            block.composition_ended(CompositionEnd::Committed, window, cx);
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(
            view_ref.document().text().contains("中文"),
            "IME 终态应进入权威正文: {}",
            view_ref.document().text()
        );
        assert!(view_ref.document().text().ends_with("\n\nTail\n"));
        assert!(!view_ref.has_pending_recovery_input());
    });
}

/// 退格合段按局部根块与邻接分隔符生成编辑，未触及前缀保持原字节且后续输入仍走可信偏移。
#[gpui::test]
fn local_structural_merge_preserves_untouched_source_and_rebinds_suffix(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Keep\n\nAlpha\n\nBeta\n", cx);
    let beta = block_entity_by_text(&view, "Beta", vcx);
    vcx.update(|_window, cx| {
        beta.update(cx, |_block, cx| {
            cx.emit(BlockEvent::RequestMergeIntoPrev {
                content: InlineTextTree::plain("Beta"),
            });
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text(), "Keep\n\nAlphaBeta\n");
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.tree().live_root_bindings().len(), 2);
    });
    replace_block_text(&view, "Keep", "Keep2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text(), "Keep2\n\nAlphaBeta\n");
        assert!(!view_ref.has_pending_recovery_input());
    });
}

/// 显式纯文本与 Live 智能粘贴都必须把孤立 CR 归一为 LF，且整次粘贴只占一条撤销记录。
#[gpui::test]
fn isolated_cr_paste_normalizes_in_live_and_explicit_plain_text(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Start\n", cx);
    let block = block_entity_by_text(&view, "Start", vcx);
    vcx.update(|_window, cx| {
        block.update(cx, |blk, cx| {
            blk.selected_range = 0..5;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
        cx.write_to_clipboard(ClipboardItem::new_string("Name\tAge\rAlice\t30".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.handle_block_paste_request(block.entity_id(), PasteIntent::PlainText, cx);
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let text = view_ref.document().text();
        assert!(
            !text.contains('\r'),
            "isolated CR reached LF document: {text:?}"
        );
        assert!(text.contains("Name\tAge"));
        assert!(text.contains("Alice\t30"));
        assert!(
            !text.contains("| ---"),
            "plain text paste must not convert TSV"
        );
        assert_eq!(
            view_ref.document().revision(),
            1,
            "one paste is one transaction"
        );
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.document().undo().expect("undo paste"));
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), "Start\n"));

    let block = block_entity_by_text(&view, "Start", vcx);
    vcx.update(|_window, cx| {
        block.update(cx, |blk, cx| {
            blk.selected_range = 0..5;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
        cx.write_to_clipboard(ClipboardItem::new_string("Alpha\rBeta".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.handle_block_paste_request(block.entity_id(), PasteIntent::Smart, cx);
        });
    });
    vcx.read(|cx| {
        let text = view.read(cx).document().text();
        assert!(
            !text.contains('\r'),
            "isolated CR reached LF document: {text:?}"
        );
        assert!(text.contains("Alpha") && text.contains("Beta"));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.document().undo().expect("undo smart paste"));
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), "Start\n"));
}

/// 跨块粘贴在进入共享文档前归一孤立 CR，并保持单次撤销。
#[gpui::test]
fn isolated_cr_paste_normalizes_in_cross_block(cx: &mut TestAppContext) {
    let source = "First\n\nSecond\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let (first_id, last_id, last_len) = vcx.read(|cx| {
        let visible = view.read(cx).tree().visible_blocks().to_vec();
        let first = visible.first().expect("first block").entity.entity_id();
        let last = visible.last().expect("last block").entity.clone();
        let last_len = last.read(cx).display_text().len();
        (first, last.entity_id(), last_len)
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(
                Some(CrossBlockSelection {
                    anchor_block: first_id,
                    anchor_offset: 0,
                    head_block: last_id,
                    head_offset: last_len,
                }),
                cx,
            );
        });
        cx.write_to_clipboard(ClipboardItem::new_string("A\rB".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.handle_block_paste_request(first_id, PasteIntent::Smart, cx);
        });
    });
    vcx.read(|cx| {
        let text = view.read(cx).document().text();
        assert!(
            !text.contains('\r'),
            "isolated CR reached LF document: {text:?}"
        );
        assert!(text.contains('A') && text.contains('B'));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.document().undo().expect("undo cross-block paste"));
            assert!(view.sync_from_shared_document(cx));
        });
    });
    vcx.read(|cx| assert_eq!(view.read(cx).document().text(), source));
}

/// Markdown Source 路径同样在进入共享文档前归一孤立 CR 并保持单次撤销。
#[gpui::test]
fn isolated_cr_paste_normalizes_in_markdown_source_context(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Start\n", cx);
    let block_id = vcx.read(|cx| view.read(cx).tree().visible_blocks()[0].entity.entity_id());
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Source, cx);
            let len = view.document().len();
            let _ = view
                .document()
                .set_selection(SourceSelection::from_range(0..len, false));
        });
        cx.write_to_clipboard(ClipboardItem::new_string("A\rB".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.handle_block_paste_request(block_id, PasteIntent::Smart, cx);
        });
    });
    vcx.read(|cx| {
        let text = view.read(cx).document().text();
        assert!(
            !text.contains('\r'),
            "isolated CR reached LF document: {text:?}"
        );
        assert_eq!(text, "A\nB");
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.document().undo().expect("undo markdown source paste"));
            let _ = view.sync_from_shared_document(cx);
        });
    });
    vcx.read(|cx| {
        assert_eq!(view.read(cx).document().text(), "Start\n");
    });
}

/// 把新建图片守卫装入待恢复状态，用于验证重试/备份/放弃三条解析路径。
#[allow(clippy::too_many_arguments)]
fn install_pending_image(
    view: &Entity<MarkdownView>,
    vcx: &mut VisualTestContext,
    file_path: &Path,
    snippet: &str,
    destination: &str,
    base_revision: u64,
    edits: Vec<LiveEditPlan>,
    visible_markdown: String,
) {
    std::fs::write(file_path, b"pasted-image-bytes").expect("write pasted image");
    let mut file = PastedImageFile::track(file_path.to_path_buf(), true);
    file.set_references(snippet.to_owned(), destination.to_owned());
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.pending_live_recovery = Some(PendingLiveRecovery {
                base_revision,
                reason: "test pending image commit".to_owned(),
                edits,
                visible_markdown,
                owned_images: vec![file],
            });
            view.document
                .mark_live_recovery_pending("test pending image commit".to_owned());
            cx.notify();
        });
    });
}

/// 图片提交失败进入待恢复后，重试成功必须保留文档引用与新建文件。
#[gpui::test]
fn pending_recovery_image_retry_keeps_reference_and_file(cx: &mut TestAppContext) {
    let (dir, view, vcx) = open_view("Target\n", cx);
    let file_path = dir.path().join("pasted-image.png");
    let snippet = "![image](./pasted-image.png)";
    let edit = LiveEditPlan {
        root_block_id: 0,
        root_range: 0..6,
        root_expected_source: "Target".to_owned(),
        edit_range: 0..6,
        expected_source: "Target".to_owned(),
        replacement: snippet.to_owned(),
    };
    install_pending_image(
        &view,
        vcx,
        &file_path,
        snippet,
        "./pasted-image.png",
        0,
        vec![edit],
        format!("{snippet}\n"),
    );
    let retried = vcx
        .update(|_window, cx| view.update(cx, |view, cx| view.retry_pending_recovery_commit(cx)));
    assert!(retried, "pending edit should commit on retry");
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert!(view_ref.document().text().contains(snippet));
    });
    assert!(
        file_path.is_file(),
        "successful retry must keep referenced image"
    );
}

/// 复制备份清空待恢复时必须保留备份文本仍链接的图片，只清理真正无引用的新建文件。
#[gpui::test]
fn pending_recovery_backup_keeps_linked_image_and_cleans_unreferenced(cx: &mut TestAppContext) {
    let (dir, view, vcx) = open_view("Target\n", cx);
    let linked_path = dir.path().join("pasted-image.png");
    let snippet = "![image](./pasted-image.png)";
    install_pending_image(
        &view,
        vcx,
        &linked_path,
        snippet,
        "./pasted-image.png",
        0,
        Vec::new(),
        format!("{snippet}\n"),
    );
    let backed_up = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.backup_pending_recovery_to_clipboard(cx))
    });
    assert!(backed_up);
    assert!(
        linked_path.is_file(),
        "copy recovery backup link must stay resolvable"
    );
    vcx.read(|cx| {
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        assert!(
            clipboard
                .as_deref()
                .is_some_and(|text| text.contains(snippet))
        );
        assert!(!view.read(cx).has_pending_recovery_input());
    });

    let orphan_path = dir.path().join("orphan-image.png");
    let orphan_snippet = "![orphan](./orphan-image.png)";
    install_pending_image(
        &view,
        vcx,
        &orphan_path,
        orphan_snippet,
        "./orphan-image.png",
        0,
        Vec::new(),
        "No image reference here\n".to_owned(),
    );
    let orphan_backed_up = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.backup_pending_recovery_to_clipboard(cx))
    });
    assert!(orphan_backed_up);
    assert!(
        !orphan_path.exists(),
        "unreferenced task-created image should be cleaned on backup clear"
    );
}

/// 放弃待恢复时只清理任务新建且未被权威正文引用的未修改文件，保留用户改动和有效引用。
#[gpui::test]
fn pending_recovery_abandon_cleans_only_safe_unreferenced_images(cx: &mut TestAppContext) {
    let (dir, view, vcx) = open_view("Target\n", cx);
    let orphan_path = dir.path().join("orphan.png");
    install_pending_image(
        &view,
        vcx,
        &orphan_path,
        "![orphan](./orphan.png)",
        "./orphan.png",
        0,
        Vec::new(),
        "![orphan](./orphan.png)\n".to_owned(),
    );
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            view.clear_pending_live_recovery_after_abandon()
        });
    });
    assert!(
        !orphan_path.exists(),
        "unreferenced unchanged image should be cleaned"
    );

    let modified_path = dir.path().join("modified.png");
    install_pending_image(
        &view,
        vcx,
        &modified_path,
        "![modified](./modified.png)",
        "./modified.png",
        0,
        Vec::new(),
        "![modified](./modified.png)\n".to_owned(),
    );
    std::fs::write(&modified_path, b"user-edited-image").expect("user edit");
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            view.clear_pending_live_recovery_after_abandon()
        });
    });
    assert!(
        modified_path.is_file(),
        "user-edited image must not be deleted"
    );

    let referenced_path = dir.path().join("referenced.png");
    let referenced_snippet = "![referenced](./referenced.png)";
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            let len = view.document().len();
            view.document()
                .replace_range(0..len, format!("{referenced_snippet}\n"))
                .expect("reference image in authority");
        });
    });
    install_pending_image(
        &view,
        vcx,
        &referenced_path,
        referenced_snippet,
        "./referenced.png",
        1,
        Vec::new(),
        format!("{referenced_snippet}\n"),
    );
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            view.clear_pending_live_recovery_after_abandon()
        });
    });
    assert!(
        referenced_path.is_file(),
        "authority-referenced image must not be deleted"
    );
}

/// 公式二维结构面板 Ctrl+V 必须与源码/正文共用归一入口：孤立 CR 先转 LF，
/// 不把原始 CR 写入公式标题后提交到权威文档，并保持公式内容可继续提交。
#[gpui::test]
fn math_palette_paste_normalizes_isolated_cr_before_live_commit(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("$$\n\\frac{a}{b}\n$$\n", cx);
    let math = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).kind() == BlockKind::MathBlock)
            .expect("math block")
            .entity
            .clone()
    });
    vcx.update(|window, cx| {
        math.update(cx, |block, cx| {
            block.sync_math_edit_focus(true, window, cx);
        });
        assert!(
            math.read(cx).math_edit_session.is_some(),
            "MathBlock must enter 2D session for paste shortcut"
        );
    });
    let paste_event = KeyDownEvent {
        keystroke: Keystroke::parse("ctrl-v").expect("paste keystroke"),
        is_held: false,
        prefer_character_input: false,
    };
    vcx.update(|window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("A\rB".to_owned()));
        math.update(cx, |block, cx| {
            block.on_math_structure_key_down(&paste_event, window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let text = view_ref.document().text();
        assert!(
            !text.contains('\r'),
            "isolated CR reached formula document: {text:?}"
        );
        assert!(text.contains('A') && text.contains('B'));
        assert!(!view_ref.has_pending_recovery_input());
    });
}

/// 待恢复期间防抖到期不写日志，复制备份后已有权威脏编辑必须重新调度恢复日志写入，
/// 且恢复日志只包含权威正文，不写入未提交的待恢复可见内容。
#[gpui::test]
fn backup_pending_recovery_reschedules_authoritative_dirty_edit(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("First\n\nSecond\n", cx);

    replace_block_text(&view, "First", "First2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.document().is_dirty());
        assert_eq!(view_ref.document().text(), "First2\n\nSecond\n");
    });

    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(14..14, "X")
            .expect("sibling edit");
    });
    replace_block_text(&view, "Second", "Second2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "First2\n\nSecondX\n");
    });

    // 待恢复期间让已有防抖自然到期；此时不得把待恢复可见内容写入恢复日志。
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );

    assert!(backup_pending_recovery(&view, vcx));
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "First2\n\nSecondX\n");
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        assert!(
            clipboard
                .as_deref()
                .is_some_and(|text| text.contains("Second2") && text.contains("SecondX"))
        );
    });

    advance_recovery_debounce(vcx);
    let recovered = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(
        recovered,
        vec!["First2\n\nSecondX\n".to_owned()],
        "backup clearing pending must reschedule recovery journal for already dirty authority"
    );
    assert!(
        !recovered[0].contains("Second2"),
        "uncommitted visible pending text must stay out of authoritative recovery journal"
    );
}

/// 干净权威文档复制备份只恢复权威投影，不得为待恢复可见文字创建恢复日志或复活内容。
#[gpui::test]
fn backup_pending_recovery_on_clean_document_writes_no_journal(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("Clean\n", cx);
    mark_noop_pending_recovery(&view, vcx, "test clean pending", "Visible pending text\n");

    assert!(backup_pending_recovery(&view, vcx));
    advance_recovery_debounce(vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert!(!view_ref.document().is_dirty());
        assert_eq!(view_ref.document().text(), "Clean\n");
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        assert!(
            clipboard
                .as_deref()
                .is_some_and(|text| text.contains("Visible pending text"))
        );
    });
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan clean recovery")
            .is_empty(),
        "clean document must not create a recovery journal from backup-only pending text"
    );
    assert!(vcx.read(|cx| {
        view.read(cx)
            .document()
            .recovery_state()
            .journal_path()
            .is_none()
    }));
}

/// 备份补调度的旧修订日志已落盘后再立即丢弃，必须删除已写日志且旧任务不得复活文档。
#[gpui::test]
fn backup_pending_recovery_then_discard_never_resurrects_journal(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("First\n\nSecond\n", cx);
    replace_block_text(&view, "First", "First2", vcx);
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(14..14, "X")
            .expect("sibling edit");
    });
    replace_block_text(&view, "Second", "Second2", vcx);
    vcx.read(|cx| assert!(view.read(cx).has_pending_recovery_input()));
    // 消费待恢复前旧防抖任务，确保旧日志只能由备份后的补调度产生。
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );
    assert!(backup_pending_recovery(&view, vcx));

    // 先确认旧修订 Record 已经落盘，再立即触发丢弃。
    advance_recovery_debounce(vcx);
    let old_sources = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(
        old_sources,
        vec!["First2\n\nSecondX\n".to_owned()],
        "backup reschedule must persist the old revision before discard"
    );
    let old_journal = vcx
        .read(|cx| view.read(cx).document().recovery_state().journal_path())
        .expect("landed recovery journal path");
    assert!(
        old_journal.is_file(),
        "old revision journal must exist before discard"
    );

    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            let outcome = view.discard_unsaved(1).expect("discard unsaved");
            assert!(matches!(outcome, DiscardOutcome::Discarded { .. }));
            view.checkpoint_discarded_recovery()
                .expect("checkpoint discarded recovery");
            assert!(view.document().recovery_state().is_discarded());
        });
    });
    assert!(
        !old_journal.exists(),
        "discard must remove the already landed recovery journal"
    );
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan after discard")
            .is_empty(),
        "discarded document must not resurrect journal from old recovery task"
    );
    vcx.read(|cx| {
        assert!(
            !view
                .read(cx)
                .document()
                .recovery_state()
                .has_active_journal()
        );
    });
}

/// 重试清空待恢复但整树无差异时，已有权威脏编辑仍须重新安排恢复日志写入。
#[gpui::test]
fn retry_pending_recovery_noop_reschedules_dirty_authority_journal(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("Original\n", cx);
    replace_block_text(&view, "Original", "Dirty", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.document().is_dirty());
        assert_eq!(view_ref.document().text(), "Dirty\n");
        assert_eq!(view_ref.document().revision(), 1);
    });
    mark_noop_pending_recovery(&view, vcx, "test no-op pending retry", "Dirty\n");
    // 消费待恢复前旧防抖任务，确保后续日志只能由重试后的补调度产生。
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );

    let retried = vcx
        .update(|_window, cx| view.update(cx, |view, cx| view.retry_pending_recovery_commit(cx)));
    assert!(retried);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "Dirty\n");
        assert_eq!(view_ref.document().revision(), 1);
    });
    advance_recovery_debounce(vcx);
    let recovered = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(recovered, vec!["Dirty\n".to_owned()]);
}

/// 待恢复载荷无差异被放弃时，已有权威脏编辑仍须重新调度恢复日志而非留空。
#[gpui::test]
fn abandoned_noop_pending_recovery_reschedules_dirty_authority_journal(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("Original\n", cx);
    replace_block_text(&view, "Original", "Dirty", vcx);
    mark_noop_pending_recovery(&view, vcx, "test no-op pending abandon", "Dirty\n");
    // 消费待恢复前旧防抖任务，确保后续日志只能由放弃载荷后的补调度产生。
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.commit_live_tree_change(cx));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert_eq!(view_ref.document().text(), "Dirty\n");
        assert!(view_ref.document().is_dirty());
    });
    advance_recovery_debounce(vcx);
    let recovered = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(recovered, vec!["Dirty\n".to_owned()]);
}

/// 备份补调度的旧修订日志已落盘后立即引入新编辑，最终日志必须只保留新修订正文。
#[gpui::test]
fn backup_rescheduled_recovery_old_task_cannot_overwrite_newer_edit(cx: &mut TestAppContext) {
    let (_dir, recovery_dir, view, vcx) = open_view_with_recovery("First\n\nSecond\n", cx);
    replace_block_text(&view, "First", "First2", vcx);
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(14..14, "X")
            .expect("sibling edit");
    });
    replace_block_text(&view, "Second", "Second2", vcx);
    // 消费待恢复前旧防抖任务，确保首条日志只能由备份后的补调度产生。
    advance_recovery_debounce(vcx);
    assert!(
        load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery while pending")
            .is_empty(),
        "pending live recovery must not write a recovery journal"
    );
    assert!(backup_pending_recovery(&view, vcx));

    // 确认旧修订已落盘，再立即引入新权威编辑。
    advance_recovery_debounce(vcx);
    let old_sources = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(
        old_sources,
        vec!["First2\n\nSecondX\n".to_owned()],
        "backup reschedule must persist the old revision before newer edit"
    );
    replace_block_text(&view, "First2", "First3", vcx);
    advance_recovery_debounce(vcx);
    let recovered = flushed_recovery_sources(&view, vcx, &recovery_dir);
    assert_eq!(
        recovered,
        vec!["First3\n\nSecondX\n".to_owned()],
        "newer authoritative edit must win over older recovered revision"
    );
}
