// @author kongweiguang

//! End-to-end Markdown experience in Feishu, focus restoration after mode switching, standardized naming and intelligent editing for four modes. Regression testing is completed.

use std::sync::Arc;

use gmark_config::EditorSettingsState;
use gmark_document::{DocumentMode, FormatId};
use gmark_plugin_markdown::blocks::filter_commands;
use gmark_plugin_markdown::{
    Block, BlockKind, BlockRecord, EditingCommandId, InlineFormat, InlineTextTree,
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewMode, SLASH_COMMANDS, SharedMarkdownViewState, SharedRenderAssetManager,
    markdown_strings_for_locale,
};
use gmark_session::OpenEntryPoint;
use gmark_ui::actions::{IndentBlock, Newline, OutdentBlock};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemEventSink,
    PluginFactoryRegistry, Workbench,
};
use gpui::{App, AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
use tempfile::TempDir;

fn init_globals(cx: &mut App, lang: &str) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::new_with_language_id(lang));
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn open_doc<'a>(
    lang: &str,
    content: &str,
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    &'a mut VisualTestContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("feishu-ux.md");
    std::fs::write(&path, content).expect("write md");
    let lang = lang.to_owned();
    cx.update(move |cx| init_globals(cx, &lang));
    let (workbench, vcx) = cx.add_window_view(|_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let mut registry = PluginFactoryRegistry::new();
        registry
            .register(
                MarkdownPluginFactory::new(MarkdownOpenOptions {
                    event_sink: Some(event_sink),
                    ..MarkdownOpenOptions::default()
                })
                .into_arc(),
            )
            .expect("register markdown plugin");
        Workbench::with_factories(Arc::new(registry), cx)
    });
    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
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
            .expect("open md");
            wb.focused_item()
                .expect("focused item")
                .view()
                .downcast::<MarkdownView>()
                .expect("downcast markdown view")
        })
    });
    vcx.run_until_parked();
    (dir, workbench, md_view, vcx)
}

/// 1. When the focus mode is restored: After `Source -> Live / Preview / Split`, the focus becomes available immediately, without any residual on the surface of the unmounted source.
#[gpui::test]
async fn mode_switch_from_source_restores_focus_to_live_preview_and_split(cx: &mut TestAppContext) {
    let (_dir, workbench, md_view, vcx) = open_doc("zh-CN", "# 标题\n\n正文段落\n", cx);

    let set_mode = |vcx: &mut VisualTestContext, mode: &str| {
        vcx.update(|window, cx| {
            workbench.update(cx, |wb, cx| {
                let res = wb.dispatch_document_command(
                    DocumentCommand::SetViewMode(mode.to_owned()),
                    window,
                    cx,
                );
                assert_eq!(res, CommandDispatchResult::Handled);
            });
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    };

    // First, switch to the Source, and the focus falls onto the embedded SourceSurfaceView.
    set_mode(vcx, "source");
    vcx.update(|window, cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Source);
        assert!(
            view.source_surface()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });

    // Source -> Live: The focus is immediately restored to the active block.
    set_mode(vcx, "live");
    vcx.update(|window, cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Live);
        let active_id = view.active_block_id().expect("active block");
        let active_block = view.tree().block_entity_by_id(active_id).expect("block");
        assert!(active_block.read(cx).focus_handle.is_focused(window));
        assert!(
            !view
                .source_surface()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });

    // Source -> Preview: The focus is restored to the main handle of the render container, and Ctrl+F (Find) becomes available immediately.
    set_mode(vcx, "source");
    set_mode(vcx, "preview");
    vcx.update(|window, cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Preview);
        assert!(view.focus_handle(cx).is_focused(window));
        assert!(
            !view
                .source_surface()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Find, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    assert!(vcx.read(|cx| md_view.read(cx).find_state().visible));

    // Source -> Split: The focus is restored to the main handle of the render container.
    set_mode(vcx, "source");
    set_mode(vcx, "split");
    vcx.update(|window, cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Split);
        assert!(view.focus_handle(cx).is_focused(window));
    });
}

