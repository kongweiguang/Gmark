// @author kongweiguang

//! 标准 Markdown 链接补全的视图接线回归：覆盖文件/图片/相对目录/标题、真实跳转、
//! 修订与索引代次复核、IME 组合期抑制和过期请求不改写正文；同时保留 Wiki 行为由旧测试覆盖。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::link_completion::StandardLinkCandidateKind;
use gmark_plugin_markdown::{
    Block, BlockEvent, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_plugin_sdk::PaneItemEventSink;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::overlay::TransientOverlayState;
use gmark_workbench::{DocumentOpenRequest, PluginFactoryRegistry, Workbench};
use gpui::{App, CompositionEnd, Entity, EntityInputHandler, TestAppContext, VisualTestContext};
use tempfile::TempDir;

type FileSnapshot = Arc<Mutex<Vec<PathBuf>>>;

/// 初始化视图/工作台测试所需的全局主题、语言与设置。
fn init_globals(cx: &mut App) {
    gmark_ui::actions::install_keybindings(cx, &Default::default());
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

/// 构建带共享文件快照 provider 的 Markdown 工作台测试窗口。
fn build_workbench(
    root: PathBuf,
    snapshot: FileSnapshot,
    cx: &mut TestAppContext,
) -> (Entity<Workbench>, &mut VisualTestContext) {
    cx.update(init_globals);
    cx.add_window_view(|_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let provider_root = root.clone();
        let options = MarkdownOpenOptions {
            event_sink: Some(event_sink),
            workspace_markdown_provider: Some(Arc::new(move || {
                let files = snapshot.lock().ok()?.clone();
                Some((provider_root.clone(), files))
            })),
            ..MarkdownOpenOptions::default()
        };
        let mut registry = PluginFactoryRegistry::new();
        registry
            .register(MarkdownPluginFactory::new(options).into_arc())
            .expect("register markdown plugin factory");
        Workbench::with_factories(Arc::new(registry), cx)
    })
}

/// 在测试工作台打开指定 Markdown 文档并返回其视图实体。
fn open_view(
    workbench: &Entity<Workbench>,
    path: PathBuf,
    vcx: &mut VisualTestContext,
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
            .expect("open markdown document");
            wb.focused_item()
                .expect("focused item")
                .view()
                .downcast::<MarkdownView>()
                .expect("downcast MarkdownView")
        })
    })
}

/// 写入隔离临时目录夹具并返回绝对路径。
fn write_fixture(root: &std::path::Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create fixture parent");
    }
    std::fs::write(&path, content).expect("write fixture");
    path
}

/// 聚焦输入块并强制绘制窗口，使真实键盘分派树包含块与 MarkdownView 根监听器。
fn focus_block_and_render(block: &Entity<Block>, vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| {
        window.activate_window();
        let handle = block.read(cx).focus_handle.clone();
        handle.focus(window, cx);
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
}

/// 强制重绘以刷新待投递的 OverlayStack 请求。
fn flush_render(vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
}

/// 将块光标移动到当前可见文本末尾，模拟标准链接目标输入完成态。
fn set_caret_end(block: &Entity<Block>, vcx: &mut VisualTestContext) {
    vcx.update(|_window, cx| {
        block.update(cx, |blk, _cx| {
            let end = blk.display_text().len();
            blk.selected_range = end..end;
        });
    });
}

/// 聚焦并绘制目标块后触发一次链接补全刷新，匹配真实输入路径并避免未聚焦重绘清理会话。
fn refresh(view: &Entity<MarkdownView>, block: &Entity<Block>, vcx: &mut VisualTestContext) {
    focus_block_and_render(block, vcx);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.refresh_workspace_link_completion(block, cx);
        });
    });
}

/// 返回当前文档第一个可见块实体，作为触发补全的输入块。
fn first_block(view: &Entity<MarkdownView>, vcx: &mut VisualTestContext) -> Entity<Block> {
    vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .first()
            .expect("first block")
            .entity
            .clone()
    })
}

