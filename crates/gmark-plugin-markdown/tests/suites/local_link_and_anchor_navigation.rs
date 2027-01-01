// @author kongweiguang

//! End-to-end regression testing for local relative link routing and unified heading anchor navigation.
//!
//! Covering:
//! - `gmark_markdown::slugify` + `percent_decode_link_component` + Disambiguation for titles with the same name (`base` / `base-1` / `base-2`);
//! - The fold heading chain automatically expands and synchronizes `SharedMarkdownViewState` (not related to brother chapters);
//! - `[TOC]` Click to navigate to `#anchor`; enable real-time scrolling in the Live/Preview section, keep track of navigation history, and synchronize changes between Source and Split modes.
//! - Relative path `%20`/Chinese decoding and literal `%` fallback. The same document refers to
//!   itself as `#anchor` for local navigation. Missing target localization alerts will be reported,
//!   and `PaneItemEvent::RequestOpenLocalLink` will be triggered across documents.
//! - `custom_commands.rs` consumes `build_jump_heading_anchor_command`. If an anchor is missing, a gentle warning is issued, and the opened documents are retained.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    BlockEvent, BlockKind, InlineTextTree, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, MarkdownViewMode, SharedMarkdownViewState,
    SharedRenderAssetManager, WorkspaceLinkCandidate, format_completed_markdown_link,
};
use gmark_plugin_sdk::workspace_commands::build_jump_heading_anchor_command;
use gmark_plugin_sdk::{CommandDispatchResult, NoticeLevel, PaneItemEvent, PaneItemEventSink};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{DocumentOpenRequest, PluginFactoryRegistry, Workbench};
use gpui::{App, Entity, EntityId, TestAppContext, point, px};
use tempfile::TempDir;

fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn build_workbench_capturing_events(
    captured: Arc<Mutex<Vec<PaneItemEvent>>>,
    cx: &mut TestAppContext,
) -> (Entity<Workbench>, &mut gpui::VisualTestContext) {
    cx.update(init_globals);
    cx.add_window_view(|_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            captured
                .lock()
                .expect("lock captured events")
                .push(event.clone());
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let options = MarkdownOpenOptions {
            event_sink: Some(event_sink),
            ..MarkdownOpenOptions::default()
        };
        let mut registry = PluginFactoryRegistry::new();
        registry
            .register(MarkdownPluginFactory::new(options).into_arc())
            .expect("register markdown plugin factory");
        Workbench::with_factories(Arc::new(registry), cx)
    })
}

fn open_markdown_view(
    workbench: &Entity<Workbench>,
    path: PathBuf,
    vcx: &mut gpui::VisualTestContext,
) -> Entity<MarkdownView> {
    vcx.update(|window, cx| {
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
            .expect("open markdown file");
            wb.focused_item()
                .expect("focused item")
                .view()
                .downcast::<MarkdownView>()
                .expect("downcast markdown view")
        })
    })
}

fn heading_entity_ids(view: &Entity<MarkdownView>, cx: &App) -> Vec<(EntityId, u8, String)> {
    view.read(cx)
        .tree()
        .visible_blocks()
        .iter()
        .filter_map(|visible| {
            let blk = visible.entity.read(cx);
            if let BlockKind::Heading { level } = blk.kind() {
                Some((
                    visible.entity.entity_id(),
                    level,
                    blk.record.title.visible_text(),
                ))
            } else {
                None
            }
        })
        .collect()
}