/// 2. Four-mode naming conventions (strictly unified between Chinese and English) are preferred over `code_folding` for end-to-end connections.
#[gpui::test]
async fn canonical_four_mode_names_and_code_folding_preference(cx: &mut TestAppContext) {
    let zh = markdown_strings_for_locale("zh-CN");
    assert_eq!(zh.mode_live, "实时编辑");
    assert_eq!(zh.mode_source, "源码");
    assert_eq!(zh.mode_split, "分屏");
    assert_eq!(zh.mode_preview, "预览");

    let en = markdown_strings_for_locale("en-US");
    assert_eq!(en.mode_live, "Live");
    assert_eq!(en.mode_source, "Source");
    assert_eq!(en.mode_split, "Split");
    assert_eq!(en.mode_preview, "Preview");

    let (_dir, workbench, md_view, vcx) = open_doc("zh-CN", "# 第一章\n\n折叠正文\n", cx);
    vcx.read(|cx| {
        let item = workbench.read(cx).focused_item().expect("item");
        let modes = item.available_modes(cx);
        let pairs: Vec<(DocumentMode, &str)> =
            modes.iter().map(|m| (m.mode, m.label.as_ref())).collect();
        assert_eq!(
            pairs,
            vec![
                (DocumentMode::Live, "实时编辑"),
                (DocumentMode::Source, "源码"),
                (DocumentMode::Split, "分屏"),
                (DocumentMode::Preview, "预览"),
            ]
        );
        assert_eq!(
            item.status_bar_contribution(cx).mode_label.as_deref(),
            Some("实时编辑")
        );
    });

    // Code_folding is enabled by default: the fold icon for the heading is visible, and folding takes effect.
    assert!(vcx.debug_bounds("heading-fold-slot").is_some());
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::CollapseFold, window, cx),
                CommandDispatchResult::Handled
            );
        });
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();

    // Disable code_folding: The folded sections are hidden. The originally folded text will be displayed again, and the fold command will be set to Ignored.
    vcx.update(|window, cx| {
        let state = EditorSettingsState {
            code_folding: false,
            ..EditorSettingsState::default()
        };
        MarkdownEditorSettings::set(state, cx);
        let res = workbench.update(cx, |wb, cx| {
            wb.dispatch_document_command(DocumentCommand::CollapseFold, window, cx)
        });
        assert_eq!(res, CommandDispatchResult::Ignored);
        window.refresh();
    });
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("heading-fold-slot").is_none());
    assert_eq!(
        vcx.read(|cx| md_view.read(cx).tree().visible_blocks().len()),
        2
    );
}

/// 3. Selected tasks with deletion lines/dimmed visual states can be highlighted in real-time using a floating format bar.
#[gpui::test]
async fn checked_task_styling_and_selection_toolbar_active_highlight(cx: &mut TestAppContext) {
    let doc = "- [x] 已完成任务\n- [ ] 待办任务\n\n普通 **加粗词** 与 *斜体词* 与 ==高亮词== 以及 [文档](https://example.com)\n";
    let (_dir, _wb, md_view, vcx) = open_doc("zh-CN", doc, cx);

    assert!(vcx.debug_bounds("task-item-checked").is_some());
    assert!(vcx.debug_bounds("task-checkbox-check").is_some());
    assert!(vcx.debug_bounds("task-item-unchecked").is_some());

    // When the bolded word is selected, the floating format bar becomes active with the exact values Bold=true and Italic=false. The button selector in the active state is also rendered accordingly.
    let para = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|v| v.entity.read(cx).display_text().contains("加粗词"))
            .expect("paragraph")
            .entity
            .clone()
    });
    vcx.update(|window, cx| {
        para.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let text = blk.display_text().to_owned();
            let start = text.find("加粗词").expect("bold start");
            blk.selected_range = start..(start + "加粗词".len());
            blk.refresh_selection_toolbar();
            assert!(blk.selection_toolbar_visible());
            assert!(blk.is_selection_format_active(InlineFormat::Bold));
            assert!(!blk.is_selection_format_active(InlineFormat::Italic));
            assert!(!blk.is_selection_format_active(InlineFormat::Highlight));
            assert!(!blk.is_selection_link_active());
            cx.notify();
        });
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("selection-toolbar-active-bold").is_some());

    // Switch the selection to the linked text, and verify that the link is activated.
    vcx.update(|_window, cx| {
        para.update(cx, |blk, cx| {
            blk.clear_inline_projection();
            let text = blk.display_text().to_owned();
            let start = text.find("文档").expect("link start");
            blk.selected_range = start..(start + "文档".len());
            blk.refresh_selection_toolbar();
            assert!(blk.is_selection_link_active());
            assert!(!blk.is_selection_format_active(InlineFormat::Bold));
            cx.notify();
        });
    });
}

