// @author kongweiguang

//! Wave 2B regression tests: 4 root-cause slash-menu bug fixes, declarative Markdown snippet expansion/single-step undo, and plugin command contributions.

use std::sync::{Arc, Mutex};

use gmark_config::{SnippetEntry, SnippetScope, SnippetSpec};
use gmark_document_core::FormatId;
use gmark_plugin_markdown::blocks::{
    Block, BlockEvent, BlockKind, BlockRecord, EditingCommandHistory, EditingCommandId,
    SlashMenuEntry, set_markdown_snippets_callback_with_generation, set_markdown_snippets_provider,
};
use gmark_plugin_markdown::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand, DocumentPluginFactory, PluginId};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{DocumentOpenRequest, PaneItemEventSink, PluginFactoryRegistry, Workbench};
use gpui::{App, AppContext, Entity, KeyDownEvent, Keystroke, TestAppContext, VisualTestContext};
use tempfile::TempDir;

fn init_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn make_snippet(
    pack_id: &str,
    id: &str,
    title: &str,
    description: Option<&str>,
    aliases: &[&str],
    scopes: Vec<SnippetScope>,
    body: &str,
) -> SnippetEntry {
    SnippetEntry {
        pack_id: pack_id.to_owned(),
        pack_name: "测试片段包".to_owned(),
        qualified_id: format!("{pack_id}/{id}"),
        spec: Arc::new(SnippetSpec {
            id: id.to_owned(),
            title: title.to_owned(),
            description: description.map(ToOwned::to_owned),
            aliases: aliases.iter().map(|s| (*s).to_owned()).collect(),
            scopes,
            languages: Vec::new(),
            body: body.to_owned(),
            icon: Some("code".to_owned()),
        }),
    }
}

fn open_markdown_in_workbench<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    &'a mut VisualTestContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let file_path = dir.path().join("wave2b.md");
    std::fs::write(&file_path, content).expect("write markdown");
    cx.update(init_test_globals);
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
                    file_path,
                    gmark_application::OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open markdown");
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

#[gpui::test]
async fn editing_command_history_uses_callback_and_updates_recent(cx: &mut TestAppContext) {
    let recorded: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = Arc::clone(&recorded);

    cx.update(|cx| {
        init_test_globals(cx);
        EditingCommandHistory::set_persist_callback(
            Arc::new(move |recent, _cx| {
                recorded_clone.lock().expect("lock").push(recent);
            }),
            cx,
        );
        EditingCommandHistory::init_with_recent(
            vec!["quote".to_owned(), "non_existent".to_owned()],
            cx,
        );
        assert_eq!(
            EditingCommandHistory::recent(cx),
            vec![EditingCommandId::Quote]
        );

        EditingCommandHistory::record(EditingCommandId::Heading2, cx);
        // Non-slash commands must not pollute the Recent history or trigger the callback.
        EditingCommandHistory::record(EditingCommandId::Bold, cx);
        assert_eq!(
            EditingCommandHistory::recent(cx),
            vec![EditingCommandId::Heading2, EditingCommandId::Quote]
        );
    });

    let calls = recorded.lock().expect("lock").clone();
    assert_eq!(
        calls,
        vec![vec!["heading_2".to_owned(), "quote".to_owned()]]
    );

    // Executing a slash command through the real MarkdownView should automatically write to Recent and trigger the callback.
    let (_dir, _wb, md_view, vcx) = open_markdown_in_workbench("初始正文", cx);
    let block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    vcx.update(|_window, cx| {
        block.update(cx, |blk, cx| {
            cx.emit(BlockEvent::RequestSlashCommand {
                command: EditingCommandId::CalloutTip,
                trigger_range: 0..0,
            });
            let _ = blk;
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(
            EditingCommandHistory::recent(cx).first().copied(),
            Some(EditingCommandId::CalloutTip)
        );
    });
    assert_eq!(recorded.lock().expect("lock").len(), 2);
}

#[gpui::test]
async fn empty_slash_menu_enter_and_tab_dismiss_without_swallowing(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let block = cx.update(|cx| {
        cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("/nonexistent_cmd_xyz")))
    });

    for key in ["enter", "tab"] {
        cx.update(|cx| {
            block.update(cx, |blk, cx| {
                let end = blk.visible_len();
                blk.selected_range = end..end;
                blk.slash_menu_dismissed_query = None;
                blk.refresh_slash_menu(cx);
                assert!(blk.slash_menu.is_some(), "menu should open for /query");
                assert!(
                    blk.slash_menu_filtered_entries().is_empty(),
                    "query should yield empty filtered list"
                );
                let event = KeyDownEvent {
                    keystroke: Keystroke::parse(key).expect("parse key"),
                    is_held: false,
                    prefer_character_input: false,
                };
                let swallowed = blk.handle_slash_menu_key(&event, cx);
                assert!(
                    !swallowed,
                    "{key} on empty slash menu must NOT swallow the key"
                );
                assert!(
                    blk.slash_menu.is_none(),
                    "{key} on empty slash menu must dismiss the menu"
                );
            });
        });
    }

    // commit_slash_menu must likewise collapse the menu and return false when there are no candidates.
    cx.update(|cx| {
        block.update(cx, |blk, cx| {
            let end = blk.visible_len();
            blk.selected_range = end..end;
            blk.slash_menu_dismissed_query = None;
            blk.refresh_slash_menu(cx);
            assert!(blk.slash_menu.is_some());
            assert!(!blk.commit_slash_menu(cx));
            assert!(blk.slash_menu.is_none());
        });
    });
}

