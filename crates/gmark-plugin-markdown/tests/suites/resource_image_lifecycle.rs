// @author kongweiguang

//! Local image resource lifecycle regression: failure terminal states, visible bindings after off-screen recycling, and target retries after restoring files.

use std::path::Path;

use gmark_application::{EditorSettingsState, OpenEntryPoint};
use gmark_config::{ImageDisplayMode, MediaDisplayPreferences};
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    AssetState, Block, ImageResolvedSource, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, Entity, IntoElement, ListOffset, Modifiers, ParentElement as _, Styled, TestAppContext,
    VisualTestContext, Window, div, px, size,
};
use image::{ImageBuffer, Rgba};
use tempfile::TempDir;

fn init_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

struct Host(Entity<MarkdownView>);

impl gpui::Render for Host {
    fn render(&mut self, _window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn open_markdown<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    open_markdown_inner(content, None, |_| {}, cx)
}

/// Sets the image presentation shape before the first frame so remote images in default Inline form do not trigger the GPUI loader on the first frame.
fn open_markdown_with_image_mode<'a>(
    content: &str,
    image_mode: ImageDisplayMode,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    open_markdown_inner(content, Some(image_mode), |_| {}, cx)
}

/// Unified fixture construction shared by the existing default-Inline regression and the image-resource regressions with a specified first-frame presentation.
fn open_markdown_inner<'a>(
    content: &str,
    image_mode: Option<ImageDisplayMode>,
    prepare_dir: impl FnOnce(&Path),
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    prepare_dir(dir.path());
    let path = dir.path().join("images.md");
    std::fs::write(&path, content).expect("write fixture");
    cx.update(init_globals);
    if let Some(image_mode) = image_mode {
        cx.update(|cx| {
            MarkdownEditorSettings::set(
                EditorSettingsState {
                    media_display: MediaDisplayPreferences {
                        image_mode,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                cx,
            );
        });
    }
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let view = cx.update(|cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
            .markdown_view()
            .clone()
    });
    let host = view.clone();
    let (_, vcx) = cx.add_window_view(|_, _| Host(host));
    vcx.run_until_parked();
    (dir, view, vcx)
}

fn render_frames(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>, frames: usize) {
    for _ in 0..frames {
        vcx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    }
}

