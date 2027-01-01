// @author kongweiguang

//! End-to-end IME pipeline, inline-projection blur safety, Live Undo coalescing & focus recovery,
//! safe auto-pair guards, Chinese full-width brackets, and full-width space block shortcuts.

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    Block, BlockKind, BlockRecord, InlineTextTree, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, SharedMarkdownViewState, SharedRenderAssetManager,
    UndoCaptureKind,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemEventSink,
    PluginFactoryRegistry, Workbench,
};
use gpui::{
    App, AppContext as _, CompositionEnd, Entity, EntityInputHandler, TestAppContext,
    VisualTestContext,
};
use tempfile::TempDir;

fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::new_with_language_id("zh-CN"));
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn open_markdown<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    &'a mut VisualTestContext,
) {
    let dir = TempDir::new().ok();
    let Some(dir) = dir else {
        panic!("failed to create tempdir");
    };
    let path = dir.path().join("ime-pipeline.md");
    assert!(std::fs::write(&path, content).is_ok());
    cx.update(init_globals);
    let (workbench, vcx) = cx.add_window_view(|_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let mut registry = PluginFactoryRegistry::new();
        assert!(
            registry
                .register(
                    MarkdownPluginFactory::new(MarkdownOpenOptions {
                        event_sink: Some(event_sink),
                        ..MarkdownOpenOptions::default()
                    })
                    .into_arc(),
                )
                .is_ok()
        );
        Workbench::with_factories(Arc::new(registry), cx)
    });
    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert!(
                wb.open_document(
                    DocumentOpenRequest::for_path(
                        FormatId::MARKDOWN,
                        path,
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    None,
                    window,
                    cx,
                )
                .is_ok()
            );
            let Some(item) = wb.focused_item() else {
                panic!("focused item missing");
            };
            let Ok(view) = item.view().downcast::<MarkdownView>() else {
                panic!("failed to downcast MarkdownView");
            };
            view
        })
    });
    vcx.run_until_parked();
    (dir, workbench, md_view, vcx)
}

#[gpui::test]
async fn inline_projection_blur_during_ime_does_not_drop_chinese_commit(cx: &mut TestAppContext) {
    let (_dir, _wb, view, vcx) = open_markdown("前置 **粗体词** 后置", cx);

    let block = vcx.read(|cx| view.read(cx).tree().visible_blocks()[0].entity.clone());

    vcx.update(|window, cx| {
        window.activate_window();
        block.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            // Enter the caret symbol inside the **bold words**, then expand the inline projection.
            let inside = "前置 ".len() + "粗".len();
            blk.selected_range = inside..inside;
            blk.sync_inline_projection_for_focus(true);
            assert!(
                blk.has_active_inline_projection(),
                "inline bold projection must expand while focused"
            );

            // Start native IME composition and stage preedit.
            blk.composition_started(window, cx);
            blk.replace_and_mark_text_in_range(None, "ceshi", None, window, cx);
            assert!(blk.has_ime_composition());

            // Simulate a transient blur while IME candidate window is active.
            blk.sync_inline_projection_for_focus(false);
            assert!(
                blk.has_active_inline_projection(),
                "transient blur during IME composition must preserve inline projection"
            );

            // Commit Chinese result and end composition while unfocused (simulating virtualized off-screen block).
            window.blur(cx);
            blk.replace_text_in_range(None, "测试", window, cx);
            blk.composition_ended(CompositionEnd::Committed, window, cx);
            assert!(
                blk.display_text().contains("测试"),
                "IME Chinese commit inside bold span must never be silently dropped; got: {}",
                blk.display_text()
            );
            assert!(
                !blk.has_active_inline_projection(),
                "inline projection must clear immediately when composition ends while unfocused"
            );
        });
    });
}

