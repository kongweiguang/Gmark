// @author kongweiguang

//! Regression tests for Live range transactions, DocumentMutationMap relocation, original-source protection, pending-recovery input, recovery UI, and IME commits.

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

/// Opens a test view with an isolated recovery directory, used to verify the recovery journal queue order after pending-recovery cleanup.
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

/// Advances the test executor clock and runs pending foreground tasks, deterministically triggering the 250ms recovery debounce without sleeping.
fn advance_recovery_debounce(vcx: &VisualTestContext) {
    vcx.executor().advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
}

/// Confirms queued tasks are processed via the shared recovery worker's Flush barrier, then returns the on-disk journal body.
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

/// Copies the recovery payload through the view's public backup entry, returns whether read-back matches, and cleans up pending-recovery state.
fn backup_pending_recovery(view: &Entity<MarkdownView>, vcx: &mut VisualTestContext) -> bool {
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.backup_pending_recovery_to_clipboard(cx))
    })
}

/// Registers pending-recovery view state for the no-diff payload test, avoiding dependence on real commit failure to construct an empty-edit payload.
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

    // A sibling view continues typing at the end of the same root block: the mutation map overlaps the protected root block, so the overwrite is rejected.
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

    // Even if the authoritative body is later changed back to the original text, the mutation chain still proves the target root block was overwritten by overlap, and the retry must keep rejecting.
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

#[path = "live_transaction_tests/conflicts.rs"]
mod conflicts;
#[path = "live_transaction_tests/recovery.rs"]
mod recovery;