#[gpui::test]
async fn mermaid_slash_preserves_existing_prefix_text(cx: &mut TestAppContext) {
    let (_dir, _wb, md_view, vcx) = open_markdown_in_workbench("流程图说明 /mermaid", cx);
    let first_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    let trigger = {
        let text = vcx.read(|cx| first_block.read(cx).display_text().to_owned());
        let start = text.rfind("/mermaid").expect("trigger start");
        start..start + "/mermaid".len()
    };

    vcx.update(|_window, cx| {
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestSlashCommand {
                command: EditingCommandId::Mermaid,
                trigger_range: trigger,
            });
        });
    });
    vcx.run_until_parked();

    vcx.read(|cx| {
        let blocks = md_view.read(cx).tree().visible_blocks();
        assert_eq!(
            blocks.len(),
            2,
            "mermaid should be inserted below non-empty block"
        );
        assert!(
            blocks[0]
                .entity
                .read(cx)
                .display_text()
                .contains("流程图说明"),
            "existing prefix text must be preserved"
        );
        assert_eq!(blocks[1].entity.read(cx).kind(), BlockKind::MermaidBlock);
    });
}

#[gpui::test]
async fn footnote_reference_scans_full_doc_and_allocates_next_unused_id(cx: &mut TestAppContext) {
    let content = "第一段包含脚注[^1]。\n\n第二段包含另一个脚注[^2]。\n\n[^1]: 定义一\n\n[^2]: 定义二\n\n插入点 ";
    let (_dir, _wb, md_view, vcx) = open_markdown_in_workbench(content, cx);
    let last_block = vcx.read(|cx| {
        let blocks = md_view.read(cx).tree().visible_blocks();
        blocks.last().expect("last block").entity.clone()
    });
    vcx.update(|_window, cx| {
        last_block.update(cx, |blk, cx| {
            let end = blk.visible_len();
            blk.selected_range = end..end;
            cx.emit(BlockEvent::RequestEditingCommand {
                command: EditingCommandId::FootnoteReference,
            });
        });
    });
    vcx.run_until_parked();

    let source = vcx.read(|cx| md_view.read(cx).markdown_source_snapshot(cx));
    assert!(
        source.contains("[^3]"),
        "expected next unused footnote [^3], got:\n{source}"
    );
}

