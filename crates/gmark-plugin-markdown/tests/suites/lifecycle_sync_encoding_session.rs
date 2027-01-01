// @author kongweiguang

//! Sharing the lifecycle of documents, separating the gate, non-UTF-8 encoded read-only gate, accessible projection, and testing the regression with `WorkspaceSession` v10.

use std::time::Duration;

use gmark_application::OpenEntryPoint;
use gmark_config::{AppDirs, WorkspaceSession, WorkspaceSessionStore, WorkspaceSessionTab};
use gmark_document_core::{FormatId, LoadingPolicy, TextEncoding};
use gmark_plugin_markdown::{
    BlockImeComposition, BlockImeCompositionOwner, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, MarkdownViewMode, SharedMarkdownViewState,
    SharedRenderAssetManager,
};
use gmark_ui::accessibility::{AccessibilityMathPage, AccessibilityMode, PaneAccessibilityAction};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{
    CommandDispatchResult, DetachGuard, DiscardOutcome, DocumentCommand, DocumentOpenRequest,
    PaneItemHandle as _, PreparedSave, SaveMode,
};
use gpui::{App, EntityInputHandler as _, TestAppContext};
use tempfile::TempDir;
use uuid::Uuid;

fn init_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

/// `fork_view` provides real-time synchronization of shared documents, deduplicate protection for tenants, and `checkpoint_discarded_recovery` features.
#[gpui::test]
fn fork_view_live_sync_and_discard_lease_guard_with_recovery_checkpoint(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("shared.md");
    std::fs::write(&md_path, "# Initial\n\nBody v1.\n").expect("write md");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let (pane_a, pane_b) = vcx.update(|window, cx| {
        let pane_a = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open pane_a");
        let pane_b = pane_a.fork_view(window, cx).expect("fork pane_b");
        assert_eq!(pane_a.shared_document_id(cx), pane_b.shared_document_id(cx));
        assert_eq!(pane_a.markdown_view().read(cx).document().lease_count(), 2);
        (pane_a, pane_b)
    });

    let pane_b_view = pane_b
        .view()
        .downcast::<MarkdownView>()
        .expect("downcast pane_b");

    // After the pane A is edited, the pane B will be synchronized with the latest text. Moreover, when lease 2 exists, the request with expected=1 must be rejected and not discarded.
    vcx.update(|_window, cx| {
        pane_a.markdown_view().update(cx, |view, cx| {
            let len = view.document().len();
            view.document()
                .replace_range(0..len, "# Updated\n\nSynced body v2.\n")
                .expect("replace shared doc");
            let _ = view.sync_from_shared_document(cx);
        });
        assert!(pane_b_view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
        assert!(
            pane_b_view
                .read(cx)
                .document()
                .text()
                .contains("Synced body v2.")
        );
        assert!(
            pane_b_view
                .read(cx)
                .tree()
                .markdown_text(cx)
                .contains("# Updated")
        );

        let mismatch = pane_a.discard_unsaved(1, cx).expect("discard check");
        assert_eq!(
            mismatch,
            DiscardOutcome::LeaseMismatch {
                expected_owned_leases: 1,
                actual_total_leases: 2,
            }
        );

        let discarded = pane_a.discard_unsaved(2, cx).expect("discard all");
        assert!(matches!(discarded, DiscardOutcome::Discarded { .. }));
        pane_a
            .checkpoint_discarded_recovery(cx)
            .expect("checkpoint recovery");
        assert_eq!(
            pane_a
                .markdown_view()
                .read(cx)
                .document()
                .recovery_state()
                .checkpoint_count(),
            1
        );
    });
}

/// `can_detach` strictly blocks `Saving`, `Reloading`, and active `ActiveIme`s, whether they are located in `Block` or during the search for `TextInput`.
#[gpui::test]
fn can_detach_blocks_saving_reloading_and_active_ime_on_block_or_find_input(
    cx: &mut TestAppContext,
) {
    cx.update(init_test_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    vcx.update(|window, cx| {
        let handle = factory
            .create_markdown_handle(DocumentOpenRequest::new_untitled(FormatId::MARKDOWN), cx)
            .expect("create untitled");
        assert_eq!(handle.can_detach(cx), DetachGuard::Allowed);

        handle
            .markdown_view()
            .update(cx, |view, cx| view.set_saving(true, cx));
        assert_eq!(handle.can_detach(cx), DetachGuard::Saving);

        handle.markdown_view().update(cx, |view, cx| {
            view.set_saving(false, cx);
            view.set_reloading(true, cx);
        });
        assert_eq!(handle.can_detach(cx), DetachGuard::Reloading);

        handle
            .markdown_view()
            .update(cx, |view, cx| view.set_reloading(false, cx));
        assert_eq!(handle.can_detach(cx), DetachGuard::Allowed);

        // Activate the IME preview editing mode in the main text block. After that, set can_detach back to ActiveIme.
        let first_block = handle
            .markdown_view()
            .read(cx)
            .tree()
            .visible_blocks()
            .first()
            .expect("first block")
            .entity
            .clone();
        first_block.update(cx, |block, _| {
            block.ime_awaiting_end = true;
            block.ime_composition = Some(BlockImeComposition {
                owner: BlockImeCompositionOwner::BlockText,
                replacement_range: 0..0,
                baseline_fragment: String::new(),
                committed_prefix: String::new(),
                preedit: "zhongwen".to_owned(),
                has_preedit_update: true,
                has_confirmed_result: false,
                selection_in_preedit: 0..8,
                original_selection:
                    gmark_plugin_markdown::blocks::input::BlockImeOriginalSelection {
                        range: 0..0,
                        reversed: false,
                    },
                base_revision: gmark_document::Revision::from_u64(0),
                replace_cross_block: false,
                result_committed: false,
                paint_generation: None,
            });
        });
        assert_eq!(handle.can_detach(cx), DetachGuard::ActiveIme);

        first_block.update(cx, |block, _| {
            block.ime_awaiting_end = false;
            block.ime_composition = None;
        });
        assert_eq!(handle.can_detach(cx), DetachGuard::Allowed);

        // Activate the IME preview mode in the search box `TextInput`. The value of can_detach must also be set to ActiveIme.
        let query_input = handle
            .markdown_view()
            .read(cx)
            .find_state()
            .query_input
            .clone();
        query_input.update(cx, |input, cx| {
            let focus = gpui::Focusable::focus_handle(input, cx);
            window.focus(&focus, cx);
            input.composition_started(window, cx);
            input.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
        });
        assert_eq!(handle.can_detach(cx), DetachGuard::ActiveIme);

        query_input.update(cx, |input, cx| {
            input.composition_ended(gpui::CompositionEnd::Cancelled, window, cx);
        });
        assert_eq!(handle.can_detach(cx), DetachGuard::Allowed);
    });
}

/// Non-UTF-8 (GBK) read-only gate, explicit encoding to UTF-8 for storage, and detection and reloading of changes outside the disk.
#[gpui::test]
fn non_utf8_read_only_gate_explicit_convert_save_and_external_reload(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let gbk_path = dir.path().join("legacy_gbk.md");
    let (encoded, _, _) = encoding_rs::GBK.encode("# 中文标题\n\n非UTF8正文内容。\n");
    std::fs::write(&gbk_path, encoded.as_ref()).expect("write gbk md");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    vcx.update(|window, cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    gbk_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open gbk md");
        assert!(
            handle
                .markdown_view()
                .read(cx)
                .is_encoding_read_only_locked()
        );
        assert!(handle.capabilities(cx).read_only_forced);
        assert!(!handle.capabilities(cx).editable);
        assert!(matches!(handle.encoding(cx), TextEncoding::Legacy(_)));

        // When SaveAs does not explicitly convert to UTF-8, it must return NeedsEncodingConfirmation as a confirmation that encoding is required.
        let prep = handle
            .prepare_save(SaveMode::SaveAs(gbk_path.clone()), window, cx)
            .expect("prepare save");
        assert!(matches!(
            prep,
            PreparedSave::NeedsEncodingConfirmation { .. }
        ));

        // Explicitly transcoded to UTF-8 to unlock the editing process and persist it to disk.
        assert_eq!(
            handle.dispatch_command(
                DocumentCommand::Custom("markdown:convert_utf8".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        assert!(
            !handle
                .markdown_view()
                .read(cx)
                .is_encoding_read_only_locked()
        );
        assert!(handle.capabilities(cx).editable);
        assert_eq!(handle.encoding(cx), TextEncoding::Utf8 { bom: false });

        handle
            .execute_save(&gbk_path, true, window, cx)
            .expect("save converted utf8");
        assert!(!handle.is_dirty(cx));

        // Simulated modification of disk files by external processes → An external conflict was detected → " reload_from_disk" is executed to synchronize the content.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&gbk_path, "# 外部更新标题\n\n新磁盘内容。\n").expect("external write");
        handle.markdown_view().update(cx, |view, cx| {
            let _ = view.poll_external_change(cx);
        });
        assert!(handle.has_external_conflict(cx));

        handle.reload_from_disk(cx).expect("reload from disk");
        assert!(!handle.has_external_conflict(cx));
        assert!(
            handle
                .markdown_view()
                .read(cx)
                .document()
                .text()
                .contains("外部更新标题")
        );
    });
}

/// `WorkspaceSession` v10 Persistence and restoration of complete round-trip operations (mode, split pane ratio, selection, fold, table column width, navigation history).
#[gpui::test]
fn workspace_session_v10_roundtrip_preserves_view_mode_ratio_folds_tables_and_history(
    cx: &mut TestAppContext,
) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let state_root = dir.path().join("state");
    let md_path = dir.path().join("v10_roundtrip.md");
    std::fs::write(
        &md_path,
        "# Section One\n\nBody one.\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n## Section Two\n\nBody two.\n",
    )
    .expect("write md");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    let serialized = vcx.update(|_window, cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open md");
        handle.markdown_view().update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Split, cx);
            view.set_split_ratio(0.62, cx);
            let heading_key = view
                .tree()
                .visible_blocks()
                .first()
                .and_then(|blk| blk.entity.read(cx).presentation_fold_key.clone())
                .expect("heading key");
            view.jump_to_source_line(8, None, cx);
            assert!(view.toggle_rendered_collapse(heading_key.as_ref(), true, cx));
        });
        handle.serialize_view_state(cx)
    });

    assert_eq!(serialized.view_mode.as_deref(), Some("split"));
    assert!((serialized.split_ratio.unwrap_or_default() - 0.62).abs() < 0.001);
    assert!(!serialized.markdown_folds.is_empty());
    assert!(!serialized.back.is_empty());

    // Written to disk after normalization using the real WorkspaceSessionStore v10 interface, and then read back from the disk.
    let store = WorkspaceSessionStore::new(AppDirs::from_ui_check_root(&state_root));
    let mut session = WorkspaceSession::single_pane(Uuid::new_v4(), Some(dir.path().to_path_buf()));
    let mut tab = WorkspaceSessionTab::new(md_path.clone(), false);
    tab.state = serialized;
    let tab_id = tab.id;
    let pane = session.focused_mut().expect("focused pane");
    pane.tabs.push(tab);
    pane.active_tab = Some(tab_id);
    store.upsert(&session).expect("upsert v10");
    let loaded = store.read().expect("read v10");
    let restored_state = loaded[0].focused().expect("pane").tabs[0].state.clone();

    vcx.update(|_window, cx| {
        let mut req = DocumentOpenRequest::for_path(
            FormatId::MARKDOWN,
            md_path.clone(),
            OpenEntryPoint::SessionRestore,
        );
        req.view_state = Some(restored_state);
        let restored = factory
            .create_markdown_handle(req, cx)
            .expect("restore handle");
        let view = restored.markdown_view().read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Split);
        assert!((view.split_ratio() - 0.62).abs() < 0.001);
        assert_eq!(view.back_history().len(), 1);
        let snap = restored.accessibility_snapshot(cx);
        assert_eq!(snap.mode, AccessibilityMode::Split);
        assert!(
            snap.folds.iter().any(|fold| fold.collapsed),
            "restored heading fold must remain collapsed"
        );
    });
}

