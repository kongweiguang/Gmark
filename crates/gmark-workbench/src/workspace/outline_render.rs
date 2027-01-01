// @author kongweiguang

//! Right-side document navigation bar: GPUI renderer (36px top-bar alignment, tab bar, displays exclusive icons/headings and clickable navigation or metadata according to the format).

use std::rc::Rc;

use gmark_ui::{
    controls::ui_tooltip,
    theme::{SurfaceKind, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::ChromeSnapshot;
use crate::contracts::OutlineContribution;
use crate::i18n::current_i18n;

use super::outline::{
    DocumentSidebarHeader, OutlineJumpHandler, OutlineSidebarState, OutlineToggleHandler,
    build_outline_hierarchy, document_sidebar_header, fallback_document_info_entries,
    flatten_outline_rows,
};
use super::tree::stable_node_hash;

const OUTLINE_ICON: &str = "icon/ui/outline.svg";
const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const OUTLINE_ROW_HEIGHT: f32 = 28.0;
const OUTLINE_INDENT_PX: f32 = 14.0;

/// Automatically parse icons, headings, and navigation/metainformation lists according to the current focus document format, and render the right-side document navigation sidebar.
#[must_use]
pub fn render_document_sidebar_panel(
    snapshot: &ChromeSnapshot,
    state: &OutlineSidebarState,
    on_jump: OutlineJumpHandler,
    on_toggle: Option<OutlineToggleHandler>,
    cx: &App,
) -> AnyElement {
    let strings = current_i18n(cx);
    let header = document_sidebar_header(snapshot, &strings);
    if header.is_info_mode && snapshot.outline.entries.is_empty() {
        let fallback = OutlineContribution {
            entries: fallback_document_info_entries(snapshot, &strings),
            active_entry_id: None,
        };
        return render_sidebar_with_header(&fallback, state, &header, on_jump, on_toggle, cx);
    }
    render_sidebar_with_header(&snapshot.outline, state, &header, on_jump, on_toggle, cx)
}

/// The pure render document outline sidebar panel only consumes the focus item `OutlineContribution`.
#[must_use]
pub fn render_outline_sidebar_panel(
    contribution: &OutlineContribution,
    state: &OutlineSidebarState,
    title: impl Into<SharedString>,
    on_jump: OutlineJumpHandler,
    on_toggle: Option<OutlineToggleHandler>,
    cx: &App,
) -> AnyElement {
    let header = DocumentSidebarHeader {
        title: title.into(),
        icon: OUTLINE_ICON,
        is_info_mode: false,
    };
    render_sidebar_with_header(contribution, state, &header, on_jump, on_toggle, cx)
}

fn render_sidebar_with_header(
    contribution: &OutlineContribution,
    state: &OutlineSidebarState,
    header: &DocumentSidebarHeader,
    on_jump: OutlineJumpHandler,
    on_toggle: Option<OutlineToggleHandler>,
    cx: &App,
) -> AnyElement {
    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let strings = current_i18n(cx);
    let wb = &theme.colors.workbench;
    let t = &theme.typography;
    let panel_material = wb.material(SurfaceKind::Navigation, visual_prefs);
    let content_material = wb.material(SurfaceKind::Solid, visual_prefs);
    let transparent = wb.control_surface.opacity(0.0);

    let hierarchy = build_outline_hierarchy(&contribution.entries);
    let rows = flatten_outline_rows(&hierarchy, &state.collapsed);
    let active_id = state
        .selected_entry_id
        .as_ref()
        .or(contribution.active_entry_id.as_ref());

    let body: AnyElement = if rows.is_empty() {
        div()
            .id("wb-outline-empty")
            .debug_selector(|| "wb-outline-empty".to_owned())
            .w_full()
            .py(px(28.0))
            .px(px(12.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .child(
                svg()
                    .path(header.icon)
                    .size(px(20.0))
                    .text_color(wb.text_tertiary),
            )
            .child(
                div()
                    .text_size(px(t.dialog_body_size.clamp(12.0, 13.5)))
                    .text_color(wb.text_tertiary)
                    .child(strings.document_sidebar_empty.clone()),
            )
            .into_any_element()
    } else {
        let mut list = div().w_full().flex().flex_col().gap(px(2.0));
        for row in rows {
            let is_info_row = row.entry.id.starts_with("info:");
            let row_hash = stable_node_hash(row.entry.id.as_ref());
            let row_selector = format!("wb-outline-row-{}", row.entry.id);
            if is_info_row {
                list = list.child(
                    div()
                        .id(("wb-outline-entry", row_hash))
                        .debug_selector(move || row_selector.clone())
                        .w_full()
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .text_size(px(t.dialog_body_size.clamp(12.0, 13.0)))
                        .text_color(if row.entry.id.as_ref() == "info:name" {
                            wb.text_primary
                        } else {
                            wb.text_secondary
                        })
                        .truncate()
                        .child(row.entry.title.clone()),
                );
                continue;
            }
            let is_active = active_id.is_some_and(|id| id == &row.entry.id);
            let jump_cb = Rc::clone(&on_jump);
            let jump_entry = row.entry.clone();
            let toggle_cb = on_toggle.clone();
            let toggle_id = row.entry.id.clone();

            // The maximum indent is dynamically calculated based on the actual width of the
            // sidebar: 1px for the border, 16px for the scroll margin, 16px for the inline margin,
            // 16px for the chevron, and 4px for the gap. In total, 53px is reserved as fixed
            // overhead space. It is also ensured that the label retains at least 72px of readable
            // width. The deep-level layout will never collapse below a minimum width of 160px.
            let max_indent = (state.width - 125.0).max(0.0);
            let indent_px = (row.depth as f32 * OUTLINE_INDENT_PX).min(max_indent);
            let label_tip: SharedString = row.entry.title.clone();
            let label_selector = format!("wb-outline-label-{}", row.entry.id);

            let chevron = if row.has_children {
                let icon_path = if row.collapsed {
                    CHEVRON_RIGHT_ICON
                } else {
                    CHEVRON_DOWN_ICON
                };
                div()
                    .id(("wb-outline-toggle", row_hash))
                    .w(px(16.0))
                    .h(px(18.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(svg().path(icon_path).size(px(12.0)).text_color(wb.icon))
                    .when_some(toggle_cb, |el, cb| {
                        el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cb(toggle_id.clone(), window, cx);
                            cx.stop_propagation();
                        })
                    })
                    .into_any_element()
            } else {
                div()
                    .w(px(16.0))
                    .h(px(18.0))
                    .flex_shrink_0()
                    .into_any_element()
            };

            let item = div()
                .id(("wb-outline-entry", row_hash))
                .debug_selector(move || row_selector.clone())
                .w_full()
                .min_w(px(0.0))
                .overflow_hidden()
                .h(px(OUTLINE_ROW_HEIGHT))
                .pl(px(8.0 + indent_px))
                .pr(px(8.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .cursor_pointer()
                .bg(if is_active { wb.selection } else { transparent })
                .hover(|this| this.bg(wb.control_hover))
                .tooltip(move |_window, cx| ui_tooltip(label_tip.clone(), cx))
                .child(chevron)
                .child(
                    div()
                        .debug_selector(move || label_selector.clone())
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .truncate()
                        .text_size(px(t.dialog_body_size.clamp(12.0, 13.5)))
                        .text_color(if is_active {
                            wb.text_primary
                        } else {
                            wb.text_secondary
                        })
                        .child(row.entry.title.clone()),
                )
                .on_click(move |_, window, cx| {
                    jump_cb(jump_entry.clone(), window, cx);
                });
            list = list.child(item);
        }
        list.into_any_element()
    };

    div()
        .id("wb-outline-sidebar")
        .debug_selector(|| "wb-outline-sidebar".to_owned())
        .h_full()
        .w(px(state.width))
        .flex()
        .flex_col()
        .flex_shrink_0()
        .bg(panel_material.background)
        .border_l(px(1.0))
        .border_color(panel_material.border)
        .child(
            div()
                .id("wb-outline-header")
                .debug_selector(|| "wb-outline-header".to_owned())
                .h(px(36.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .border_b(px(1.0))
                .border_color(panel_material.border)
                .child(
                    svg()
                        .path(header.icon)
                        .size(px(16.0))
                        .text_color(wb.text_secondary)
                        .debug_selector(|| "wb-outline-header-icon".to_owned()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(t.dialog_body_size.clamp(12.0, 14.0)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(wb.text_primary)
                        .child(header.title.clone()),
                ),
        )
        .child(
            div()
                .id("wb-outline-scroll")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .bg(content_material.background)
                .p(px(8.0))
                .child(body),
        )
        .into_any_element()
}