/// 通过视图公开接受入口确认补全候选。
fn accept(view: &Entity<MarkdownView>, index: usize, vcx: &mut VisualTestContext) -> bool {
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.accept_workspace_link_completion(index, cx)
        })
    })
}

/// 读取视图所属共享文档的当前规范源码文本。
fn document_text(view: &Entity<MarkdownView>, vcx: &mut VisualTestContext) -> String {
    vcx.read(|cx| view.read(cx).document().text())
}

/// 文件补全接受后写入最小 Markdown 目标；过期修订、索引代次和选区均拒绝改写。
#[gpui::test]
fn standard_file_completion_accepts_and_rejects_stale_revision_generation_selection(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let notes_path = write_fixture(&root, "notes.txt", "notes\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![
        index_path.clone(),
        guide_path.clone(),
        notes_path.clone(),
    ]));
    let (workbench, vcx) = build_workbench(root.clone(), Arc::clone(&snapshot), cx);
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    refresh(&view, &block, vcx);

    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("standard completion state");
    let session = state.standard.as_ref().expect("standard session");
    let candidate_index = session
        .candidates
        .iter()
        .position(|candidate| candidate.insert_text == "./guide.md")
        .expect("guide candidate");
    assert!(accept(&view, candidate_index, vcx));
    vcx.run_until_parked();
    let source = document_text(&view, vcx);
    assert!(source.contains("[链接](./guide.md)"), "source={source}");
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));

    // 过期修订：直接推进共享文档 revision 后不得写入旧候选。
    let stale_path = write_fixture(&root, "stale.md", "[链接](gu\n");
    let stale_view = open_view(&workbench, stale_path.clone(), vcx);
    let stale_block = first_block(&stale_view, vcx);
    set_caret_end(&stale_block, vcx);
    refresh(&stale_view, &stale_block, vcx);
    let state = vcx
        .read(|cx| stale_view.read(cx).link_completion().cloned())
        .expect("stale completion state");
    let candidate_index = state
        .standard
        .as_ref()
        .expect("stale session")
        .candidates
        .iter()
        .position(|candidate| candidate.insert_text == "./guide.md")
        .expect("stale guide candidate");
    let bumped = vcx.update(|_window, cx| {
        stale_view
            .read(cx)
            .document()
            .replace_range(0..0, Arc::<str>::from("x"))
            .is_ok()
    });
    assert!(bumped);
    assert!(!accept(&stale_view, candidate_index, vcx));
    assert!(vcx.read(|cx| stale_view.read(cx).link_completion().is_none()));
    let source = document_text(&stale_view, vcx);
    assert!(source.contains("[链接](gu"), "source={source}");

    // 索引代次：工作区快照变化后旧候选失效。
    let generation_path = write_fixture(&root, "generation.md", "[链接](gu\n");
    let generation_view = open_view(&workbench, generation_path, vcx);
    let generation_block = first_block(&generation_view, vcx);
    set_caret_end(&generation_block, vcx);
    refresh(&generation_view, &generation_block, vcx);
    let state = vcx
        .read(|cx| generation_view.read(cx).link_completion().cloned())
        .expect("generation completion state");
    let candidate_index = state
        .standard
        .as_ref()
        .expect("generation session")
        .candidates
        .iter()
        .position(|candidate| candidate.insert_text == "./guide.md")
        .expect("generation guide candidate");
    snapshot
        .lock()
        .expect("lock snapshot")
        .push(root.join("unindexed-new.md"));
    assert!(!accept(&generation_view, candidate_index, vcx));
    assert!(vcx.read(|cx| generation_view.read(cx).link_completion().is_none()));
    assert!(document_text(&generation_view, vcx).contains("[链接](gu"));

    // 选区变化：滑块/跨块选区出现后拒绝写入。
    let selection_path = write_fixture(&root, "selection.md", "[链接](gu\n");
    let selection_view = open_view(&workbench, selection_path, vcx);
    let selection_block = first_block(&selection_view, vcx);
    set_caret_end(&selection_block, vcx);
    refresh(&selection_view, &selection_block, vcx);
    let state = vcx
        .read(|cx| selection_view.read(cx).link_completion().cloned())
        .expect("selection completion state");
    let candidate_index = state
        .standard
        .as_ref()
        .expect("selection session")
        .candidates
        .iter()
        .position(|candidate| candidate.insert_text == "./guide.md")
        .expect("selection guide candidate");
    vcx.update(|_window, cx| {
        selection_block.update(cx, |blk, _cx| {
            blk.selected_range = 0..1;
        });
    });
    assert!(!accept(&selection_view, candidate_index, vcx));
    assert!(document_text(&selection_view, vcx).contains("[链接](gu"));
}