#[gpui::test]
async fn live_undo_coalesces_typing_restores_block_focus_and_guards_ime(cx: &mut TestAppContext) {
    let (_dir, _wb, view, vcx) = open_markdown("First paragraph\n\nSecond paragraph", cx);

    // 1. Continuous single-line typing within 600ms coalesces into one Undo step.
    vcx.update(|_window, cx| {
        view.update(cx, |md, _cx| {
            assert!(
                md.document()
                    .commit_minimal_text_change("First paragraph\n\nSecond paragraph!")
                    .is_ok()
            );
            assert!(
                md.document()
                    .commit_minimal_text_change("First paragraph\n\nSecond paragraph!a")
                    .is_ok()
            );
            assert!(
                md.document()
                    .commit_minimal_text_change("First paragraph\n\nSecond paragraph!ab")
                    .is_ok()
            );
        });
    });

    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).document().text(),
            "First paragraph\n\nSecond paragraph!ab"
        );
    });

    // 2. While IME composition is active on a block, Undo must not mutate the document.
    vcx.update(|window, cx| {
        window.activate_window();
        let second_block = view.read(cx).tree().visible_blocks()[1].entity.clone();
        second_block.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            blk.composition_started(window, cx);
            blk.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
        });
        view.update(cx, |md, cx| {
            assert_eq!(
                md.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                md.document().text(),
                "First paragraph\n\nSecond paragraph!ab",
                "Undo must not mutate document while IME composition is active"
            );
        });
        second_block.update(cx, |blk, cx| {
            blk.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
    });

    // 3. After IME ends, a single Undo reverts the entire coalesced "!ab" group AND restores focus to block 1.
    vcx.update(|window, cx| {
        view.update(cx, |md, cx| {
            assert_eq!(
                md.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                md.document().text(),
                "First paragraph\n\nSecond paragraph",
                "one Undo should revert the entire coalesced typing group"
            );
            let blocks = md.tree().visible_blocks();
            assert_eq!(blocks.len(), 2);
            let restored = &blocks[1].entity;
            assert!(
                restored.read(cx).focus_handle.is_focused(window),
                "Live Undo must restore window focus to the edited block"
            );
            assert_eq!(
                restored.read(cx).cursor_offset(),
                "Second paragraph".len(),
                "Live Undo must restore block-local caret offset"
            );
        });
    });

    // 4. Redo restores "!ab" and keeps focus & caret at end of block 1.
    vcx.update(|window, cx| {
        view.update(cx, |md, cx| {
            assert_eq!(
                md.dispatch_document_command(DocumentCommand::Redo, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                md.document().text(),
                "First paragraph\n\nSecond paragraph!ab"
            );
            let restored = &md.tree().visible_blocks()[1].entity;
            assert!(restored.read(cx).focus_handle.is_focused(window));
            assert_eq!(
                restored.read(cx).cursor_offset(),
                "Second paragraph!ab".len()
            );

            // 5. IME commit / multi-char paste must break out of the preceding typing group.
            md.document()
                .record_undo_capture_kind(UndoCaptureKind::ImeCompositionCommit);
            assert!(
                md.document()
                    .commit_minimal_text_change("First paragraph\n\nSecond paragraph!ab中")
                    .is_ok()
            );
            assert!(
                md.document()
                    .commit_minimal_text_change("First paragraph\n\nSecond paragraph!ab中pasted")
                    .is_ok()
            );
            assert_eq!(
                md.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                md.document().text(),
                "First paragraph\n\nSecond paragraph!ab中",
                "multi-char paste must undo independently"
            );
            assert_eq!(
                md.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(
                md.document().text(),
                "First paragraph\n\nSecond paragraph!ab",
                "single-char IME commit must undo independently from preceding ASCII typing"
            );
        });
    });
}

#[gpui::test]
async fn auto_pair_context_guards_cjk_brackets_and_ime_commit(cx: &mut TestAppContext) {
    let (_dir, _wb, _view, vcx) = open_markdown("", cx);

    vcx.update(|window, cx| {
        // 1. Snake_case `foo_bar` and currency `$100` must NOT auto-pair.
        let block = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("foo")));
        block.update(cx, |blk, cx| {
            blk.selected_range = 3..3;
            assert!(!blk.try_apply_auto_pair_input(3..3, "_", cx));
            blk.replace_text_in_visible_range(3..3, "_", None, false, cx);
            assert_eq!(blk.display_text(), "foo_");
        });

        let price_block = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("100")));
        price_block.update(cx, |blk, cx| {
            blk.selected_range = 0..0;
            assert!(!blk.try_apply_auto_pair_input(0..0, "$", cx));
        });

        // 2. Code block suppresses Markdown emphasis auto-pairing.
        let code_block = cx.new(|cx| {
            Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::CodeBlock { language: None },
                    InlineTextTree::plain(""),
                ),
            )
        });
        code_block.update(cx, |blk, cx| {
            blk.selected_range = 0..0;
            assert!(!blk.try_apply_auto_pair_input(0..0, "*", cx));
            assert!(!blk.try_apply_auto_pair_input(0..0, "_", cx));
            assert!(!blk.try_apply_auto_pair_input(0..0, "$", cx));
            assert!(blk.try_apply_auto_pair_input(0..0, "(", cx));
            assert_eq!(blk.display_text(), "()");
        });

        // 3. Chinese full-width brackets: auto-pair, smart skip, backspace pair delete; smart quotes untouched.
        for (open, close) in [
            ("（", "）"),
            ("【", "】"),
            ("《", "》"),
            ("「", "」"),
            ("『", "』"),
        ] {
            let blk_ent = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("")));
            blk_ent.update(cx, |blk, cx| {
                assert!(blk.try_apply_auto_pair_input(0..0, open, cx));
                assert_eq!(blk.display_text(), format!("{open}{close}"));
                assert_eq!(blk.cursor_offset(), open.len());
                // Smart skip over closing bracket.
                assert!(blk.try_apply_auto_pair_input(open.len()..open.len(), close, cx));
                assert_eq!(blk.cursor_offset(), open.len() + close.len());
                // Move back inside empty pair and delete atomically.
                blk.selected_range = open.len()..open.len();
                assert!(blk.try_delete_empty_auto_pair(cx));
                assert_eq!(blk.display_text(), "");
            });
        }

        // Smart quotes “ / ‘ must NOT auto-pair to avoid colliding with OS IME.
        let quote_blk = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("")));
        quote_blk.update(cx, |blk, cx| {
            assert!(!blk.try_apply_auto_pair_input(0..0, "“", cx));
            assert!(!blk.try_apply_auto_pair_input(0..0, "‘", cx));
        });

        // 4. IME single-char bracket commit reuses safe auto-pair subset.
        let ime_blk = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("")));
        ime_blk.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            blk.composition_started(window, cx);
            blk.replace_text_in_range(None, "（", window, cx);
            blk.composition_ended(CompositionEnd::Committed, window, cx);
            assert_eq!(blk.display_text(), "（）");
            assert_eq!(blk.cursor_offset(), "（".len());
        });
    });
}

