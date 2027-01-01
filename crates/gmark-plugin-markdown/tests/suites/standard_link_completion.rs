// @author kongweiguang

//! View-wiring regression for standard Markdown link completion: covers files/images/relative directories/headings, real navigation,
//! revision and index-generation re-checks, IME composition suppression, and stale requests not rewriting the body; Wiki behavior stays covered by the legacy tests.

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

/// Initializes the global theme, language, and settings required by view/workbench tests.
fn init_globals(cx: &mut App) {
    gmark_ui::actions::install_keybindings(cx, &Default::default());
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

/// Builds a Markdown workbench test window with a shared file-snapshot provider.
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

/// Opens the given Markdown document in the test workbench and returns its view entity.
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

/// Writes into an isolated temporary directory fixture and returns the absolute path.
fn write_fixture(root: &std::path::Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create fixture parent");
    }
    std::fs::write(&path, content).expect("write fixture");
    path
}

/// Focuses the input block and forces a window draw so the real keyboard dispatch tree includes the block and the MarkdownView root listener.
fn focus_block_and_render(block: &Entity<Block>, vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| {
        window.activate_window();
        let handle = block.read(cx).focus_handle.clone();
        handle.focus(window, cx);
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
}

/// Forces a redraw to flush pending OverlayStack requests.
fn flush_render(vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
}

/// Moves the block cursor to the end of the current visible text, simulating the finished state of standard-link target input.
fn set_caret_end(block: &Entity<Block>, vcx: &mut VisualTestContext) {
    vcx.update(|_window, cx| {
        block.update(cx, |blk, _cx| {
            let end = blk.display_text().len();
            blk.selected_range = end..end;
        });
    });
}

/// Triggers one link-completion refresh after focusing and drawing the target block, matching the real input path and avoiding unfocused redraws cleaning up the session.
fn refresh(view: &Entity<MarkdownView>, block: &Entity<Block>, vcx: &mut VisualTestContext) {
    focus_block_and_render(block, vcx);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.refresh_workspace_link_completion(block, cx);
        });
    });
}

/// Returns the first visible block entity of the current document as the input block that triggers completion.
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

/// Accepts a completion candidate through the view's public accept entry.
fn accept(view: &Entity<MarkdownView>, index: usize, vcx: &mut VisualTestContext) -> bool {
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.accept_workspace_link_completion(index, cx)
        })
    })
}

/// Reads the current canonical source text of the shared document the view belongs to.
fn document_text(view: &Entity<MarkdownView>, vcx: &mut VisualTestContext) -> String {
    vcx.read(|cx| view.read(cx).document().text())
}

/// After accepting file completion, writes the minimal Markdown target; stale revisions, index generations, and selections are all rejected.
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

    // Stale revision: after directly advancing the shared document revision, the old candidate must not be written.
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

    // Index generation: after the workspace snapshot changes, old candidates become invalid.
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

    // Selection change: once a slider/cross-block selection appears, writes are rejected.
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

/// After completing a duplicate anchor of the current heading, a real `#` navigation can locate the second same-named heading.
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

/// Explicit target-document headings are read on demand with a bounded prefix, and on confirmation replace the anchor after `#` while preserving the original target path text.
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

    // If the target heading file changes before confirmation, the stale anchor is rejected.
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

#[path = "standard_link_completion/image_and_wiki.rs"]
mod image_and_wiki;