/// 当前标题重复锚点补全后可以通过真实 `#` 跳转定位到第二个同名标题。
#[gpui::test]
fn standard_current_heading_completion_roundtrips_to_real_anchor_jump(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(
        &root,
        "index.md",
        "[章节](#repeat-1\n\n# Current\n\n## Repeat\n\nFirst\n\n## Repeat\n\nSecond\n",
    );
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![index_path.clone()]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    refresh(&view, &block, vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("heading completion state");
    let session = state.standard.as_ref().expect("heading session");
    let candidate_index = session
        .candidates
        .iter()
        .position(|candidate| candidate.anchor.as_deref() == Some("repeat-1"))
        .expect("repeat-1 candidate");
    let target_id = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .filter(|visible| {
                let blk = visible.entity.read(cx);
                matches!(blk.kind(), gmark_plugin_markdown::BlockKind::Heading { .. })
                    && blk.record.title.visible_text() == "Repeat"
            })
            .nth(1)
            .expect("second Repeat heading")
            .entity
            .entity_id()
    });
    assert!(accept(&view, candidate_index, vcx));
    vcx.run_until_parked();
    let source = document_text(&view, vcx);
    assert!(source.contains("[章节](#repeat-1)"), "source={source}");

    vcx.update(|_window, cx| {
        block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestOpenLink {
                prompt_target: "#repeat-1".to_owned(),
                open_target: "#repeat-1".to_owned(),
            });
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(target_id)
    );
}

