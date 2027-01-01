// @author kongweiguang

//! 飞书风格 Markdown 体验、切模式焦点恢复、四模式规范命名与智能编辑闭环回归测试。

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_config::EditorSettingsState;
use gmark_document::{DocumentMode, FormatId};
use gmark_plugin_markdown::blocks::filter_commands;
use gmark_plugin_markdown::{
    Block, BlockKind, BlockRecord, EditingCommandId, InlineFormat, InlineTextTree,
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    MarkdownViewMode, SLASH_COMMANDS, SharedMarkdownViewState, SharedRenderAssetManager,
    markdown_strings_for_locale,
};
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

/// 1. 切模式焦点恢复：`Source -> Live / Preview / Split` 后焦点立即可用，不再残留于卸载的源码表面。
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

    // 先切至 Source，焦点落入内嵌 SourceSurfaceView。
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

    // Source -> Live：焦点立即恢复至活动块。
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

    // Source -> Preview：焦点恢复至渲染容器主焦点句柄，且 Ctrl+F（Find）立即可用。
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

    // Source -> Split：焦点恢复至渲染容器主焦点句柄。
    set_mode(vcx, "source");
    set_mode(vcx, "split");
    vcx.update(|window, cx| {
        let view = md_view.read(cx);
        assert_eq!(view.view_mode(), MarkdownViewMode::Split);
        assert!(view.focus_handle(cx).is_focused(window));
    });
}

/// 2. 四模式规范命名（中/英严格统一）与 `code_folding` 偏好闭环。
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

    // 默认开启 code_folding：标题折叠三角可见且折叠生效。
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

    // 关闭 code_folding：折叠三角隐藏，原先被折叠的正文立即恢复显示，且折叠命令返回 Ignored。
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

/// 3. 已勾选任务项删除线/淡化视觉状态 + 浮动选区格式栏实时高亮已激活格式。
#[gpui::test]
async fn checked_task_styling_and_selection_toolbar_active_highlight(cx: &mut TestAppContext) {
    let doc = "- [x] 已完成任务\n- [ ] 待办任务\n\n普通 **加粗词** 与 *斜体词* 与 ==高亮词== 以及 [文档](https://example.com)\n";
    let (_dir, _wb, md_view, vcx) = open_doc("zh-CN", doc, cx);

    assert!(vcx.debug_bounds("task-item-checked").is_some());
    assert!(vcx.debug_bounds("task-checkbox-check").is_some());
    assert!(vcx.debug_bounds("task-item-unchecked").is_some());

    // 选中粗体词时浮动格式栏激活状态精确为 Bold=true, Italic=false，并渲染激活态按钮选择器。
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

    // 切换选区到链接文本，验证链接激活态。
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

/// 4. 斜杠菜单中英文、拼音与 Markdown 语法符号多关键词模糊过滤。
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

/// 5. 智能写作闭环：快捷前缀转块、空列表/空任务/空引用回车优雅退出、Tab/Shift+Tab 缩进与 Preview 严格拦截。
#[gpui::test]
async fn smart_editing_shortcuts_list_quote_exit_and_preview_guards(cx: &mut TestAppContext) {
    // 5a. 快捷前缀矩阵（含直接输入 `[] ` / `[ ] ` / `--- `）。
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

    // 5b. 空列表项/空任务项二次回车退出恢复为普通段落 + Tab / Shift+Tab 缩进。
    let (_dir, workbench, md_view, vcx) = open_doc(
        "zh-CN",
        "- 第一项\n- 第二项\n\n- [ ] 待办\n\n> 引用正文\n",
        cx,
    );

    // Tab 缩进第二项，Shift+Tab 反缩进回顶层。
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

    // 在非空任务项末尾按 Enter 续写空任务项，再按 Enter 优雅退出恢复为普通段落。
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
    // 空任务项再按 Enter -> 恢复为普通段落。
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

    // 引用块末尾按一次 Enter 续写空引用行，再按一次 Enter 剥离尾换行并跳出为新普通段落。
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

    // 5c. Preview 模式严格拦截 Enter / Tab / Shift+Tab / 转块，零越权写入。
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
    // 确认单独的 `---` 段落按 Enter 可在 Live 中立即转为 Separator。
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