fn render_one_frame(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) {
    vcx.update(|window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.refresh();
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
}

fn write_png(path: &Path) {
    let mut img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::new(4, 4);
    for pixel in img.pixels_mut() {
        *pixel = Rgba([32, 128, 224, 255]);
    }
    img.save(path).expect("encode synthetic png");
}

fn standalone_image_block(view: &MarkdownView, cx: &App, alt: &str) -> Entity<Block> {
    view.tree()
        .visible_blocks()
        .iter()
        .map(|visible| visible.entity.clone())
        .find(|entity| {
            entity
                .read(cx)
                .image_runtime()
                .is_some_and(|runtime| runtime.alt == alt)
        })
        .expect("standalone image block")
}

fn image_state(vcx: &VisualTestContext, block: &Entity<Block>) -> AssetState {
    vcx.read(|cx| {
        block
            .read(cx)
            .image_runtime()
            .expect("image runtime")
            .asset_state
            .clone()
    })
}

/// A missing image must reach a definite non-loading failure within a bounded number of rendered frames, rather than relying on luck in screenshot wait times.
#[gpui::test]
fn missing_image_visible_reports_explicit_failure(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_markdown("![missing image](assets/does-not-exist.png)\n", cx);
    render_frames(vcx, &view, 4);
    let missing = vcx.read(|cx| standalone_image_block(view.read(cx), cx, "missing image"));
    let state = image_state(vcx, &missing);
    assert!(
        !state.is_loading()
            && state
                .error_message()
                .is_some_and(|error| !error.trim().is_empty()),
        "missing local image must have a non-empty terminal failure, got {state:?}"
    );
}

/// Scrolled back into the viewport after off-screen recycling: visible block bindings in the same frame must immediately project the terminal state from the scheduling ledger, not stay stuck in "loading".
#[gpui::test]
fn missing_image_fails_explicitly_when_scrolled_into_viewport(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..80 {
        source.push_str(&format!("Offscreen filler paragraph {index}.\n\n"));
    }
    source.push_str("![missing image](assets/does-not-exist.png)\n");
    let (dir, view, vcx) = open_markdown(&source, cx);
    vcx.simulate_resize(size(px(640.0), px(260.0)));
    render_frames(vcx, &view, 4);

    let (missing, missing_row) = vcx.read(|cx| {
        let missing = standalone_image_block(view.read(cx), cx, "missing image");
        let row = view
            .read(cx)
            .rendered_row_index_for_entity(missing.entity_id())
            .expect("missing image row must be addressable");
        (missing, row)
    });
    vcx.update(|_window, cx| {
        view.read(cx).rendered_list_state().scroll_to(ListOffset {
            item_ix: missing_row,
            offset_in_item: px(0.0),
        });
    });
    render_one_frame(vcx, &view);

    let state = image_state(vcx, &missing);
    assert!(
        !state.is_loading()
            && state
                .error_message()
                .is_some_and(|error| !error.trim().is_empty()),
        "newly visible missing image must end loading with explicit failure, got {state:?}"
    );

    // After restoring the file, an explicit retry reruns only the target and replaces it with a usable image on success; re-rendering must not repeatedly fall back.
    std::fs::create_dir_all(dir.path().join("assets")).expect("create assets dir");
    write_png(&dir.path().join("assets").join("does-not-exist.png"));
    vcx.update(|_window, cx| {
        missing.update(cx, |block, cx| block.request_standalone_image_retry(cx));
    });
    render_frames(vcx, &view, 4);
    let state = image_state(vcx, &missing);
    assert!(
        state.last_good().is_some() && state.error_message().is_none(),
        "retry after restoring file must present the decoded image, got {state:?}"
    );
}

/// For failed images within the same block: retry reschedules only the target while the other failed target stays terminal; after restoring the file, the explicit retry succeeds without auto-looping.
#[gpui::test]
fn inline_image_retry_is_scoped_to_target_and_does_not_loop(cx: &mut TestAppContext) {
    let (dir, view, vcx) = open_markdown(
        "段落 ![第一张](assets/first.png) 与 ![第二张](assets/second.png) 结束\n",
        cx,
    );
    render_frames(vcx, &view, 4);

    let (block, first_path, second_path) = vcx.read(|cx| {
        let block = view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .find(|entity| entity.read(cx).inline_image_asset_states.len() == 2)
            .expect("paragraph with two inline images");
        let mut paths = block
            .read(cx)
            .local_inline_image_requests()
            .into_iter()
            .map(|request| request.path)
            .collect::<Vec<_>>();
        paths.sort();
        assert_eq!(paths.len(), 2);
        let first = paths
            .iter()
            .find(|path| path.file_name().is_some_and(|name| name == "first.png"))
            .cloned()
            .expect("first inline path");
        let second = paths
            .iter()
            .find(|path| path.file_name().is_some_and(|name| name == "second.png"))
            .cloned()
            .expect("second inline path");
        for path in [&first, &second] {
            let state = &block
                .read(cx)
                .inline_image_asset_states
                .get(path)
                .expect("inline image state")
                .1;
            assert!(
                !state.is_loading()
                    && state
                        .error_message()
                        .is_some_and(|error| !error.trim().is_empty()),
                "missing inline image must end in explicit failure, got {state:?}"
            );
        }
        (block, first, second)
    });

    std::fs::create_dir_all(dir.path().join("assets")).expect("create assets dir");
    write_png(&dir.path().join("assets").join("first.png"));
    vcx.update(|_window, cx| {
        block.update(cx, |block, cx| {
            block.request_inline_image_retry(first_path.clone(), cx);
        });
    });
    // Draw only one frame first without waiting for background completion: the old whole-block retry would immediately project the second failed target as Loading.
    vcx.update(|window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.refresh();
        let _ = window.draw(cx);
    });
    let states = vcx.read(|cx| {
        let block = block.read(cx);
        (
            block.inline_image_asset_states.get(&first_path).cloned(),
            block.inline_image_asset_states.get(&second_path).cloned(),
        )
    });
    assert!(
        states
            .1
            .as_ref()
            .is_some_and(|(_, state)| { !state.is_loading() && state.error_message().is_some() }),
        "retry for first target must not touch second failed target: {:?}",
        states.1
    );
    vcx.run_until_parked();
    render_frames(vcx, &view, 4);
    let states = vcx.read(|cx| {
        let block = block.read(cx);
        (
            block.inline_image_asset_states.get(&first_path).cloned(),
            block.inline_image_asset_states.get(&second_path).cloned(),
        )
    });
    assert!(
        states.0.as_ref().is_some_and(
            |(_, state)| state.last_good().is_some() && state.error_message().is_none()
        ),
        "retried target must load after file restoration: {:?}",
        states.0
    );
    assert!(
        states
            .1
            .as_ref()
            .is_some_and(|(_, state)| { !state.is_loading() && state.error_message().is_some() }),
        "untouched target must remain failed: {:?}",
        states.1
    );
    // Stable across multiple frames: failed targets do not auto-loop rescheduling and successful targets do not repeatedly invalidate.
    render_frames(vcx, &view, 4);
    let stable = vcx.read(|cx| {
        let block = block.read(cx);
        (
            block.inline_image_asset_states.get(&first_path).cloned(),
            block.inline_image_asset_states.get(&second_path).cloned(),
        )
    });
    assert_eq!(stable, states, "image states must not cycle without retry");

    write_png(&dir.path().join("assets").join("second.png"));
    vcx.update(|_window, cx| {
        block.update(cx, |block, cx| {
            block.request_inline_image_retry(second_path.clone(), cx);
        });
    });
    render_frames(vcx, &view, 4);
    let states = vcx.read(|cx| {
        let block = block.read(cx);
        (
            block.inline_image_asset_states.get(&first_path).cloned(),
            block.inline_image_asset_states.get(&second_path).cloned(),
        )
    });
    assert!(
        states.1.as_ref().is_some_and(|(_, state)| {
            state.last_good().is_some() && state.error_message().is_none()
        }),
        "explicit retry for second target must load after restoration: {:?}",
        states.1
    );
}