/// 明确目标文档标题按需有界读取并在确认时替换 `#` 后锚点，保留目标路径原文。
#[gpui::test]
fn standard_target_heading_completion_reads_bounded_headings_and_accepts_anchor(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[章节](docs/target.md#\n\n# Current\n");
    let target_path = write_fixture(
        &root,
        "docs/target.md",
        "# Overview\n\n## Repeat\n\n## Repeat\n",
    );
    let snapshot: FileSnapshot =
        Arc::new(Mutex::new(vec![index_path.clone(), target_path.clone()]));
    let (workbench, vcx) = build_workbench(root.clone(), snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    refresh(&view, &block, vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("target heading state");
    let session = state.standard.as_ref().expect("target heading session");
    assert_eq!(
        session.target_document.as_deref(),
        Some(target_path.as_path())
    );
    let candidate_index = session
        .candidates
        .iter()
        .position(|candidate| candidate.anchor.as_deref() == Some("repeat-1"))
        .expect("target repeat-1 candidate");
    assert!(accept(&view, candidate_index, vcx));
    vcx.run_until_parked();
    let source = document_text(&view, vcx);
    assert!(
        source.contains("[章节](docs/target.md#repeat-1)"),
        "source={source}"
    );

    // 目标标题文件在确认前发生变化时旧锚点拒绝写入。
    let second_path = write_fixture(&root, "second.md", "[章节](docs/target.md#repeat-1\n");
    let second_view = open_view(&workbench, second_path, vcx);
    let second_block = first_block(&second_view, vcx);
    set_caret_end(&second_block, vcx);
    refresh(&second_view, &second_block, vcx);
    let state = vcx
        .read(|cx| second_view.read(cx).link_completion().cloned())
        .expect("second target heading state");
    let candidate_index = state
        .standard
        .as_ref()
        .expect("second target session")
        .candidates
        .iter()
        .position(|candidate| candidate.anchor.as_deref() == Some("repeat-1"))
        .expect("second repeat-1 candidate");
    std::fs::write(&target_path, "# Overview\n\n## Other\n").expect("rewrite target");
    assert!(!accept(&second_view, candidate_index, vcx));
    assert!(document_text(&second_view, vcx).contains("[章节](docs/target.md#repeat-1"));
}

/// 图片与相对目录候选遵守类型过滤，并在接受后写入可解析的转义目标。
#[gpui::test]
fn standard_image_and_relative_directory_completion_escape_targets(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "![图](\n\n[文件](./\n\n# Current\n");
    let _image_path = write_fixture(&root, "assets/space name.png", "png");
    let _guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let _nested_path = write_fixture(&root, "sub/guide.md", "# Nested\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![
        index_path.clone(),
        root.join("assets/space name.png"),
        root.join("guide.md"),
        root.join("sub/guide.md"),
    ]));
    let (workbench, vcx) = build_workbench(root.clone(), snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let blocks = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect::<Vec<_>>()
    });
    let image_block = blocks[0].clone();
    set_caret_end(&image_block, vcx);
    refresh(&view, &image_block, vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("image completion state");
    let image_index = state
        .standard
        .as_ref()
        .expect("image session")
        .candidates
        .iter()
        .position(|candidate| {
            candidate.kind == StandardLinkCandidateKind::Image
                && candidate.insert_text == "./assets/space%20name.png"
        })
        .expect("escaped image candidate");
    assert!(accept(&view, image_index, vcx));
    vcx.run_until_parked();
    let source = document_text(&view, vcx);
    assert!(
        source.contains("![图](./assets/space%20name.png)"),
        "source={source}"
    );

    let relative_block = blocks[1].clone();
    set_caret_end(&relative_block, vcx);
    refresh(&view, &relative_block, vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("relative completion state");
    let session = state.standard.as_ref().expect("relative session");
    assert!(
        session
            .candidates
            .iter()
            .any(|candidate| candidate.insert_text == "./guide.md")
    );
    assert!(
        session
            .candidates
            .iter()
            .all(|candidate| !candidate.insert_text.contains("sub/"))
    );
    let relative_index = session
        .candidates
        .iter()
        .position(|candidate| candidate.insert_text == "./guide.md")
        .expect("relative guide candidate");
    assert!(accept(&view, relative_index, vcx));
    vcx.run_until_parked();
    let source = document_text(&view, vcx);
    assert!(source.contains("[文件](./guide.md)"), "source={source}");
}

/// 真实键盘方向键循环选择候选、OverlayStack 显示选中标记，Tab 确认且不触发缩进。
#[gpui::test]
fn standard_completion_keyboard_navigation_and_tab_use_real_key_dispatch(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let notes_path = write_fixture(&root, "notes.txt", "notes\n");
    let snapshot: FileSnapshot =
        Arc::new(Mutex::new(vec![index_path.clone(), guide_path, notes_path]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    focus_block_and_render(&block, vcx);
    refresh(&view, &block, vcx);
    flush_render(vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("completion state");
    assert!(state.candidates.len() >= 2);
    let second_destination = state
        .standard
        .as_ref()
        .expect("standard session")
        .candidates[1]
        .insert_text
        .clone();

    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    flush_render(vcx);
    assert_eq!(
        vcx.read(|cx| view.read(cx).link_completion().map(|s| s.selected)),
        Some(1)
    );
    vcx.read(|cx| {
        let transient = workbench.read(cx).overlays().transient();
        match transient {
            Some(TransientOverlayState::ContextMenu(menu)) => {
                assert!(menu.items.len() >= 2);
                assert!(gpui::SharedString::as_ref(&menu.items[1].label).starts_with("▸ "));
                assert!(!gpui::SharedString::as_ref(&menu.items[0].label).starts_with("▸ "));
            }
            other => panic!("expected completion context menu, got {other:?}"),
        }
    });

    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| view.read(cx).link_completion().map(|s| s.selected)),
        Some(0)
    );
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("tab");
    vcx.run_until_parked();
    flush_render(vcx);
    let source = document_text(&view, vcx);
    assert!(
        source.contains(&format!("[链接]({second_destination})")),
        "source={source}"
    );
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));
    assert!(vcx.read(|cx| workbench.read(cx).overlays().transient().is_none()));
}

