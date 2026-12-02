// @author kongweiguang

//! Right-click context menu overlay for the JSON Graph canvas.
//!
//! Uses `deferred` + `anchored` in window coordinates so the menu escapes any Split/pane
//! `overflow_hidden` clip and stays snapped inside the window viewport. In read-only `Preview`
//! mode, editing is hidden while Copy JSON and Collapse/Expand remain available.

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::theme::{MaterialStyle, ThemeColors};
use gpui::{
    AnyElement, Context, MouseButton, Styled, Window, anchored, deferred, div, point, prelude::*,
    px,
};

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::state::JsonGraphContextMenu;

/// Theme and viewport inputs bundled for [`render_context_menu`] to keep its parameter surface concise.
pub struct ContextMenuStyle<'a> {
    pub colors: &'a ThemeColors,
    pub material: MaterialStyle,
    pub prefs: ResolvedVisualPreferences,
}

/// Renders the right-click context menu via `deferred` + `anchored` in window coordinates so it
/// escapes any Split/pane `overflow_hidden` clip and stays snapped inside the viewport.
pub fn render_context_menu(
    menu: &JsonGraphContextMenu,
    collapsed: bool,
    can_collapse: bool,
    read_only: bool,
    style: ContextMenuStyle<'_>,
    window: &Window,
    cx: &mut Context<StructuredSurfaceView>,
) -> AnyElement {
    let wb = &style.colors.workbench;
    let material = style.material;
    let prefs = style.prefs;
    let viewport = window.viewport_size();
    let edit_id = menu.item_id.clone();
    let copy_id = menu.item_id.clone();
    let toggle_id = menu.item_id.clone();

    let mut panel = div()
        .id("structured-json-context-menu")
        .debug_selector(|| "structured-json-context-menu".to_owned())
        .w(px(180.0))
        .p(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(material.border)
        .bg(material.background)
        .occlude()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

    if !read_only {
        panel = panel.child(
            div()
                .id("json-menu-edit")
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(|s| s.bg(wb.control_hover))
                .text_size(px(12.0))
                .text_color(wb.text_primary)
                .child(i18n::json_graph_menu_edit(cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.begin_json_graph_edit_for(&edit_id, Some(window), cx);
                })),
        );
    }

    panel = panel.child(
        div()
            .id("json-menu-copy")
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(|s| s.bg(wb.control_hover))
            .text_size(px(12.0))
            .text_color(wb.text_primary)
            .child(i18n::json_graph_menu_copy(cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.copy_json_graph_item(&copy_id, cx);
            })),
    );
    if can_collapse {
        panel = panel.child(
            div()
                .id("json-menu-collapse")
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(|s| s.bg(wb.control_hover))
                .text_size(px(12.0))
                .text_color(wb.text_primary)
                .child(i18n::json_graph_menu_toggle_collapse(cx, collapsed))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_json_graph_collapse(toggle_id.as_str(), cx);
                    this.dismiss_json_context_menu(cx);
                })),
        );
    }
    if !prefs.high_contrast {
        panel = panel.shadow_lg();
    }

    let backdrop = anchored().position(point(px(0.0), px(0.0))).child(
        div()
            .id("structured-json-context-backdrop")
            .w(viewport.width)
            .h(viewport.height)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.dismiss_json_context_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.dismiss_json_context_menu(cx)),
            )
            .child(
                anchored()
                    .position(point(px(menu.x), px(menu.y)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(panel),
            ),
    );
    deferred(backdrop).with_priority(10).into_any_element()
}