/// Anchor counting for headings with the same name (`base` / `base-1` / `base-2`), percent decoding of Chinese anchors, retention of underscores, and rejection of pseudo-matches that consist solely of punctuation marks.
#[gpui::test]
fn heading_anchor_disambiguation_unicode_percent_decode_and_slugify_contract(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("anchors.md");
    std::fs::write(
        &doc_path,
        concat!(
            "# Section\n\n",
            "## Usage\n\nFirst usage\n\n",
            "## Usage\n\nSecond usage\n\n",
            "## Usage\n\nThird usage\n\n",
            "## 中文 标题\n\nFirst zh\n\n",
            "## 中文 标题\n\nSecond zh\n\n",
            "## API_Reference\n\nUnderscore kept\n",
        ),
    )
    .expect("write anchors.md");

    let captured = Arc::new(Mutex::new(Vec::new()));
    let (workbench, vcx) = build_workbench_capturing_events(Arc::clone(&captured), cx);
    let view = open_markdown_view(&workbench, doc_path, vcx);

    let headings = vcx.read(|cx| heading_entity_ids(&view, cx));
    assert_eq!(headings.len(), 7);
    let section_id = headings[0].0;
    let usage_0 = headings[1].0;
    let usage_1 = headings[2].0;
    let usage_2 = headings[3].0;
    let zh_0 = headings[4].0;
    let zh_1 = headings[5].0;
    let api_id = headings[6].0;

    let dispatch_anchor = |anchor: &str, vcx: &mut gpui::VisualTestContext| {
        vcx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.dispatch_document_command(
                    build_jump_heading_anchor_command(anchor),
                    window,
                    cx,
                )
            })
        })
    };

    assert_eq!(
        dispatch_anchor("usage", vcx),
        CommandDispatchResult::Handled
    );
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(usage_0)
    );

    assert_eq!(
        dispatch_anchor("usage-1", vcx),
        CommandDispatchResult::Handled
    );
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(usage_1)
    );

    assert_eq!(
        dispatch_anchor("usage-2", vcx),
        CommandDispatchResult::Handled
    );
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(usage_2)
    );

    assert_eq!(
        dispatch_anchor("%E4%B8%AD%E6%96%87-%E6%A0%87%E9%A2%98", vcx),
        CommandDispatchResult::Handled
    );
    assert_eq!(vcx.read(|cx| view.read(cx).active_block_id()), Some(zh_0));

    assert_eq!(
        dispatch_anchor("%E4%B8%AD%E6%96%87-%E6%A0%87%E9%A2%98-1", vcx),
        CommandDispatchResult::Handled
    );
    assert_eq!(vcx.read(|cx| view.read(cx).active_block_id()), Some(zh_1));

    assert_eq!(
        dispatch_anchor("API_Reference", vcx),
        CommandDispatchResult::Handled
    );
    assert_eq!(vcx.read(|cx| view.read(cx).active_block_id()), Some(api_id));

    // The anchor `!!!` should never be handled through the slugify mechanism. If it encounters errors at `"section"`, it should issue a gentle warning and retain the original active block.
    captured.lock().expect("lock").clear();
    assert_eq!(dispatch_anchor("!!!", vcx), CommandDispatchResult::Handled);
    vcx.run_until_parked();
    assert_ne!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(section_id)
    );
    assert_eq!(vcx.read(|cx| view.read(cx).active_block_id()), Some(api_id));
    let had_warning = captured.lock().expect("lock").iter().any(|ev| {
        matches!(
            ev,
            PaneItemEvent::Notice {
                level: NoticeLevel::Warning,
                ..
            }
        )
    });
    assert!(
        had_warning,
        "missing anchor must emit a gentle warning notice"
    );
}