/// Off-screen recycling releases the payload held by the block; when scrolled back into the viewport, the same frame must restore the presentation from the scheduling cache.
#[gpui::test]
fn offscreen_ready_image_releases_payload_and_rebinds_when_visible(cx: &mut TestAppContext) {
    let mut source = String::from("![top image](assets/top.png)\n\n");
    for index in 0..80 {
        source.push_str(&format!("Offscreen filler paragraph {index}.\n\n"));
    }
    let (dir, view, vcx) = open_markdown_inner(
        &source,
        None,
        |root| {
            std::fs::create_dir_all(root.join("assets")).expect("create assets dir");
            write_png(&root.join("assets").join("top.png"));
        },
        cx,
    );
    vcx.simulate_resize(size(px(640.0), px(260.0)));
    render_frames(vcx, &view, 4);
    let top = vcx.read(|cx| standalone_image_block(view.read(cx), cx, "top image"));
    let top_state = image_state(vcx, &top);
    assert!(
        top_state.last_good().is_some() && top_state.error_message().is_none(),
        "visible image must load before offscreen reclaim: {top_state:?}, dir={}",
        dir.path().display()
    );

    vcx.update(|_window, cx| {
        view.read(cx).rendered_list_state().scroll_to(ListOffset {
            item_ix: 75,
            offset_in_item: px(0.0),
        });
    });
    render_frames(vcx, &view, 3);
    let reclaimed = image_state(vcx, &top);
    assert!(
        reclaimed.last_good().is_none() && !reclaimed.is_loading(),
        "offscreen target must release decoded payload instead of retaining last-good: {reclaimed:?}"
    );

    vcx.update(|_window, cx| {
        view.read(cx).rendered_list_state().scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
    });
    render_one_frame(vcx, &view);
    let rebound = image_state(vcx, &top);
    assert!(
        rebound.last_good().is_some() && rebound.error_message().is_none(),
        "scrolling back must rebind cached image in the same frame: {rebound:?}"
    );
}