#[gpui::test]
async fn slash_snippet_filtering_and_single_undo_for_single_and_multiblock(
    cx: &mut TestAppContext,
) {
    let inline_snippet = make_snippet(
        "user.notes",
        "greet_zh",
        "问候语",
        Some("插入带 Emoji 的中文问候"),
        &["hi", "wenhou"],
        vec![SnippetScope::Markdown],
        "你好🚀${1:朋友}！",
    );
    let block_snippet = make_snippet(
        "user.notes",
        "meeting_card",
        "会议纪要卡片",
        Some("插入标题与 Callout 模板"),
        &["meeting", "hyjy"],
        vec![SnippetScope::Markdown],
        "## 会议主题\n\n> [!NOTE] 纪要\n> 记录要点✨",
    );
    let typst_only = make_snippet(
        "user.typst",
        "typst_box",
        "Typst Box",
        None,
        &["box"],
        vec![SnippetScope::Typst],
        "#box[hi]",
    );

    // 1. Filtering matches by title / description / aliases / id and excludes non-Markdown scopes.
    let (_dir, _wb, md_view, vcx) = open_markdown_in_workbench("前缀 /hi 后缀", cx);
    vcx.update(|_window, cx| {
        set_markdown_snippets_provider(
            vec![
                inline_snippet.clone(),
                block_snippet.clone(),
                typst_only.clone(),
            ],
            cx,
        );
    });
    let first_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    vcx.update(|_window, cx| {
        first_block.update(cx, |blk, cx| {
            let end = blk.display_text().find("/hi").expect("pos") + 3;
            blk.selected_range = end..end;
            blk.refresh_slash_menu(cx);
            let entries = blk.slash_menu_filtered_entries();
            assert!(entries.iter().any(|e| matches!(
                e,
                SlashMenuEntry::Snippet(s) if s.qualified_id == "user.notes/greet_zh"
            )));
            assert!(!entries.iter().any(|e| matches!(
                e,
                SlashMenuEntry::Snippet(s) if s.qualified_id == "user.typst/typst_box"
            )));
        });
    });

    // 2. A single-line CJK + Emoji snippet replaces trigger_range and one Undo fully restores it.
    let before_inline = vcx.read(|cx| md_view.read(cx).markdown_source_snapshot(cx));
    let inline_range = {
        let text = vcx.read(|cx| first_block.read(cx).display_text().to_owned());
        let start = text.find("/hi").expect("start");
        start..start + 3
    };
    vcx.update(|_window, cx| {
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestInsertSnippet {
                entry: inline_snippet.clone(),
                trigger_range: inline_range,
            });
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let text = first_block.read(cx).display_text();
        assert_eq!(text, "前缀 你好🚀朋友！ 后缀");
        let expected_start = "前缀 你好🚀".len();
        let expected_end = expected_start + "朋友".len();
        assert_eq!(
            first_block.read(cx).selected_range,
            expected_start..expected_end,
            "caret/selection must land on UTF-8 safe placeholder range"
        );
    });
    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            view.dispatch_document_command(DocumentCommand::Undo, window, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| md_view.read(cx).markdown_source_snapshot(cx)),
        before_inline,
        "single-line snippet insertion must revert in ONE Undo"
    );

    // 3. A multi-block Markdown snippet materializes into a real Heading + Callout, preserves prefix/suffix, and one Undo restores it.
    let (_dir2, _wb2, md_view2, vcx2) = open_markdown_in_workbench("前导 /meeting 尾随", cx);
    let block2 = vcx2.read(|cx| md_view2.read(cx).tree().visible_blocks()[0].entity.clone());
    let before_multi = vcx2.read(|cx| md_view2.read(cx).markdown_source_snapshot(cx));
    let multi_range = {
        let text = vcx2.read(|cx| block2.read(cx).display_text().to_owned());
        let start = text.find("/meeting").expect("start");
        start..start + "/meeting".len()
    };
    vcx2.update(|_window, cx| {
        block2.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestInsertSnippet {
                entry: block_snippet.clone(),
                trigger_range: multi_range,
            });
        });
    });
    vcx2.run_until_parked();
    vcx2.read(|cx| {
        let blocks = md_view2.read(cx).tree().visible_blocks();
        assert!(
            blocks.len() >= 2,
            "multi-block snippet must materialize multiple blocks"
        );
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b.entity.read(cx).kind(), BlockKind::Heading { level: 2 }))
        );
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b.entity.read(cx).kind(), BlockKind::Callout(_)))
        );
        let source = md_view2.read(cx).markdown_source_snapshot(cx);
        assert!(source.contains("前导"));
        assert!(source.contains("尾随"));
        assert!(source.contains("记录要点✨"));
    });
    vcx2.update(|window, cx| {
        md_view2.update(cx, |view, cx| {
            view.dispatch_document_command(DocumentCommand::Undo, window, cx);
        });
    });
    vcx2.run_until_parked();
    assert_eq!(
        vcx2.read(|cx| md_view2.read(cx).markdown_source_snapshot(cx)),
        before_multi,
        "multi-block snippet insertion must revert in ONE Undo"
    );
}