/// 4. In the slash-separated menu, key words in Chinese, Pinyin, and Markdown syntax are filtered based on their similarity.
#[test]
fn slash_menu_multilingual_pinyin_and_syntax_fuzzy_filter() {
    let cases: &[(&str, EditingCommandId)] = &[
        ("h1", EditingCommandId::Heading1),
        ("#", EditingCommandId::Heading1),
        ("##", EditingCommandId::Heading2),
        ("code", EditingCommandId::CodeBlock),
        ("```", EditingCommandId::CodeBlock),
        ("todo", EditingCommandId::TaskList),
        ("[]", EditingCommandId::TaskList),
        ("callout", EditingCommandId::CalloutNote),
        ("高亮块", EditingCommandId::CalloutNote),
        ("biaoge", EditingCommandId::Table),
        ("表", EditingCommandId::Table),
        (">", EditingCommandId::Quote),
        ("---", EditingCommandId::HorizontalRule),
        ("$$", EditingCommandId::Math),
    ];
    for (query, expected) in cases {
        let results = filter_commands(&SLASH_COMMANDS, query);
        assert!(
            results.contains(expected),
            "slash query '{query}' should match {expected:?}, got {results:?}"
        );
    }
}

/// 5. Intelligent writing end-to-end: quick prefix conversion to blocks, graceful exit with empty lists/empty tasks/empty references, strict interception of Tab/Shift+Tab indentations and Preview.
#[gpui::test]
async fn smart_editing_shortcuts_list_quote_exit_and_preview_guards(cx: &mut TestAppContext) {
    // 5a. Quick prefix matrix (allows direct input of `[] `, `[ ] `, `--- `).
    assert_eq!(
        BlockKind::detect_markdown_shortcut("# "),
        Some((BlockKind::Heading { level: 1 }, 2))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut("## "),
        Some((BlockKind::Heading { level: 2 }, 3))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut("### "),
        Some((BlockKind::Heading { level: 3 }, 4))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut("- "),
        Some((BlockKind::BulletedListItem, 2))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut("* "),
        Some((BlockKind::BulletedListItem, 2))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut("1. "),
        Some((BlockKind::NumberedListItem, 3))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut("[] "),
        Some((BlockKind::TaskListItem { checked: false }, 3))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut("[ ] "),
        Some((BlockKind::TaskListItem { checked: false }, 4))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut("> "),
        Some((BlockKind::Quote, 2))
    );
    assert_eq!(
        BlockKind::detect_markdown_shortcut("--- "),
        Some((BlockKind::Separator, 4))
    );
    assert_eq!(BlockKind::detect_markdown_shortcut("[link](url)"), None);

    // 5b. Empty list items/empty task items can be entered again by pressing Enter twice, then the text will revert to normal paragraph format. Alternatively, use Tab or Shift+Tab to indent the text.
    let (_dir, workbench, md_view, vcx) = open_doc(
        "zh-CN",
        "- 第一项\n- 第二项\n\n- [ ] 待办\n\n> 引用正文\n",
        cx,
    );

    // Tab indent the second item, Shift+Tab retract it back to the top level.
    let second_item = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[1].entity.clone());
    vcx.update(|window, cx| {
        second_item.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            blk.on_indent_block(&IndentBlock, window, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(vcx.read(|cx| second_item.read(cx).render_depth), 1);

    vcx.update(|window, cx| {
        second_item.update(cx, |blk, cx| {
            blk.on_outdent_block(&OutdentBlock, window, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(vcx.read(|cx| second_item.read(cx).render_depth), 0);

    // Press Enter at the end of the empty task item to continue creating more items. Then, press Enter again to gracefully exit and return to normal paragraph formatting.
    let task_block = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|v| matches!(v.entity.read(cx).kind(), BlockKind::TaskListItem { .. }))
            .expect("task block")
            .entity
            .clone()
    });
    vcx.update(|window, cx| {
        task_block.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let end = blk.visible_len();
            blk.selected_range = end..end;
            blk.on_newline(&Newline, window, cx);
        });
    });
    vcx.run_until_parked();
    let new_empty_task = vcx.read(|cx| {
        let id = md_view.read(cx).active_block_id().expect("new task id");
        md_view
            .read(cx)
            .tree()
            .block_entity_by_id(id)
            .expect("new task")
    });
    vcx.read(|cx| {
        assert_eq!(
            new_empty_task.read(cx).kind(),
            BlockKind::TaskListItem { checked: false }
        );
        assert!(new_empty_task.read(cx).is_empty());
    });
    // Press Enter after clicking on an empty task item -> the item will revert to being a normal paragraph.
    vcx.update(|window, cx| {
        new_empty_task.update(cx, |blk, cx| {
            blk.on_newline(&Newline, window, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| new_empty_task.read(cx).kind()),
        BlockKind::Paragraph
    );

    // Press Enter at the end of the reference block to continue with the empty reference line. Press Enter again to break the line wrap and start a new paragraph.
    let quote_block = vcx.read(|cx| {
        md_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|v| v.entity.read(cx).kind() == BlockKind::Quote)
            .expect("quote block")
            .entity
            .clone()
    });
    vcx.update(|window, cx| {
        quote_block.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let end = blk.visible_len();
            blk.selected_range = end..end;
            blk.on_newline(&Newline, window, cx);
            assert!(blk.display_text().ends_with('\n'));
            blk.on_newline(&Newline, window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(quote_block.read(cx).display_text(), "引用正文");
        let after_id = md_view.read(cx).active_block_id().expect("after quote");
        let after = md_view
            .read(cx)
            .tree()
            .block_entity_by_id(after_id)
            .expect("para");
        assert_eq!(after.read(cx).kind(), BlockKind::Paragraph);
    });

    // 5c. In the preview mode, actions like Enter, Tab, Shift+Tab, or navigating between blocks are strictly blocked. No unauthorized writes are allowed.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.dispatch_document_command(
                DocumentCommand::SetViewMode("preview".to_owned()),
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    let before_snapshot = vcx.read(|cx| md_view.read(cx).document().text());
    vcx.update(|window, cx| {
        let first = md_view.read(cx).tree().visible_blocks()[0].entity.clone();
        first.update(cx, |blk, cx| {
            blk.on_newline(&Newline, window, cx);
            blk.on_indent_block(&IndentBlock, window, cx);
            blk.on_outdent_block(&OutdentBlock, window, cx);
            blk.convert_to_paragraph(cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| md_view.read(cx).document().text()),
        before_snapshot
    );
    // It has been confirmed that pressing Enter on the `---` paragraph will immediately convert it into a Separator format in Live.
    let sep_block = vcx.update(|_window, cx| {
        cx.new(|cx| {
            Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::plain("---".to_owned()),
                ),
            )
        })
    });
    vcx.update(|window, cx| {
        sep_block.update(cx, |blk, cx| {
            blk.selected_range = 3..3;
            blk.on_newline(&Newline, window, cx);
        });
    });
    assert_eq!(
        vcx.read(|cx| sep_block.read(cx).kind()),
        BlockKind::Separator
    );
}