#[test]
fn block_shortcuts_support_full_width_ideographic_space() {
    let fw = "\u{3000}";
    assert_eq!(
        BlockKind::detect_markdown_shortcut(&format!("#{fw}标题")),
        Some((BlockKind::Heading { level: 1 }, 1 + fw.len()))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut(&format!("###{fw}小节")),
        Some((BlockKind::Heading { level: 3 }, 3 + fw.len()))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut(&format!("-{fw}列表")),
        Some((BlockKind::BulletedListItem, 1 + fw.len()))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut(&format!(">{fw}引用")),
        Some((BlockKind::Quote, 1 + fw.len()))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut(&format!("1.{fw}有序")),
        Some((BlockKind::NumberedListItem, 2 + fw.len()))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut(&format!("-{fw}[x]{fw}任务")),
        Some((
            BlockKind::TaskListItem { checked: true },
            1 + fw.len() + 3 + fw.len()
        ))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut(&format!("---{fw}")),
        Some((BlockKind::Separator, 3 + fw.len()))
    );
}

/// Verified that the macOS `NSTextInputClient` implicit IME session does not contaminate the undo stack within a Markdown block, and exits the combined state immediately after submission.
#[cfg(not(target_os = "windows"))]
#[gpui::test]
async fn macos_implicit_ime_session_commits_cleanly_and_cancel_preserves_undo(
    cx: &mut TestAppContext,
) {
    let (_dir, _wb, view, vcx) = open_markdown("Hello", cx);

    vcx.update(|window, cx| {
        window.activate_window();
        let block = view.read(cx).tree().visible_blocks()[0].entity.clone();
        block.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let end = blk.display_text().len();
            blk.selected_range = end..end;
            blk.replace_text_in_range(None, "!", window, cx);
            assert_eq!(blk.display_text(), "Hello!");

            // 1. Cancel via setMarkedText("") leaves document and undo history clean.
            blk.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
            assert!(blk.has_ime_composition());
            assert_eq!(blk.display_text(), "Hello!");
            blk.replace_and_mark_text_in_range(None, "", None, window, cx);
            assert!(!blk.has_ime_composition());
            assert_eq!(blk.display_text(), "Hello!");

            // 2. Cancel via unmarkText leaves document and undo history clean.
            blk.replace_and_mark_text_in_range(None, "wei", None, window, cx);
            assert!(blk.has_ime_composition());
            blk.unmark_text(window, cx);
            assert!(!blk.has_ime_composition());
            assert_eq!(blk.display_text(), "Hello!");
        });
    });
    vcx.run_until_parked();

    // Cancelled preedits must not create Undo entries: one Undo reverts "!" back to "Hello".
    vcx.update(|window, cx| {
        view.update(cx, |md, cx| {
            assert_eq!(md.document().text(), "Hello!");
            assert_eq!(
                md.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(md.document().text(), "Hello");
            assert_eq!(
                md.dispatch_document_command(DocumentCommand::Redo, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(md.document().text(), "Hello!");
        });
    });
    vcx.run_until_parked();

    // 3. Commit via insertText immediately writes text and exits implicit composition.
    vcx.update(|window, cx| {
        let block = view.read(cx).tree().visible_blocks()[0].entity.clone();
        block.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let end = blk.display_text().len();
            blk.selected_range = end..end;
            blk.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
            assert!(blk.has_ime_composition());
            blk.replace_text_in_range(None, "你好", window, cx);
            assert!(!blk.has_ime_composition());
            assert_eq!(blk.display_text(), "Hello!你好");
        });
    });
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        view.update(cx, |md, cx| {
            assert_eq!(md.document().text(), "Hello!你好");
            assert_eq!(
                md.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(md.document().text(), "Hello!");
        });
    });
}