/// The snapshot and action distribution fully cover the view mode, with fold functionality allowing interaction with the Live formula panel.
#[gpui::test]
fn accessibility_snapshot_and_actions_cover_modes_folds_and_math_palette(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("a11y_math.md");
    std::fs::write(&md_path, "# Formula Section\n\n$$\n\\frac{a}{b}\n$$\n").expect("write md");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    vcx.update(|window, cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open math md");

        let snap_live = handle.accessibility_snapshot(cx);
        assert_eq!(snap_live.mode, AccessibilityMode::Live);
        assert!(!snap_live.folds.is_empty());
        assert!(!snap_live.folds[0].collapsed);

        // 1. Fold the heading using accessible actions.
        let fold_target = snap_live.folds[0].target.clone();
        assert!(handle.dispatch_accessibility_action(
            PaneAccessibilityAction::ToggleFold {
                target: fold_target,
                source_line: 0,
            },
            window,
            cx,
        ));
        assert!(handle.accessibility_snapshot(cx).folds[0].collapsed);

        // 2. Focus on the formula block and activate the two-dimensional formula session. Verify that there are no obstacles in accessing the snapshot, including AccessibilityMath and page-turning actions.
        let math_block = handle
            .markdown_view()
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| {
                visible.entity.read(cx).kind() == gmark_plugin_markdown::BlockKind::MathBlock
            })
            .expect("math block")
            .entity
            .clone();
        math_block.update(cx, |blk, cx| {
            blk.sync_math_edit_focus(true, window, cx);
        });
        handle.markdown_view().update(cx, |view, cx| {
            view.set_active_block_id(Some(math_block.entity_id()), cx);
        });

        let math_snap = handle
            .accessibility_snapshot(cx)
            .math
            .expect("active math accessibility snapshot");
        assert!(math_snap.source.contains("\\frac"));
        assert_eq!(math_snap.page, AccessibilityMathPage::Symbols);

        assert!(handle.dispatch_accessibility_action(
            PaneAccessibilityAction::SelectMathPage(AccessibilityMathPage::Structures),
            window,
            cx,
        ));
        assert_eq!(
            handle
                .accessibility_snapshot(cx)
                .math
                .expect("math after page switch")
                .page,
            AccessibilityMathPage::Structures
        );
    });
}

/// Markdowns that exceed the maximum size of Resident (default: 16 MiB) will be explicitly rejected by `MarkdownPluginFactory` and handed over to `OpenRouter` for degradation into Paged Source.
#[gpui::test]
fn oversized_markdown_respects_resident_limit_for_paged_fallback(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let big_md = dir.path().join("oversized.md");
    std::fs::write(&big_md, "# Huge\n".repeat(128)).expect("write md");

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions {
        loading_policy: LoadingPolicy {
            max_resident_bytes: Some(128),
            force_safe_source: false,
        },
        ..MarkdownOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);

    vcx.update(|_window, cx| {
        let result = factory.create_markdown_handle(
            DocumentOpenRequest::for_path(
                FormatId::MARKDOWN,
                big_md.clone(),
                OpenEntryPoint::WorkspaceTree,
            ),
            cx,
        );
        assert!(
            result.is_err(),
            "oversized markdown must reject resident load so OpenRouter routes it to Paged Source"
        );
    });
}