/// When navigating to the target heading under the fold ancestor heading chain, the ancestor chain
/// must be automatically expanded, and `SharedMarkdownViewState` should be synchronized
/// accordingly. No unrelated branches should be expanded accidentally. `[TOC]` clicks and `#anchor`
/// jumps share the same path.
#[gpui::test]
fn anchor_and_toc_jump_auto_expand_collapsed_ancestor_chain_and_sync_shared_state(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("folds.md");
    std::fs::write(
        &doc_path,
        concat!(
            "# Chapter 1\n\n",
            "## Sibling Collapsed\n\n",
            "### Sibling Leaf\n\n",
            "## Ancestor Section\n\n",
            "### Deep Target\n\n",
            "Target body\n",
        ),
    )
    .expect("write folds.md");

    let captured = Arc::new(Mutex::new(Vec::new()));
    let (workbench, vcx) = build_workbench_capturing_events(captured, cx);
    let view = open_markdown_view(&workbench, doc_path, vcx);
    let tab_state_id = vcx.read(|cx| {
        workbench
            .read(cx)
            .focused_item()
            .expect("focused item")
            .item_id()
            .as_uuid()
    });

    let (chapter_key, sibling_key, ancestor_key, target_id) = vcx.read(|cx| {
        let blocks = view.read(cx).tree().visible_blocks();
        let chapter_key = blocks[0]
            .entity
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("chapter fold key")
            .to_string();
        let sibling_key = blocks[1]
            .entity
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("sibling fold key")
            .to_string();
        let ancestor_key = blocks[3]
            .entity
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("ancestor fold key")
            .to_string();
        let target_id = blocks[4].entity.entity_id();
        (chapter_key, sibling_key, ancestor_key, target_id)
    });

    // First, fold together Chapter 1, Sibling Collapsed, and Ancestor Section.
    vcx.update(|_window, cx| {
        view.update(cx, |this, cx| {
            assert!(this.toggle_rendered_collapse(&chapter_key, true, cx));
            assert!(this.toggle_rendered_collapse(&sibling_key, true, cx));
            assert!(this.toggle_rendered_collapse(&ancestor_key, true, cx));
        });
    });

    // Use #anchor to navigate to the Deep Target.
    vcx.update(|window, cx| {
        view.update(cx, |this, cx| {
            assert_eq!(
                this.dispatch_document_command(
                    build_jump_heading_anchor_command("deep-target"),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });

    vcx.read(|cx| {
        let blocks = view.read(cx).tree().visible_blocks();
        assert!(
            !blocks[0].entity.read(cx).presentation_collapsed,
            "collapsed H1 ancestor must be expanded"
        );
        assert!(
            blocks[1].entity.read(cx).presentation_collapsed,
            "unrelated collapsed sibling H2 must stay collapsed"
        );
        assert!(
            !blocks[3].entity.read(cx).presentation_collapsed,
            "collapsed H2 ancestor must be expanded"
        );
        assert_eq!(view.read(cx).active_block_id(), Some(target_id));
        assert!(!view.read(cx).back_history().is_empty());

        // Verified that SharedMarkdownViewState has been successfully updated.
        let shared = cx.global::<SharedMarkdownViewState>();
        let state = shared
            .state_for_tab(tab_state_id)
            .expect("shared view state for tab");
        assert_eq!(state.collapsed_headings.get(&chapter_key), Some(&false));
        assert_eq!(state.collapsed_headings.get(&sibling_key), Some(&true));
        assert_eq!(state.collapsed_headings.get(&ancestor_key), Some(&false));
    });

    // Fold the ancestor again, and then verify `[TOC]`. Click (BlockEvent::RequestJumpToTocHeading) to proceed with the same unfold and jump end-to-end process.
    vcx.update(|_window, cx| {
        view.update(cx, |this, cx| {
            assert!(this.toggle_rendered_collapse(&chapter_key, true, cx));
            assert!(this.toggle_rendered_collapse(&ancestor_key, true, cx));
        });
        let first_block = view.read(cx).tree().visible_blocks()[0].entity.clone();
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestJumpToTocHeading { target: target_id });
        });
    });
    vcx.run_until_parked();

    vcx.read(|cx| {
        let blocks = view.read(cx).tree().visible_blocks();
        assert!(!blocks[0].entity.read(cx).presentation_collapsed);
        assert!(blocks[1].entity.read(cx).presentation_collapsed);
        assert!(!blocks[3].entity.read(cx).presentation_collapsed);
        assert_eq!(view.read(cx).active_block_id(), Some(target_id));
    });
}

/// Under the long document, the jumps between `#anchor` and `[TOC]` must ensure that the rendering column scrolls smoothly in both Live and Preview modes. Additionally, the focusing of the target heading should be synchronized in the Live mode.
#[gpui::test]
fn long_document_anchor_and_toc_jump_scroll_in_live_and_preview_modes(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("long.md");
    let mut content = String::from("# Top Heading\n\n");
    for idx in 1..=65 {
        content.push_str(&format!(
            "Paragraph {idx}: filler line to exceed viewport height for scroll verification.\n\n"
        ));
    }
    content.push_str("## Bottom Target\n\nFinal section body.\n");
    std::fs::write(&doc_path, content).expect("write long.md");

    let captured = Arc::new(Mutex::new(Vec::new()));
    let (workbench, vcx) = build_workbench_capturing_events(captured, cx);
    let view = open_markdown_view(&workbench, doc_path, vcx);

    vcx.refresh().expect("refresh window");
    vcx.run_until_parked();

    let target_entity = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| {
                matches!(visible.entity.read(cx).kind(), BlockKind::Heading { .. })
                    && visible.entity.read(cx).record.title.visible_text() == "Bottom Target"
            })
            .expect("bottom target heading")
            .entity
            .clone()
    });
    let target_id = target_entity.entity_id();

    // 1. In the live mode, it jumps to the #anchor: it records the previous history, actual scrolling, and focuses on the target heading.
    vcx.update(|window, cx| {
        view.update(cx, |this, cx| {
            assert_eq!(this.view_mode(), MarkdownViewMode::Live);
            this.rendered_scroll_handle()
                .set_offset(point(px(0.0), px(0.0)));
            let _ = this.dispatch_document_command(
                build_jump_heading_anchor_command("bottom-target"),
                window,
                cx,
            );
        });
    });
    vcx.refresh().expect("refresh window");
    vcx.run_until_parked();
    vcx.refresh().expect("refresh window");

    vcx.update(|window, cx| {
        let offset_y = f32::from(view.read(cx).rendered_scroll_handle().offset().y);
        assert!(
            offset_y < -50.0,
            "Live mode anchor jump must scroll rendered viewport, got offset_y={offset_y}"
        );
        assert!(
            target_entity.read(cx).focus_handle.is_focused(window),
            "Live mode anchor jump must focus target heading block"
        );
        assert!(!view.read(cx).back_history().is_empty());
    });

    // 2. Preview in read-only mode can be accessed by clicking `[TOC]`: After returning to the top, it will redirect to the desired location. Real scrolling is required (not dependent on block focusing).
    vcx.update(|_window, cx| {
        view.update(cx, |this, cx| {
            this.set_view_mode(MarkdownViewMode::Preview, cx);
            this.rendered_scroll_handle()
                .set_offset(point(px(0.0), px(0.0)));
        });
    });
    vcx.refresh().expect("refresh window");
    vcx.run_until_parked();

    let history_before = vcx.read(|cx| view.read(cx).back_history().len());
    vcx.update(|_window, cx| {
        let first_block = view.read(cx).tree().visible_blocks()[0].entity.clone();
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestJumpToTocHeading { target: target_id });
        });
    });
    vcx.refresh().expect("refresh window");
    vcx.run_until_parked();
    vcx.refresh().expect("refresh window");

    vcx.read(|cx| {
        let offset_y = f32::from(view.read(cx).rendered_scroll_handle().offset().y);
        assert!(
            offset_y < -50.0,
            "Preview mode [TOC] jump must scroll rendered viewport, got offset_y={offset_y}"
        );
        assert_eq!(view.read(cx).active_block_id(), Some(target_id));
        assert!(view.read(cx).back_history().len() > history_before);
    });

    // 3. In Source mode, the caret can be moved to the target heading by using #anchor. The source caret will be synchronized to the line where the target heading is located.
    vcx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.set_view_mode(MarkdownViewMode::Source, cx);
            this.jump_to_source_line(0, None, cx);
            let _ = this.dispatch_document_command(
                build_jump_heading_anchor_command("bottom-target"),
                window,
                cx,
            );
        });
    });
    vcx.read(|cx| {
        let (line, _col) = view.read(cx).cursor_line_and_column();
        assert!(
            line > 100,
            "Source mode anchor jump must advance cursor line to Bottom Target, got line={line}"
        );
    });
}

