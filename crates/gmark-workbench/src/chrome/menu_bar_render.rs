// @author kongweiguang

//! Custom-designed menu bar drop-down panels and nested sub-menu renderers (`SurfaceKind::Elevated` opaque surfaces, zero-transparency characters).

use std::rc::Rc;

use gmark_document_core::DocumentCapabilities;
use gmark_ui::theme::Theme;
use gpui::{prelude::FluentBuilder, *};

use super::menu_bar::{MenuBarSurfaceStyle, MenuBarView};
use super::menu_bar_model::MenuBarItem;

const CHECK_ICON: &str = "icon/ui/check.svg";
const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";

/// The default names for word marks and title bars share the same display text, to avoid any impact on brand spelling when the menu is expanded.
pub(super) fn render_brand_button(
    theme: &Theme,
    style: MenuBarSurfaceStyle,
    cx: &mut Context<MenuBarView>,
) -> AnyElement {
    let d = &theme.dimensions;
    let t = &theme.typography;
    let transparent = style.bar_material.background.opacity(0.0);
    div()
        .id("wb-menubar-brand")
        .debug_selector(|| "wb-menubar-brand".to_owned())
        .h(px(d.menu_bar_button_height))
        .px(px(d.menu_bar_button_padding_x))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(d.menu_bar_button_radius))
        .bg(transparent)
        .cursor_pointer()
        .hover(move |s| s.bg(style.hover_bg))
        .text_size(px(d.menu_text_size))
        .font_weight(t.dialog_title_weight.to_font_weight())
        .text_color(style.text_primary)
        .whitespace_nowrap()
        .child(super::titlebar::APP_BRAND_NAME)
        .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
            if event.standard_click() {
                this.toggle_expanded_with_focus(window, cx);
            }
        }))
        .into_any_element()
}

/// Trigger the primary navigation menu button when it is in the expanded state (support smooth switching between clicking to activate and hovering during expansion).
pub(super) fn render_top_level_triggers(
    view: &MenuBarView,
    theme: &Theme,
    style: MenuBarSurfaceStyle,
    cx: &mut Context<MenuBarView>,
) -> Vec<AnyElement> {
    let d = &theme.dimensions;
    let t = &theme.typography;
    let transparent = style.bar_material.background.opacity(0.0);
    let trigger_bounds_store = view.trigger_bounds_store();

    view.menus()
        .iter()
        .enumerate()
        .map(|(index, menu)| {
            let is_open = view.open_menu_index() == Some(index);
            let bounds_slot = Rc::clone(&trigger_bounds_store);
            let bounds_probe = canvas(
                move |bounds, _window, _cx| {
                    if let Some(entry) = bounds_slot.borrow_mut().get_mut(index) {
                        *entry = Some(bounds);
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0();
            div()
                .id(("wb-menubar-trigger", index))
                .debug_selector(move || format!("wb-menubar-trigger-{index}"))
                .relative()
                .h(px(d.menu_bar_button_height))
                .px(px(d.menu_bar_button_padding_x))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(d.menu_bar_button_radius))
                .bg(if is_open { style.hover_bg } else { transparent })
                .cursor_pointer()
                .hover(move |s| s.bg(style.hover_bg))
                .text_size(px(d.menu_text_size))
                .font_weight(t.dialog_button_weight.to_font_weight())
                .text_color(if is_open {
                    style.text_primary
                } else {
                    style.text_secondary
                })
                .whitespace_nowrap()
                .child(bounds_probe)
                .child(menu.label.clone())
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.hover_switch_menu(index, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_menu_with_focus(index, window, cx);
                }))
                .into_any_element()
        })
        .collect()
}

#[derive(Clone, Copy)]
struct MenuRenderCtx<'a> {
    theme: &'a Theme,
    style: MenuBarSurfaceStyle,
    capabilities: DocumentCapabilities,
    has_check_column: bool,
}