/// 真实文本输入触发 `Changed` 后按 Enter 确认：补全会话必须绑定提交后的新 revision，
/// 标准链接与 Wiki 两条真实入口都不能因旧 revision 被拒绝。
#[gpui::test]
fn standard_and_wiki_completion_accept_after_real_typed_input(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](\n\n# Current\n");
    let wiki_path = write_fixture(&root, "wiki.md", "See [[g\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![
        index_path.clone(),
        wiki_path.clone(),
        guide_path,
    ]));
    let (workbench, vcx) = build_workbench(root, Arc::clone(&snapshot), cx);

    // 标准链接：通过 Block 的 EntityInputHandler 入口输入字符，再发送真实 Enter 键。
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    focus_block_and_render(&block, vcx);
    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.replace_text_in_range(None, "gu", window, cx);
        });
    });
    vcx.run_until_parked();
    flush_render(vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("typed standard completion state");
    assert_eq!(
        state.base_revision,
        vcx.read(|cx| view.read(cx).document().revision()),
        "typed completion must capture the post-commit revision"
    );
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    flush_render(vcx);
    let source = document_text(&view, vcx);
    assert!(
        source.starts_with("[链接](./guide.md)"),
        "typed standard completion was rejected: {source}"
    );
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));

    // Wiki：同样通过真实文本输入产生 Changed，再以真实 Enter 确认。
    let wiki_view = open_view(&workbench, wiki_path, vcx);
    let wiki_block = first_block(&wiki_view, vcx);
    set_caret_end(&wiki_block, vcx);
    focus_block_and_render(&wiki_block, vcx);
    vcx.update(|window, cx| {
        wiki_block.update(cx, |blk, cx| {
            blk.replace_text_in_range(None, "u", window, cx);
        });
    });
    vcx.run_until_parked();
    flush_render(vcx);
    let state = vcx
        .read(|cx| wiki_view.read(cx).link_completion().cloned())
        .expect("typed wiki completion state");
    assert!(
        state.standard.is_none(),
        "Wiki completion must keep legacy semantics"
    );
    assert_eq!(
        state.base_revision,
        vcx.read(|cx| wiki_view.read(cx).document().revision()),
        "typed Wiki completion must capture the post-commit revision"
    );
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    flush_render(vcx);
    let source = document_text(&wiki_view, vcx);
    assert!(
        source.starts_with("See [guide](guide.md)"),
        "typed Wiki completion was rejected: {source}"
    );
    assert!(vcx.read(|cx| wiki_view.read(cx).link_completion().is_none()));
}