/// Relative paths: `%20`/Chinese decoding and literal `%` fallback, self-referential `#anchor` local jumps, missing target warnings, and cross-doc `RequestOpenLocalLink`.
#[gpui::test]
fn relative_link_decoding_self_anchor_missing_warning_and_cross_doc_event(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let sub_dir = dir.path().join("sub dir");
    std::fs::create_dir_all(&sub_dir).expect("create sub dir");

    let index_md = dir.path().join("index.md");
    let zh_doc = sub_dir.join("文档 指南.md");
    let literal_percent = dir.path().join("literal%20name.md");

    std::fs::write(
        &index_md,
        "# Index\n\n## Repeat\n\nFirst\n\n## Repeat\n\nSecond\n",
    )
    .expect("write index.md");
    std::fs::write(&zh_doc, "# 指南\n\n## 详细 说明\n\n内容\n").expect("write zh_doc");
    std::fs::write(&literal_percent, "# Literal\n").expect("write literal%20name.md");

    let captured = Arc::new(Mutex::new(Vec::new()));
    let (workbench, vcx) = build_workbench_capturing_events(Arc::clone(&captured), cx);
    let view = open_markdown_view(&workbench, index_md.clone(), vcx);

    let repeat_second = vcx.read(|cx| heading_entity_ids(&view, cx)[2].0);
    let first_block = vcx.read(|cx| view.read(cx).tree().visible_blocks()[0].entity.clone());

    // 1. A relative link pointing to the current document itself `./index.md#repeat-1`: Jump to the anchor point in place, without issuing a RequestOpenLocalLink.
    captured.lock().expect("lock").clear();
    vcx.update(|_window, cx| {
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestOpenLink {
                prompt_target: "./index.md#repeat-1".to_owned(),
                open_target: "./index.md#repeat-1".to_owned(),
            });
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(repeat_second)
    );
    assert!(
        !captured
            .lock()
            .expect("lock")
            .iter()
            .any(|ev| matches!(ev, PaneItemEvent::RequestOpenLocalLink { .. })),
        "self-document link with anchor must stay local without RequestOpenLocalLink"
    );

    // 2. No such target file exists: A localization warning message will be generated, but no RequestOpenLocalLink operation will be performed.
    captured.lock().expect("lock").clear();
    vcx.update(|_window, cx| {
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestOpenLink {
                prompt_target: "./missing%20doc.md".to_owned(),
                open_target: "./missing%20doc.md".to_owned(),
            });
        });
    });
    vcx.refresh().expect("refresh window");
    vcx.run_until_parked();
    let events = captured.lock().expect("lock");
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            PaneItemEvent::Notice {
                level: NoticeLevel::Warning,
                ..
            }
        )),
        "missing local target must emit Warning notice"
    );
    assert!(
        !events
            .iter()
            .any(|ev| matches!(ev, PaneItemEvent::RequestOpenLocalLink { .. }))
    );
    drop(events);

    // 3. Cross-document relative links containing `%20` and Chinese paths as well as Chinese anchors, which decode to the actual file and send a RequestOpenLocalLink along with the anchor.
    captured.lock().expect("lock").clear();
    let encoded_link = "./sub%20dir/%E6%96%87%E6%A1%A3%20%E6%8C%87%E5%8D%97.md#%E8%AF%A6%E7%BB%86-%E8%AF%B4%E6%98%8E";
    vcx.update(|_window, cx| {
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestOpenLink {
                prompt_target: encoded_link.to_owned(),
                open_target: encoded_link.to_owned(),
            });
        });
    });
    vcx.run_until_parked();
    let expected_zh = dunce::canonicalize(&zh_doc).unwrap_or(zh_doc.clone());
    let local_link_event = captured
        .lock()
        .expect("lock")
        .iter()
        .find_map(|ev| match ev {
            PaneItemEvent::RequestOpenLocalLink { path, anchor, .. } => {
                Some((path.clone(), anchor.clone()))
            }
            _ => None,
        });
    assert_eq!(
        local_link_event,
        Some((
            expected_zh,
            Some("%E8%AF%A6%E7%BB%86-%E8%AF%B4%E6%98%8E".to_owned())
        ))
    );

    // 4. The file with the name `literal%20name.md` on the disk: When the decoding path does not exist, the original literal path is automatically used instead!
    captured.lock().expect("lock").clear();
    vcx.update(|_window, cx| {
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestOpenLink {
                prompt_target: "./literal%20name.md".to_owned(),
                open_target: "./literal%20name.md".to_owned(),
            });
        });
    });
    vcx.run_until_parked();
    let expected_literal = dunce::canonicalize(&literal_percent).unwrap_or(literal_percent);
    let literal_event = captured
        .lock()
        .expect("lock")
        .iter()
        .find_map(|ev| match ev {
            PaneItemEvent::RequestOpenLocalLink { path, anchor, .. } => {
                Some((path.clone(), anchor.clone()))
            }
            _ => None,
        });
    assert_eq!(literal_event, Some((expected_literal, None)));
}

