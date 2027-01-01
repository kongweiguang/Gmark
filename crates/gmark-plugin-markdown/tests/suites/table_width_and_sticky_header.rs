// @author kongweiguang

//! End-to-end GPUI integration regression tests for GitHub Issues #21 and #22:
//! - #21: wide Markdown tables shrink to fit the content column width and wrap automatically in Live / Preview / Split;
//!   continuous long CJK text/long URLs/nested containers must not overflow or clip; resizing redistributes automatic column widths with zero extra full-table measurement during lazy-materialization scrolling;
//! - #22: long tables show a sticky header while scrolling (Live / Preview / Split), supporting cold-jump continuation rows, last-row push-up,
//!   horizontal-scroll sync and multi-pane isolation, clicking the sticky header to return to top (Live focuses editing, Preview only scrolls),
//!   plus suppression when the setting is off, for small tables, or for extra-tall headers.

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::markdown::table::{
    ResolvedTableLayout, TableLayoutMetrics, estimate_single_line_header_height,
};
use gmark_plugin_markdown::{
    Block, BlockEvent, BlockKind, MarkdownEditorSettings, MarkdownOpenOptions,
    MarkdownPluginFactory, MarkdownView, MarkdownViewMode, SharedMarkdownViewState,
    SharedRenderAssetManager, TableColumnLayout,
};
use gmark_ui::actions::install_keybindings;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement as _, Render,
    ScrollDelta, ScrollEvent, Styled, TestAppContext, VisualTestContext, Window, div, point, px,
    size,
};
use tempfile::TempDir;

/// Reuses the application default key bindings and theme globals so layout, measurement, and the sticky overlay take the real rendering path.
pub(crate) fn init_globals(cx: &mut App) {
    install_keybindings(cx, &Default::default());
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

pub(crate) struct Host(Entity<MarkdownView>);

impl Render for Host {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

pub(crate) fn open_markdown_in_mode<'a>(
    source: &str,
    mode: MarkdownViewMode,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("table-width-sticky.md");
    std::fs::write(&path, source).expect("write fixture");
    cx.update(init_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let handle = cx.update(|cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown handle")
    });
    let view = handle.markdown_view().clone();
    cx.update(|cx| {
        view.update(cx, |v, cx| v.set_view_mode(mode, cx));
    });
    let view_for_window = view.clone();
    let (_, vcx) = cx.add_window_view(move |_window, _cx| Host(view_for_window));
    (dir, view, vcx)
}

pub(crate) fn render_frames(
    vcx: &mut VisualTestContext,
    view: &Entity<MarkdownView>,
    count: usize,
) {
    for _ in 0..count {
        vcx.update(|_window, cx| view.update(cx, |_, cx| cx.notify()));
        vcx.refresh().expect("refresh");
        vcx.run_until_parked();
    }
}

pub(crate) fn first_table_entity(view: &MarkdownView, cx: &App) -> Entity<Block> {
    view.tree()
        .visible_blocks()
        .iter()
        .find(|b| b.entity.read(cx).kind() == BlockKind::Table)
        .expect("table block")
        .entity
        .clone()
}

/// Returns all table entities on the currently visible tree of the view.
pub(crate) fn table_entities(view: &MarkdownView, cx: &App) -> Vec<Entity<Block>> {
    view.tree()
        .visible_blocks()
        .iter()
        .filter(|block| block.entity.read(cx).kind() == BlockKind::Table)
        .map(|block| block.entity.clone())
        .collect()
}

/// Lets GPUI naturally finish notifications, pre-draw, and pending layout tasks, advancing at most two frames.
pub(crate) fn settle_view(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) {
    vcx.update(|_window, cx| view.update(cx, |_, cx| cx.notify()));
    vcx.refresh().expect("refresh");
    vcx.run_until_parked();
    vcx.refresh().expect("refresh after parked tasks");
    vcx.run_until_parked();
}

/// Constructs width signatures through public column ratios, covering the tenth-of-a-pixel quantization contract when column ratios change.
pub(crate) fn visible_width_signature(layout: &TableColumnLayout, content_width: f32) -> u64 {
    let widths = layout
        .fractions()
        .into_iter()
        .map(|fraction| fraction * content_width)
        .collect::<Vec<_>>();
    ResolvedTableLayout::compute_width_remeasure_key(content_width, &widths)
}

/// Sends real GPUI wheel input, keeping table vertical and horizontal scrolling on the same event path.
pub(crate) fn scroll_by(vcx: &mut VisualTestContext, x: f32, y: f32, delta_x: f32, delta_y: f32) {
    vcx.simulate_event(ScrollEvent {
        position: point(px(x), px(y)),
        delta: ScrollDelta::Pixels(point(px(delta_x), px(delta_y))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
}

/// Generates a long table with a fixed column count, shared by virtual-slice and horizontal-scroll regressions.
pub(crate) fn wide_long_table_doc(rows: usize, columns: usize) -> String {
    let header = (0..columns)
        .map(|column| format!(" C{column} |"))
        .collect::<String>();
    let separator = (0..columns).map(|_| " --- |").collect::<String>();
    let mut source = format!("|{header}\n|{separator}\n");
    for row in 1..=rows {
        let cells = (0..columns)
            .map(|column| format!(" R{row}C{column} |"))
            .collect::<String>();
        source.push_str(&format!("|{cells}\n"));
    }
    source.push_str("\nTrailing paragraph below long table.\n");
    source
}

pub(crate) fn long_table_doc(rows: usize) -> String {
    let mut s = String::from("# Long Table\n\n| ColA | ColB | ColC |\n| --- | --- | --- |\n");
    for i in 1..=rows {
        s.push_str(&format!("| R{i}A | Row {i} body content | R{i}C |\n"));
    }
    s.push_str("\nTrailing paragraph below long table.\n");
    s
}

#[path = "table_width_and_sticky_header/navigation_and_reveal.rs"]
mod navigation_and_reveal;
#[path = "table_width_and_sticky_header/persistence_and_resize.rs"]
mod persistence_and_resize;
#[path = "table_width_and_sticky_header/sticky_overlay.rs"]
mod sticky_overlay;
#[path = "table_width_and_sticky_header/width_and_wrapping.rs"]
mod width_and_wrapping;