/// 光标位于展开样式片段内时，标准与 Wiki 补全都必须先把 clean 范围映回显示坐标再替换。
#[gpui::test]
fn standard_and_wiki_completion_replace_clean_ranges_inside_expanded_style(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let standard_path = write_fixture(
        &root,
        "standard-expanded.md",
        "**See [x](gu**\n\n# Current\n",
    );
    let wiki_path = write_fixture(&root, "wiki-expanded.md", "**See [[gu**\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![
        standard_path.clone(),
        wiki_path.clone(),
        guide_path,
    ]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);

    let standard_view = open_view(&workbench, standard_path, vcx);
    let standard_block = first_block(&standard_view, vcx);
    focus_block_and_render(&standard_block, vcx);
    set_caret_end(&standard_block, vcx);
    refresh(&standard_view, &standard_block, vcx);
    let display = vcx.read(|cx| standard_block.read(cx).display_text().to_owned());
    assert!(
        display.starts_with("**") && display.ends_with("**"),
        "standard completion should run while bold markers are expanded: {display}"
    );
    let state = vcx
        .read(|cx| standard_view.read(cx).link_completion().cloned())
        .expect("expanded standard completion state");
    let candidate_index = state
        .standard
        .as_ref()
        .expect("expanded standard session")
        .candidates
        .iter()
        .position(|candidate| candidate.insert_text == "./guide.md")
        .expect("guide candidate inside expanded style");
    assert!(accept(&standard_view, candidate_index, vcx));
    vcx.run_until_parked();
    let source = document_text(&standard_view, vcx);
    assert_eq!(
        source.split("\n\n").next().unwrap_or(""),
        "**See **[**x**](./guide.md)",
        "expanded style standard completion corrupted source: {source}"
    );
    assert!(source.contains("# Current"));

    let wiki_view = open_view(&workbench, wiki_path, vcx);
    let wiki_block = first_block(&wiki_view, vcx);
    focus_block_and_render(&wiki_block, vcx);
    set_caret_end(&wiki_block, vcx);
    refresh(&wiki_view, &wiki_block, vcx);
    let wiki_display = vcx.read(|cx| wiki_block.read(cx).display_text().to_owned());
    assert!(
        wiki_display.starts_with("**") && wiki_display.ends_with("**"),
        "wiki completion should run while bold markers are expanded: {wiki_display}"
    );
    let wiki_state = vcx
        .read(|cx| wiki_view.read(cx).link_completion().cloned())
        .expect("expanded wiki completion state");
    assert!(wiki_state.standard.is_none(), "wiki keeps legacy model");
    let wiki_index = wiki_state
        .candidates
        .iter()
        .position(|candidate| candidate.title == "guide")
        .expect("wiki guide candidate inside expanded style");
    assert!(accept(&wiki_view, wiki_index, vcx));
    vcx.run_until_parked();
    let wiki_source = document_text(&wiki_view, vcx);
    assert_eq!(
        wiki_source.split("\n\n").next().unwrap_or(""),
        "**See **[**guide**](guide.md)",
        "expanded style wiki completion corrupted source: {wiki_source}"
    );
    assert!(wiki_source.contains("# Current"));
}

/// 真实 Enter 键确认候选而非插入换行；真实 Escape 取消并收起浮层且不改写正文。
#[gpui::test]
fn standard_completion_keyboard_enter_accepts_and_escape_cancels_without_mouse(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](gu\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![index_path.clone(), guide_path]));
    let (workbench, vcx) = build_workbench(root.clone(), Arc::clone(&snapshot), cx);
    let view = open_view(&workbench, index_path.clone(), vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    focus_block_and_render(&block, vcx);
    refresh(&view, &block, vcx);
    flush_render(vcx);

    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    flush_render(vcx);
    let source = document_text(&view, vcx);
    assert!(
        source.starts_with("[链接](./guide.md)\n\n# Current"),
        "source={source}"
    );
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));

    let cancel_path = write_fixture(&root, "cancel.md", "[链接](gu\n\n# Current\n");
    let cancel_view = open_view(&workbench, cancel_path, vcx);
    let cancel_block = first_block(&cancel_view, vcx);
    set_caret_end(&cancel_block, vcx);
    focus_block_and_render(&cancel_block, vcx);
    refresh(&cancel_view, &cancel_block, vcx);
    flush_render(vcx);
    assert!(vcx.read(|cx| cancel_view.read(cx).link_completion().is_some()));

    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    flush_render(vcx);
    assert!(vcx.read(|cx| cancel_view.read(cx).link_completion().is_none()));
    assert!(document_text(&cancel_view, vcx).starts_with("[链接](gu\n\n# Current"));
    assert!(vcx.read(|cx| workbench.read(cx).overlays().transient().is_none()));
}