#[test]
fn markdown_plugin_factory_declares_expected_command_contributions() {
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let commands = factory.command_contributions();
    let ids: Vec<&str> = commands.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "markdown:toggle_focus_mode",
            "markdown:toggle_typewriter_mode",
            "markdown:insert_resource",
        ]
    );
    for contribution in commands {
        assert_eq!(
            contribution.plugin_id,
            Some(PluginId::new("gmark.markdown"))
        );
        assert_eq!(contribution.format_ids, vec![FormatId::MARKDOWN]);
    }
}

#[gpui::test]
async fn command_palette_snippet_expands_live_selection_and_forwards_source_mode(
    cx: &mut TestAppContext,
) {
    let wrap = make_snippet(
        "user",
        "wrap_note",
        "包裹注释",
        None,
        &["wn"],
        vec![SnippetScope::Markdown, SnippetScope::Source],
        "**$SELECTION**（已标记）",
    );
    let (_dir, _wb, md_view, vcx) = open_markdown_in_workbench("前文 重点内容 后文", cx);
    let first_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());

    vcx.update(|window, cx| {
        set_markdown_snippets_provider(vec![wrap.clone()], cx);
        gmark_plugin_source::SourceSnippetProvider::set_entries(vec![wrap.clone()], cx);

        let text = first_block.read(cx).display_text().to_owned();
        let start = text.find("重点内容").expect("start");
        let end = start + "重点内容".len();
        first_block.update(cx, |blk, _cx| {
            blk.selected_range = start..end;
        });
        let block_id = first_block.entity_id();
        md_view.update(cx, |view, cx| {
            view.set_active_block_id(Some(block_id), cx);
            let cmd = DocumentCommand::Custom("source:insert_snippet:user/wrap_note".to_owned());
            assert_eq!(
                view.dispatch_document_command(cmd, window, cx),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let source = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            source.contains("**重点内容**（已标记）"),
            "live selection should expand $SELECTION, got: {source}"
        );
    });

    // Single undo reverts command-palette snippet in Live mode.
    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            view.dispatch_document_command(DocumentCommand::Undo, window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(
            md_view.read(cx).markdown_source_snapshot(cx).trim(),
            "前文 重点内容 后文"
        );
    });

    // Preview mode rejects snippet insertion.
    vcx.update(|window, cx| {
        md_view.update(cx, |view, cx| {
            view.dispatch_document_command(
                DocumentCommand::SetViewMode("preview".to_owned()),
                window,
                cx,
            );
            let cmd = DocumentCommand::Custom("source:insert_snippet:user/wrap_note".to_owned());
            assert!(matches!(
                view.dispatch_document_command(cmd, window, cx),
                CommandDispatchResult::Unsupported(_)
            ));
        });
    });
}