struct ActionRowSpec {
    id: (&'static str, usize),
    selector: String,
    label: SharedString,
    shortcut: Option<SharedString>,
    checked: bool,
    enabled: bool,
}

/// Render the overlay of the currently expanded primary menu dropdown panel and the optional nested sub-menus.
pub(super) fn render_open_menu_dropdown(
    view: &MenuBarView,
    menu_index: usize,
    theme: &Theme,
    style: MenuBarSurfaceStyle,
    capabilities: DocumentCapabilities,
    viewport: Size<Pixels>,
    cx: &mut Context<MenuBarView>,
) -> Option<AnyElement> {
    let menu = view.menus().get(menu_index)?;
    let d = &theme.dimensions;
    let open_sub = view.open_submenu_index();
    let max_panel_height = (viewport.height - px(d.menu_bar_height + 24.0)).max(px(160.0));
    let top_ctx = MenuRenderCtx {
        theme,
        style,
        capabilities,
        has_check_column: menu_has_checked_item(&menu.items),
    };

    let rows: Vec<AnyElement> = menu
        .items
        .iter()
        .enumerate()
        .map(|(item_index, item)| {
            render_top_menu_row(
                menu_index,
                item_index,
                item,
                open_sub == Some(item_index),
                top_ctx,
                cx,
            )
        })
        .collect();

    let panel_origin = view
        .trigger_bounds_for(menu_index)
        .map(|bounds| point(bounds.left(), bounds.bottom() + px(2.0)))
        .unwrap_or_else(|| point(px(8.0), px(d.menu_bar_height)));

    let panel = div()
        .id(("wb-menubar-panel", menu_index))
        .debug_selector(move || format!("wb-menubar-panel-{menu_index}"))
        .w(px(d.menu_panel_width.max(240.0)))
        .max_h(max_panel_height)
        .overflow_y_scroll()
        .occlude()
        .p(px(d.menu_panel_padding))
        .flex()
        .flex_col()
        .gap(px(d.menu_panel_gap))
        .rounded(px(d.menu_panel_radius))
        .border(px(d.dialog_border_width))
        .border_color(style.panel_material.border)
        .bg(style.panel_material.background)
        .when(style.show_shadow, |this| this.shadow_lg())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .children(rows);

    let submenu_flyout = open_sub.and_then(|sub_parent_index| {
        let MenuBarItem::Submenu { items, .. } = menu.items.get(sub_parent_index)? else {
            return None;
        };
        let sub_ctx = MenuRenderCtx {
            theme,
            style,
            capabilities,
            has_check_column: menu_has_checked_item(items),
        };
        let sub_rows: Vec<AnyElement> = items
            .iter()
            .enumerate()
            .map(|(sub_idx, sub_item)| {
                render_submenu_row(menu_index, sub_parent_index, sub_idx, sub_item, sub_ctx, cx)
            })
            .collect();
        let sub_origin = point(
            panel_origin.x + px(d.menu_panel_width.max(240.0) + 4.0),
            panel_origin.y + px((sub_parent_index as f32) * (d.menu_item_height * 0.72)),
        );
        let sub_panel = div()
            .id(("wb-menubar-subpanel", menu_index * 100 + sub_parent_index))
            .debug_selector(move || format!("wb-menubar-subpanel-{menu_index}-{sub_parent_index}"))
            .w(px(d.menu_panel_width.max(220.0)))
            .max_h(max_panel_height)
            .overflow_y_scroll()
            .occlude()
            .p(px(d.menu_panel_padding))
            .flex()
            .flex_col()
            .gap(px(d.menu_panel_gap))
            .rounded(px(d.menu_panel_radius))
            .border(px(d.dialog_border_width))
            .border_color(style.panel_material.border)
            .bg(style.panel_material.background)
            .when(style.show_shadow, |this| this.shadow_lg())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .children(sub_rows);
        Some(
            anchored()
                .position(sub_origin)
                .snap_to_window_with_margin(px(8.0))
                .child(sub_panel),
        )
    });

    // The mask starts from the lower edge of the title bar and overwrites the content area, ensuring that clicks and hover interactions with the primary menu in the title bar are not interrupted.
    let top_offset = px(d.menu_bar_height.max(super::WORKBENCH_TITLEBAR_HEIGHT));
    let backdrop = anchored().position(point(px(0.0), top_offset)).child(
        div()
            .id("wb-menubar-backdrop")
            .debug_selector(|| "wb-menubar-backdrop".to_owned())
            .w(viewport.width)
            .h((viewport.height - top_offset).max(px(0.0)))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_menu_with_focus_restore(window, cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    this.close_menu_with_focus_restore(window, cx);
                    cx.stop_propagation();
                }),
            ),
    );
    let overlay = div()
        .child(backdrop)
        .child(
            anchored()
                .position(panel_origin)
                .snap_to_window_with_margin(px(8.0))
                .child(panel),
        )
        .when_some(submenu_flyout, |this, flyout| this.child(flyout));
    Some(deferred(overlay).with_priority(55).into_any_element())
}

/// The 14px slot on the left will only be reserved if there is at least one checked item in the menu, to prevent the entire menu from shifting to the right when no items are checked.
pub(super) fn menu_has_checked_item(items: &[MenuBarItem]) -> bool {
    items
        .iter()
        .any(|item| matches!(item, MenuBarItem::Action { checked: true, .. }))
}