/// After the completion-generated escaped link is parsed and redirected to the corresponding route
/// within the inline code, targets such as Chinese characters, parentheses, spaces, `#`, `%`, and
/// the literal `%23` are all resolved back to their original files. This prevents any single
/// encoding or decoding from causing errors, such as `#` being misinterpreted as an anchor point or
/// `%23` colliding with other names.
#[gpui::test]
fn wiki_completed_special_path_links_open_original_files(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_md = root.join("index.md");
    std::fs::write(&index_md, "# Index\n\nBody\n").expect("write index.md");
    let target_names = [
        "中文 指南.md",
        "notes (draft).md",
        "a#b.md",
        "100%.md",
        "a%23b.md",
    ];
    for name in target_names {
        std::fs::write(root.join(name), "# Target\n").expect("write target file");
    }

    let captured = Arc::new(Mutex::new(Vec::new()));
    let (workbench, vcx) = build_workbench_capturing_events(Arc::clone(&captured), cx);
    let view = open_markdown_view(&workbench, index_md.clone(), vcx);
    let first_block = vcx.read(|cx| view.read(cx).tree().visible_blocks()[0].entity.clone());

    for name in target_names {
        let target = root.join(name);
        let title = target
            .file_stem()
            .expect("target stem")
            .to_string_lossy()
            .to_string();
        let candidate = WorkspaceLinkCandidate {
            title,
            path: target.clone(),
            relative_workspace_path: name.to_owned(),
            disambiguate: false,
        };
        let markdown = format_completed_markdown_link(&index_md, &candidate).expect("wiki link");
        let cache = InlineTextTree::from_markdown(&markdown).render_cache();
        let hit = cache
            .spans()
            .iter()
            .find_map(|span| span.link.as_ref())
            .expect("parsed wiki link hit");

        captured.lock().expect("lock captured events").clear();
        vcx.update(|_window, cx| {
            first_block.update(cx, |_blk, cx| {
                cx.emit(BlockEvent::RequestOpenLink {
                    prompt_target: hit.prompt_target.clone(),
                    open_target: hit.open_target.clone(),
                });
            });
        });
        vcx.run_until_parked();

        let expected = dunce::canonicalize(&target).unwrap_or(target.clone());
        let opened = captured
            .lock()
            .expect("lock captured events")
            .iter()
            .find_map(|event| match event {
                PaneItemEvent::RequestOpenLocalLink { path, anchor, .. } => {
                    Some((path.clone(), anchor.clone()))
                }
                _ => None,
            });
        assert_eq!(
            opened,
            Some((expected, None)),
            "markdown={markdown}, open_target={}",
            hit.open_target
        );
    }
}

