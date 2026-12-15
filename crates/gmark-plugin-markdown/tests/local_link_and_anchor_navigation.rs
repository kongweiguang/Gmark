// @author kongweiguang

//! 本地相对链接路由与统一标题锚点导航端到端回归测试。
//!
//! 覆盖：
//! - `gmark_markdown::slugify` + `percent_decode_link_component` + 同名标题消歧（`base` / `base-1` / `base-2`）；
//! - 折叠祖先标题链自动展开并同步 `SharedMarkdownViewState`（不误展无关兄弟章节）；
//! - `[TOC]` 点击与 `#anchor` 跳转在 Live / Preview 长文档中真实滚动、记录导航历史并同步 Source/Split；
//! - 相对路径 `%20`/中文解码与字面 `%` 回退、同文档自指 `#anchor` 本地跳转、缺失目标本地化告警、
//!   跨文档发出 `PaneItemEvent::RequestOpenLocalLink`；
//! - `custom_commands.rs` 消费 `build_jump_heading_anchor_command`，缺失锚点发温和警告并保留已打开文档。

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

/// 同名标题计数消歧（`base` / `base-1` / `base-2`）、百分号解码中文锚点、保留下划线与拒绝纯标点伪命中。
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

    // 纯标点锚点 `!!!` 绝不能通过 slugify 兜底 `"section"` 误命中 `# Section`，而应发温和缺失警告并保留原活跃块。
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

/// 跳转到折叠祖先标题链下的目标标题时，必须自动展开祖先链并同步 `SharedMarkdownViewState`，且不误展无关兄弟分支；
/// `[TOC]` 点击与 `#anchor` 跳转共用同一路径。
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

    // 先将 Chapter 1、Sibling Collapsed、Ancestor Section 全部折叠。
    vcx.update(|_window, cx| {
        view.update(cx, |this, cx| {
            assert!(this.toggle_rendered_collapse(&chapter_key, true, cx));
            assert!(this.toggle_rendered_collapse(&sibling_key, true, cx));
            assert!(this.toggle_rendered_collapse(&ancestor_key, true, cx));
        });
    });

    // 通过 #anchor 跳转至 Deep Target。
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

        // 核验 SharedMarkdownViewState 已同步更新。
        let shared = cx.global::<SharedMarkdownViewState>();
        let state = shared
            .state_for_tab(tab_state_id)
            .expect("shared view state for tab");
        assert_eq!(state.collapsed_headings.get(&chapter_key), Some(&false));
        assert_eq!(state.collapsed_headings.get(&sibling_key), Some(&true));
        assert_eq!(state.collapsed_headings.get(&ancestor_key), Some(&false));
    });

    // 重新折叠祖先，再验证 `[TOC]` 点击（BlockEvent::RequestJumpToTocHeading）走同一展开与跳转闭环。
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

/// 长文档下 `#anchor` 与 `[TOC]` 跳转必须在 Live 与 Preview 模式均驱动渲染列真实滚动，且 Live 模式下同步聚焦目标标题。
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

    // 1. Live 模式通过 #anchor 跳转：记录后退历史、真实滚动且聚焦目标标题。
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

    // 2. Preview 只读模式通过 `[TOC]` 点击跳转：回到顶部后跳转，必须真实滚动（不依赖块聚焦）。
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

    // 3. Source 模式通过 #anchor 跳转：源码光标行同步至目标标题所在行。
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

/// 相对路径 `%20`/中文解码与字面 `%` 回退、自指 `#anchor` 本地跳转、缺失目标警告与跨文档 `RequestOpenLocalLink`。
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

    // 1. 指向当前文档自身的相对链接 `./index.md#repeat-1`：原地跳锚点，不发出 RequestOpenLocalLink。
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

    // 2. 不存在的目标文件：发出本地化 Warning 通知，不发 RequestOpenLocalLink。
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

    // 3. 含 `%20` 与百分号编码中文路径及中文锚点的跨文档相对链接：解码命中真实文件并携带锚点发出 RequestOpenLocalLink。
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

    // 4. 磁盘上字面名为 `literal%20name.md` 的文件：解码路径不存在时自动回退原始字面路径命中！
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

/// Wiki 补全生成的转义链接经真实行内解析与链接打开路由后，中文、括号、空格、`#`、`%` 与
/// 字面 `%23` 目标都解析回原文件；覆盖单次编码与单次解码，避免 `#` 被误拆为锚点或 `%23` 撞名。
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

/// 行内解析器把 `a\\(1).md` 反转义为仅含单个反斜杠的 `open_target` 后，导航入口不得再次反转义；
/// 当旧路径目标与二次反转义候选文件同时存在时，仍打开解析器给定的原路径。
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