fn render_top_menu_row(
    menu_index: usize,
    item_index: usize,
    item: &MenuBarItem,
    submenu_open: bool,
    ctx: MenuRenderCtx<'_>,
    cx: &mut Context<MenuBarView>,
) -> AnyElement {
    let d = &ctx.theme.dimensions;
    match item {
        MenuBarItem::Separator => render_separator(menu_index * 100 + item_index, ctx),
        MenuBarItem::Submenu { label, .. } => {
            let transparent = ctx.style.panel_material.background.opacity(0.0);
            div()
                .id(("wb-menubar-submenu", menu_index * 100 + item_index))
                .debug_selector(move || format!("wb-menubar-submenu-{menu_index}-{item_index}"))
                .w_full()
                .h(px(d.menu_item_height))
                .px(px(d.menu_item_padding_x))
                .flex()
                .items_center()
                .gap(px(8.0))
                .rounded(px(d.menu_item_radius))
                .bg(if submenu_open {
                    ctx.style.hover_bg
                } else {
                    transparent
                })
                .cursor_pointer()
                .hover(move |s| s.bg(ctx.style.hover_bg))
                .text_size(px(d.menu_text_size))
                .text_color(ctx.style.text_primary)
                .when(ctx.has_check_column, |this| {
                    this.child(div().size(px(14.0)).flex_shrink_0())
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(label.clone()),
                )
                .child(
                    svg()
                        .path(CHEVRON_RIGHT_ICON)
                        .size(px(12.0))
                        .flex_shrink_0()
                        .text_color(ctx.style.icon),
                )
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.open_submenu(item_index, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_submenu(item_index, cx);
                    cx.stop_propagation();
                }))
                .into_any_element()
        }
        MenuBarItem::Action {
            label,
            shortcut,
            checked,
            requirement,
            ..
        } => {
            let row = render_action_row(
                ActionRowSpec {
                    id: ("wb-menubar-item", menu_index * 100 + item_index),
                    selector: format!("wb-menubar-item-{menu_index}-{item_index}"),
                    label: label.clone(),
                    shortcut: shortcut.clone(),
                    checked: *checked,
                    enabled: requirement.is_satisfied_by(ctx.capabilities),
                },
                ctx,
                cx.listener(move |this, _, window, cx| {
                    let _ = this.activate_item(menu_index, item_index, window, cx);
                }),
            );
            div()
                .id(("wb-menubar-item-wrap", menu_index * 100 + item_index))
                .w_full()
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if *hovered && this.open_submenu_index().is_some() {
                        this.close_submenu(cx);
                    }
                }))
                .child(row)
                .into_any_element()
        }
    }
}

fn render_submenu_row(
    menu_index: usize,
    parent_index: usize,
    sub_index: usize,
    item: &MenuBarItem,
    ctx: MenuRenderCtx<'_>,
    cx: &mut Context<MenuBarView>,
) -> AnyElement {
    let key = menu_index * 10_000 + parent_index * 100 + sub_index;
    match item {
        MenuBarItem::Separator => render_separator(key, ctx),
        MenuBarItem::Action {
            id,
            label,
            shortcut,
            checked,
            requirement,
            ..
        } => render_action_row(
            ActionRowSpec {
                id: ("wb-menubar-subitem", key),
                selector: format!("wb-menubar-subitem-{menu_index}-{parent_index}-{sub_index}"),
                label: label.clone(),
                shortcut: shortcut.clone(),
                checked: *checked,
                enabled: requirement.is_satisfied_by(ctx.capabilities)
                    && id.as_ref() != "menu.file.recent.empty",
            },
            ctx,
            cx.listener(move |this, _, window, cx| {
                let _ = this.activate_submenu_item(menu_index, parent_index, sub_index, window, cx);
            }),
        ),
        MenuBarItem::Submenu { .. } => div().into_any_element(),
    }
}

fn render_separator(id: usize, ctx: MenuRenderCtx<'_>) -> AnyElement {
    let d = &ctx.theme.dimensions;
    div()
        .id(("wb-menubar-sep", id))
        .mx(px(d.menu_separator_margin_x))
        .my(px(d.menu_separator_margin_y))
        .h(px(d.menu_separator_height))
        .bg(ctx.style.panel_material.border)
        .into_any_element()
}

fn render_action_row(
    spec: ActionRowSpec,
    ctx: MenuRenderCtx<'_>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let d = &ctx.theme.dimensions;
    let fg = if spec.enabled {
        ctx.style.text_primary
    } else {
        ctx.style.text_disabled
    };
    let icon_fg = if spec.enabled {
        ctx.style.icon
    } else {
        ctx.style.text_disabled
    };
    let selector = spec.selector;
    div()
        .id(spec.id)
        .debug_selector(move || selector.clone())
        .w_full()
        .h(px(d.menu_item_height))
        .px(px(d.menu_item_padding_x))
        .flex()
        .items_center()
        .gap(px(8.0))
        .rounded(px(d.menu_item_radius))
        .text_size(px(d.menu_text_size))
        .text_color(fg)
        .when(spec.enabled, |this| {
            this.cursor_pointer()
                .hover(move |s| s.bg(ctx.style.hover_bg))
                .on_click(on_click)
        })
        .when(ctx.has_check_column, |this| {
            this.child(
                div()
                    .size(px(14.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(spec.checked, |slot| {
                        slot.child(svg().path(CHECK_ICON).size(px(12.0)).text_color(icon_fg))
                    }),
            )
        })
        .child(div().flex_1().min_w(px(0.0)).truncate().child(spec.label))
        .when_some(spec.shortcut, |this, text| {
            this.child(
                div()
                    .flex_shrink_0()
                    .text_size(px((d.menu_text_size - 1.0).max(10.0)))
                    .text_color(ctx.style.text_disabled)
                    .child(text),
            )
        })
        .into_any_element()
}