/// After the inline parser reverses the `a\\(1).md` to `open_target` which contains only a single
/// backslash, the navigation entry must not be reversed again. When both the old path target and
/// the candidate file with the secondary reversal exist, the original path specified by the parser
/// will still be used.
#[gpui::test]
fn normalized_open_target_with_backslash_opens_parser_target_when_both_files_exist(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_md = root.join("index.md");
    std::fs::write(&index_md, "# Index\n\nBody\n").expect("write index.md");

    let expected_target = if cfg!(windows) {
        root.join("a").join("(1).md")
    } else {
        root.join("a\\(1).md")
    };
    std::fs::create_dir_all(expected_target.parent().expect("target parent"))
        .expect("create target parent");
    std::fs::write(&expected_target, "# Parser target\n").expect("write parser target");
    let decoy_target = root.join("a(1).md");
    std::fs::write(&decoy_target, "# Double-unescaped decoy\n").expect("write decoy target");

    let cache = InlineTextTree::from_markdown(r"[x](a\\(1).md)").render_cache();
    let hit = cache
        .spans()
        .iter()
        .find_map(|span| span.link.as_ref())
        .expect("parsed inline link hit");
    assert_eq!(hit.open_target, r"a\(1).md");

    let captured = Arc::new(Mutex::new(Vec::new()));
    let (workbench, vcx) = build_workbench_capturing_events(Arc::clone(&captured), cx);
    let view = open_markdown_view(&workbench, index_md, vcx);
    let first_block = vcx.read(|cx| view.read(cx).tree().visible_blocks()[0].entity.clone());
    vcx.update(|_window, cx| {
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestOpenLink {
                prompt_target: hit.prompt_target.clone(),
                open_target: hit.open_target.clone(),
            });
        });
    });
    vcx.run_until_parked();

    let expected = dunce::canonicalize(&expected_target).unwrap_or(expected_target);
    let decoy = dunce::canonicalize(&decoy_target).unwrap_or(decoy_target);
    let opened = captured
        .lock()
        .expect("lock captured events")
        .iter()
        .find_map(|event| match event {
            PaneItemEvent::RequestOpenLocalLink { path, anchor, .. } => {
                Some((path.clone(), anchor.clone()))
            }
            _ => None,
        });
    assert_eq!(opened, Some((expected, None)));
    assert_ne!(opened, Some((decoy, None)));
}