#[gpui::test]
async fn multiblock_snippet_projects_placeholder_to_first_block_not_last(cx: &mut TestAppContext) {
    let template = make_snippet(
        "user",
        "sec_tpl",
        "章节模板",
        None,
        &["sec"],
        vec![SnippetScope::Markdown],
        "## ${1:标题}\n\n正文段落",
    );
    let (_dir, _wb, md_view, vcx) = open_markdown_in_workbench("前导 /sec 尾随", cx);
    let block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    let trigger = {
        let text = vcx.read(|cx| block.read(cx).display_text().to_owned());
        let start = text.find("/sec").expect("trigger");
        start..start + "/sec".len()
    };

    vcx.update(|_window, cx| {
        set_markdown_snippets_provider(vec![template.clone()], cx);
        block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestInsertSnippet {
                entry: template.clone(),
                trigger_range: trigger,
            });
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let active_id = md_view
            .read(cx)
            .active_block_id()
            .expect("active block set after multiblock insert");
        let active_blk = md_view
            .read(cx)
            .tree()
            .block_entity_by_id(active_id)
            .expect("active block entity");
        let blk = active_blk.read(cx);
        assert!(
            matches!(blk.kind(), BlockKind::Heading { level: 2 }),
            "selection should land on Heading block, got {:?}",
            blk.kind()
        );
        let selected = &blk.display_text()[blk.selected_range.clone()];
        assert_eq!(selected, "标题");
    });
}

#[gpui::test]
async fn slash_menu_invalidates_cache_on_generation_bump_and_refetches_latest(
    cx: &mut TestAppContext,
) {
    use std::sync::atomic::{AtomicU64, Ordering};

    let v1 = make_snippet(
        "user",
        "dyn",
        "动态旧名",
        None,
        &["dyn"],
        vec![SnippetScope::Markdown],
        "OLD_BODY",
    );
    let v2 = make_snippet(
        "user",
        "dyn",
        "动态新名",
        None,
        &["dyn"],
        vec![SnippetScope::Markdown],
        "NEW_BODY",
    );
    let store = Arc::new(Mutex::new(vec![v1.clone()]));
    let generation = Arc::new(AtomicU64::new(1));

    let (_dir, _wb, md_view, vcx) = open_markdown_in_workbench("/dyn", cx);
    let block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());

    let store_cb = Arc::clone(&store);
    let gen_cb = Arc::clone(&generation);
    vcx.update(|_window, cx| {
        set_markdown_snippets_callback_with_generation(
            Arc::new(move |_cx| store_cb.lock().expect("lock").clone()),
            Arc::new(move |_cx| gen_cb.load(Ordering::Relaxed)),
            cx,
        );
        block.update(cx, |blk, cx| {
            let end = blk.visible_len();
            blk.selected_range = end..end;
            blk.refresh_slash_menu(cx);
            assert!(blk.slash_menu_filtered_entries().iter().any(|e| matches!(
                e,
                SlashMenuEntry::Snippet(s) if s.spec.title == "动态旧名"
            )));
        });

        // Update snippet & bump generation while menu stays open on same /dyn query.
        *store.lock().expect("lock") = vec![v2.clone()];
        generation.fetch_add(1, Ordering::Relaxed);
        block.update(cx, |blk, cx| {
            blk.refresh_slash_menu(cx);
            assert!(
                blk.slash_menu_filtered_entries().iter().any(|e| matches!(
                    e,
                    SlashMenuEntry::Snippet(s) if s.spec.title == "动态新名"
                )),
                "open slash menu must refresh when snippet generation increments"
            );
        });

        // Delete snippet & bump generation: open menu drops it immediately.
        store.lock().expect("lock").clear();
        generation.fetch_add(1, Ordering::Relaxed);
        block.update(cx, |blk, cx| {
            blk.refresh_slash_menu(cx);
            assert!(
                !blk.slash_menu_filtered_entries().iter().any(|e| matches!(
                    e,
                    SlashMenuEntry::Snippet(s) if s.qualified_id == "user/dyn"
                )),
                "deleted snippet must disappear from already-open slash menu"
            );
        });
    });
}