/// A local missing image in Card/Link form must be retryable successfully by clicking in the UI after the file is restored, without changing the existing
/// click entries of the open/locate buttons or adding decorative controls; after success the retry entry disappears and the presentation returns to its original form.
fn assert_missing_image_mode_retry(
    cx: &mut TestAppContext,
    mode: ImageDisplayMode,
    presentation_selector: &'static str,
    retry_selector: &'static str,
) {
    let (dir, view, vcx) =
        open_markdown_with_image_mode("![missing mode image](assets/mode-missing.png)\n", mode, cx);
    render_frames(vcx, &view, 4);

    let block = vcx.read(|cx| standalone_image_block(view.read(cx), cx, "missing mode image"));
    let state = image_state(vcx, &block);
    assert!(
        !state.is_loading()
            && state
                .error_message()
                .is_some_and(|error| !error.trim().is_empty()),
        "{mode:?} missing local image must reach explicit failure, got {state:?}"
    );
    assert!(
        vcx.debug_bounds(presentation_selector).is_some(),
        "{mode:?} presentation must stay rendered while missing"
    );
    if mode == ImageDisplayMode::Card {
        assert!(vcx.debug_bounds("media-image-open").is_some());
        assert!(vcx.debug_bounds("media-image-reveal").is_some());
    }
    let retry_bounds = vcx
        .debug_bounds(retry_selector)
        .unwrap_or_else(|| panic!("{mode:?} missing image must expose retry entry"));

    std::fs::create_dir_all(dir.path().join("assets")).expect("create assets dir");
    write_png(&dir.path().join("assets").join("mode-missing.png"));
    vcx.simulate_click(retry_bounds.center(), Modifiers::none());
    render_frames(vcx, &view, 6);

    let state = image_state(vcx, &block);
    assert!(
        state.last_good().is_some() && state.error_message().is_none(),
        "{mode:?} retry after restoring the file must load the image, got {state:?}"
    );
    assert!(
        vcx.debug_bounds(presentation_selector).is_some(),
        "{mode:?} presentation must remain after successful retry"
    );
    assert!(
        vcx.debug_bounds(retry_selector).is_none(),
        "{mode:?} restored image must leave the retry entry"
    );
    if mode == ImageDisplayMode::Card {
        assert!(
            vcx.debug_bounds("media-image-open").is_some(),
            "card open action must remain available after retry"
        );
        assert!(
            vcx.debug_bounds("media-image-reveal").is_some(),
            "card reveal action must remain available after retry"
        );
    }
}

/// Card-form regression: after the missing image is restored, clicking the thumbnail retries successfully and the open/locate buttons are preserved.
#[gpui::test]
fn card_missing_image_retry_after_restore_keeps_open_controls(cx: &mut TestAppContext) {
    assert_missing_image_mode_retry(
        cx,
        ImageDisplayMode::Card,
        "media-image-card",
        "media-image-card-retry",
    );
}

/// Link-form regression: after the missing image is restored, clicking the icon retries successfully and the link presentation stays unchanged.
#[gpui::test]
fn link_missing_image_retry_after_restore_keeps_link_presentation(cx: &mut TestAppContext) {
    assert_missing_image_mode_retry(
        cx,
        ImageDisplayMode::Link,
        "media-image-link",
        "media-image-link-retry",
    );
}

/// Remote placeholders belong to the GPUI loader and have no local path; Card/Link forms must not expose or trigger a local
/// empty-path retry entry, preventing the recovery flow from mistakenly feeding remote images into the local AssetManager.
fn assert_remote_image_has_no_local_retry(
    cx: &mut TestAppContext,
    mode: ImageDisplayMode,
    retry_selector: &'static str,
) {
    let (_dir, view, vcx) = open_markdown_with_image_mode(
        "![remote image](https://example.invalid/remote-missing.png)\n",
        mode,
        cx,
    );
    render_frames(vcx, &view, 2);
    let block = vcx.read(|cx| standalone_image_block(view.read(cx), cx, "remote image"));
    assert!(
        vcx.read(|cx| block
            .read(cx)
            .image_runtime()
            .is_some_and(|runtime| matches!(
                &runtime.resolved_source,
                ImageResolvedSource::Remote(_)
            ))),
        "fixture must resolve as a remote image"
    );
    assert!(
        vcx.debug_bounds(retry_selector).is_none(),
        "{mode:?} remote placeholder must not expose local path retry"
    );
}

/// Card-form remote images must not expose a local-path retry entry.
#[gpui::test]
fn remote_card_placeholder_does_not_expose_local_path_retry(cx: &mut TestAppContext) {
    assert_remote_image_has_no_local_retry(cx, ImageDisplayMode::Card, "media-image-card-retry");
}

/// Link-form remote images must not expose a local-path retry entry.
#[gpui::test]
fn remote_link_placeholder_does_not_expose_local_path_retry(cx: &mut TestAppContext) {
    assert_remote_image_has_no_local_retry(cx, ImageDisplayMode::Link, "media-image-link-retry");
}