/// 焦点切换、模式切换或外部浮层消失后的重绘会清理过期补全且不改写正文。
#[gpui::test]
fn standard_completion_focus_and_mode_switch_cancel_stale_session(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(
        &root,
        "index.md",
        "[链接](gu\n\nSecond block\n\n# Current\n",
    );
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![index_path.clone(), guide_path]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let blocks = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect::<Vec<_>>()
    });
    let trigger_block = blocks[0].clone();
    set_caret_end(&trigger_block, vcx);
    focus_block_and_render(&trigger_block, vcx);
    refresh(&view, &trigger_block, vcx);
    flush_render(vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_some()));

    // 焦点移到另一块后重绘：旧补全立即取消，正文保持未编辑。
    vcx.update(|window, cx| {
        let handle = blocks[1].read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    flush_render(vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));
    assert!(document_text(&view, vcx).starts_with("[链接](gu\n\nSecond block"));
    assert!(vcx.read(|cx| workbench.read(cx).overlays().transient().is_none()));

    // 重新聚焦并切到 Preview 模式：不得保留补全或写回正文。
    focus_block_and_render(&trigger_block, vcx);
    refresh(&view, &trigger_block, vcx);
    flush_render(vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_some()));
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Preview, cx);
        });
    });
    flush_render(vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));
    assert!(document_text(&view, vcx).starts_with("[链接](gu\n\nSecond block"));
    assert!(vcx.read(|cx| workbench.read(cx).overlays().transient().is_none()));
}

/// 真实 IME 组合开始事件收起补全，组合结束后重新评估触发文本；组合期键盘不消费。
#[gpui::test]
fn standard_completion_ime_lifecycle_cancels_overlay_and_keyboard_defers_to_ime(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](gu\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![index_path.clone(), guide_path]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    focus_block_and_render(&block, vcx);
    refresh(&view, &block, vcx);
    flush_render(vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_some()));

    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.composition_started(window, cx);
            assert!(blk.has_ime_composition());
        });
    });
    vcx.run_until_parked();
    assert!(
        vcx.read(|cx| view.read(cx).link_completion().is_none()),
        "IME composition start must cancel completion overlay"
    );
    flush_render(vcx);
    assert!(vcx.read(|cx| workbench.read(cx).overlays().transient().is_none()));

    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
    });
    vcx.run_until_parked();
    assert!(
        vcx.read(|cx| view.read(cx).link_completion().is_some()),
        "IME composition end must re-evaluate completion trigger"
    );

    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.composition_started(window, cx);
        });
    });
    flush_render(vcx);
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    assert!(
        vcx.read(|cx| view.read(cx).link_completion().is_none()),
        "IME composition keyboard priority must not reopen completion"
    );
}

/// IME 组合期（marked range）不弹出新补全，已有补全被收起，且确认被拒绝。
#[gpui::test]
fn standard_completion_respects_ime_composition_state(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](gu\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![index_path.clone(), guide_path]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    refresh(&view, &block, vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_some()));

    vcx.update(|_window, cx| {
        block.update(cx, |blk, _cx| {
            blk.marked_range = Some(0..0);
        });
    });
    refresh(&view, &block, vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));

    vcx.update(|_window, cx| {
        block.update(cx, |blk, _cx| {
            blk.marked_range = None;
        });
    });
    refresh(&view, &block, vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("completion after composition");
    let candidate_index = state
        .standard
        .as_ref()
        .expect("standard session")
        .candidates
        .iter()
        .position(|candidate| candidate.insert_text == "./guide.md")
        .expect("guide candidate");
    vcx.update(|_window, cx| {
        block.update(cx, |blk, _cx| {
            blk.marked_range = Some(0..0);
        });
    });
    assert!(!accept(&view, candidate_index, vcx));
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));
    assert!(document_text(&view, vcx).contains("[链接](gu"));
}
