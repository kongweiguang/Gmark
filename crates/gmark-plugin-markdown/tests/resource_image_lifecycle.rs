// @author kongweiguang

//! 本地图片资源生命周期回归：失败终态、离屏回收后可见绑定、恢复文件后的目标重试。

use std::path::Path;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    AssetState, Block, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, Entity, IntoElement, ListOffset, ParentElement as _, Styled, TestAppContext,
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
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("images.md");
    std::fs::write(&path, content).expect("write fixture");
    cx.update(init_globals);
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

/// 缺失图片必须在有限渲染帧内进入非加载的明确失败，而不是只在截图等待时间上碰运气。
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

/// 离屏回收后滚入视口：同一帧的可见块绑定必须立即投影调度账本里的终态，不能停在“正在加载”。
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

    // 恢复文件后显式重试只重跑目标，成功后替换为可用图片；再次渲染不得反复回退。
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

/// 同一块内的失败图片：重试只重排目标，另一失败目标保持终态；恢复文件后显式重试成功且不自动循环。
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
    // 先只绘制一帧而不等待后台完成：旧的全块重试会把第二个失败目标立刻投影成 Loading。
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
    // 多帧保持稳定：失败目标不会自动循环重排，成功目标也不会反复失效。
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

/// 离屏回收释放块持有的 payload；重新滚入视口时同一帧必须从调度缓存恢复呈现。
#[gpui::test]
fn offscreen_ready_image_releases_payload_and_rebinds_when_visible(cx: &mut TestAppContext) {
    let mut source = String::from("![top image](assets/top.png)\n\n");
    for index in 0..80 {
        source.push_str(&format!("Offscreen filler paragraph {index}.\n\n"));
    }
    let (dir, view, vcx) = open_markdown(&source, cx);
    std::fs::create_dir_all(dir.path().join("assets")).expect("create assets dir");
    write_png(&dir.path().join("assets").join("top.png"));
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
