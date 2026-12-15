// @author kongweiguang

//! 单叶子/多叶子统一的 Windows Terminal 风格窗格标签栏渲染器。
//!
//! 严格遵守工程规则：
//! - 复用 `gmark_ui::controls::tabs` 的活动 Tab 连续表面、下沿凹圆肩与相邻非活动 Tab 分隔线；
//! - 单叶子与多叶子均使用同一固定高度标签栏，绝不在 Tab 栏与正文之间增加常驻条；
//! - 活动 Tab 表面采用 `workbench.editor_surface` 直接接到正文且绝不向正文下探；
//! - 焦点窗格不通过改变盒尺寸的整窗格描边表达；
//! - 标签标题显式声明 `.overflow_hidden().text_ellipsis().line_clamp(1)`（不加 `.whitespace_nowrap()`），
//!   规避 GPUI 0.2.2 在 `WhiteSpace::Nowrap` 下把首轮 `MaxContent` 测量结果错误复用为终值而跳过
//!   `truncate_line` 的缺陷，保证尾部稳定产出真实 `…` 省略号且严格单行。

use std::rc::Rc;

use gmark_ui::{
    controls::{
        tabs::{
            TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT, TERMINAL_TAB_SHOULDER_RADIUS, TabStripStyle,
            should_render_inactive_tab_separator, tab_strip_style, terminal_inactive_tab_separator,
            terminal_tab_shoulder_cutout,
        },
        ui_tooltip,
    },
    theme::ThemeManager,
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::current_i18n;
use crate::overlay::ConflictChooserKind;
use crate::pane_tree::{PaneId, PaneLeafState, TabId};
use crate::tabs_drag::{TabDragPayload, TabDragPreview};

/// 统一的窗格标签栏固定高度（单叶子与多叶子完全一致，杜绝布局跳变）。
pub const WORKBENCH_TAB_STRIP_HEIGHT: f32 = 36.0;

const TAB_MIN_WIDTH: f32 = 104.0;
const TAB_MAX_WIDTH: f32 = 220.0;
const TAB_CLOSE_ICON: &str = "icon/ui/close.svg";
const TAB_NEW_ICON: &str = "icon/ui/plus.svg";
const TAB_SPLIT_ICON: &str = "icon/ui/split.svg";
const TAB_QUICK_OPEN_ICON: &str = "icon/ui/search.svg";
const TAB_FIND_ICON: &str = "icon/ui/sliders.svg";
const TAB_COMMAND_PALETTE_ICON: &str = "icon/ui/code.svg";
/// 标题尾部固定指示位宽度：冲突琥珀点与未保存圆点共用位置，避免状态切换引起标题跳动。
const TAB_INDICATOR_SLOT_WIDTH: f32 = 14.0;

/// 供布局不变量与视觉断言消费的标签栏几何摘要。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneTabStripMetrics {
    pub height: f32,
    pub shoulder_radius: f32,
    pub inactive_separator_height: f32,
    pub active_index: usize,
    pub tab_count: usize,
    pub has_secondary_chrome_bar: bool,
    pub active_surface_matches_editor: bool,
    pub active_surface_protrudes_into_body: bool,
    pub separator_indices: [bool; 8],
}

/// 计算指定叶子窗格的标签栏几何与分隔线不变量摘要。
#[must_use]
pub fn pane_tab_strip_metrics(leaf: &PaneLeafState, cx: &App) -> PaneTabStripMetrics {
    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let style = tab_strip_style(&theme, visual_prefs);
    let active_index = leaf.active_index().unwrap_or(0);
    let mut separator_indices = [false; 8];
    for (index, slot) in separator_indices.iter_mut().enumerate() {
        if index < leaf.len() {
            *slot = should_render_inactive_tab_separator(index, active_index);
        }
    }
    PaneTabStripMetrics {
        height: WORKBENCH_TAB_STRIP_HEIGHT,
        shoulder_radius: TERMINAL_TAB_SHOULDER_RADIUS,
        inactive_separator_height: TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT,
        active_index,
        tab_count: leaf.len(),
        has_secondary_chrome_bar: false,
        active_surface_matches_editor: style.active_surface
            == theme.colors.workbench.editor_surface,
        active_surface_protrudes_into_body: false,
        separator_indices,
    }
}

/// 绑定到具体 `(PaneId, TabId)` 的标签交互回调。
pub type PaneTabAction = Rc<dyn Fn(PaneId, TabId, &mut Window, &mut App) + 'static>;
/// 标签右键上下文菜单回调。
pub type PaneTabContextMenuAction =
    Rc<dyn Fn(PaneId, TabId, Point<Pixels>, &mut Window, &mut App) + 'static>;
/// 标签拖放回调：`(source_pane, tab_id, target_pane, target_index)`。
pub type PaneTabDropAction =
    Rc<dyn Fn(PaneId, TabId, PaneId, Option<usize>, &mut Window, &mut App) + 'static>;

/// 绑定到具体 `PaneId` 的窗格交互回调。
pub type PaneAction = Rc<dyn Fn(PaneId, &mut Window, &mut App) + 'static>;

/// 窗格标签栏交互回调。
pub struct PaneTabStripCallbacks {
    pub on_select_tab: PaneTabAction,
    pub on_open_conflict: Option<PaneTabAction>,
    pub on_close_tab: PaneTabAction,
    pub on_tab_context_menu: Option<PaneTabContextMenuAction>,
    pub on_drop_tab: Option<PaneTabDropAction>,
    pub on_new_tab: Option<PaneAction>,
    pub on_split_right: Option<PaneAction>,
    pub on_quick_open: Option<PaneAction>,
    pub on_find: Option<PaneAction>,
    pub on_command_palette: Option<PaneAction>,
    pub scroll_handle: Option<ScrollHandle>,
}

/// 渲染单个叶子窗格的 Windows Terminal 风格标签栏。
///
/// 无论窗口当前是单叶子还是多叶子分屏，均统一调用本渲染器，确保活动 Tab 与正文连续无缝、
/// 按钮点击精准传递 `(pane_id, tab_id)` 而不依赖全局或焦点状态。
pub fn render_pane_tab_strip(
    pane_id: PaneId,
    leaf: &PaneLeafState,
    is_focused_pane: bool,
    callbacks: PaneTabStripCallbacks,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let strings = current_i18n(cx);
    let style = tab_strip_style(&theme, visual_prefs);
    let active_index = leaf.active_index().unwrap_or(0);
    let inactive_height = (WORKBENCH_TAB_STRIP_HEIGHT - 6.0).max(24.0);
    let text_size = theme.typography.dialog_body_size.clamp(12.0, 13.5);
    let strip_selector = format!("wb-pane-tabs-{}", pane_id.as_uuid());
    let strip_id = SharedString::from(strip_selector.clone());
    let scroll_selector = format!("ui-tabs-scroll-{}", pane_id.as_uuid());
    let scroll_id = SharedString::from(scroll_selector.clone());
    let trailing_selector = format!("wb-pane-tabs-trailing-{}", pane_id.as_uuid());

    let tabs = leaf.tabs().iter().enumerate().map(|(index, entry)| {
        let tab_id = entry.tab_id;
        let title = entry.item.title(cx);
        let tooltip_title = title.clone();
        let dirty = entry.item.is_dirty(cx);
        let conflict = crate::workbench::conflict_entry::observe_item_conflict(&entry.item, cx);
        let conflict_kind = conflict.as_ref().map(|snapshot| snapshot.kind);
        let icon = entry.item.icon_path(cx);
        let active = index == active_index;
        let show_separator = should_render_inactive_tab_separator(index, active_index);
        let leading_color = if entry.pinned {
            style.accent
        } else if active && !is_focused_pane {
            style.inactive_text
        } else {
            style.icon
        };
        let tab_width = estimate_tab_width(title.as_ref(), icon.is_some(), text_size);
        let on_select = callbacks.on_select_tab.clone();
        let on_open_conflict = callbacks.on_open_conflict.clone();
        let on_close = callbacks.on_close_tab.clone();
        let on_middle_close = callbacks.on_close_tab.clone();
        let on_context = callbacks.on_tab_context_menu.clone();
        let on_drop_tab = callbacks.on_drop_tab.clone();
        let drag_payload = TabDragPayload {
            source_pane: pane_id,
            tab_id,
            title: title.clone(),
        };
        let drop_hover_bg = style.inactive_hover;

        div()
            .id(SharedString::from(format!("wb-tab-{}", tab_id.as_uuid())))
            .debug_selector(move || format!("ui-tab-{index}"))
            // 宽容器按估算宽度自然展示，多标签时允许等比收缩至 TAB_MIN_WIDTH（104px），
            // 保留 18px 关闭按钮并优雅省略文件名；超过最小宽后由横向滚动自动把活动标签滚入视口。
            .w(px(tab_width))
            .min_w(px(TAB_MIN_WIDTH))
            .max_w(px(TAB_MAX_WIDTH))
            .flex_shrink(1.0)
            .h(px(inactive_height))
            .when(active, |this| this.h_full())
            .mx(px(2.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(7.0))
            .relative()
            .cursor_pointer()
            .tooltip(move |_window, cx| ui_tooltip(tooltip_title.clone(), cx))
            .bg(if active {
                style.active_surface
            } else {
                style.strip_background
            })
            .when(show_separator, |this| {
                this.child(terminal_inactive_tab_separator(
                    style.separator,
                    -2.0,
                    inactive_height,
                    format!("ui-tab-inactive-separator-{index}"),
                ))
            })
            .when(active, |this| {
                this.rounded_t(px(TERMINAL_TAB_SHOULDER_RADIUS))
                    .when(is_focused_pane, |tab| {
                        // 焦点窗格活动 Tab 顶部叠加 2px 柔和强调线，纯绝对定位不改变盒尺寸且不触碰正文。
                        tab.child(
                            div()
                                .id(("ui-tab-focus-accent", index))
                                .debug_selector(move || format!("ui-tab-focus-accent-{index}"))
                                .absolute()
                                .top_0()
                                .left(px(TERMINAL_TAB_SHOULDER_RADIUS))
                                .right(px(TERMINAL_TAB_SHOULDER_RADIUS))
                                .h(px(2.0))
                                .rounded_b(px(2.0))
                                .bg(style.accent),
                        )
                    })
                    .child(terminal_tab_shoulder_cutout(
                        style.active_surface,
                        style.strip_background,
                        true,
                        format!("ui-tab-active-shoulder-left-{index}"),
                    ))
                    .child(terminal_tab_shoulder_cutout(
                        style.active_surface,
                        style.strip_background,
                        false,
                        format!("ui-tab-active-shoulder-right-{index}"),
                    ))
            })
            .hover(move |s| {
                s.bg(if active {
                    style.active_surface
                } else {
                    style.inactive_hover
                })
            })
            .when_some(icon, |this, path| {
                this.child(
                    div()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(svg().path(path).size(px(13.0)).text_color(leading_color)),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!(
                        "wb-tab-title-{}",
                        tab_id.as_uuid()
                    )))
                    .debug_selector(move || format!("ui-tab-title-{index}"))
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .line_clamp(1)
                    .text_left()
                    .text_size(px(text_size))
                    .when(active && is_focused_pane, |el| {
                        el.font_weight(FontWeight::MEDIUM)
                    })
                    .text_color(if active && is_focused_pane {
                        style.active_text
                    } else {
                        style.inactive_text
                    })
                    .child(title),
            )
            .child({
                let slot_selector = format!("ui-tab-conflict-{index}");
                let dot_selector = format!("ui-tab-conflict-dot-{index}");
                if let Some(kind) = conflict_kind {
                    let tip = SharedString::from(match kind {
                        ConflictChooserKind::Modified => {
                            strings.shell.conflict_tab_modified_tooltip.clone()
                        }
                        ConflictChooserKind::Deleted => {
                            strings.shell.conflict_tab_deleted_tooltip.clone()
                        }
                    });
                    let tooltip = tip.clone();
                    let aria = tip.clone();
                    let mut slot = div()
                        .id(("ui-tab-conflict", index))
                        .debug_selector(move || slot_selector.clone())
                        .role(Role::Button)
                        .aria_label(aria)
                        .size(px(TAB_INDICATOR_SLOT_WIDTH))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(style.inactive_hover))
                        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx));
                    if let Some(on_open) = on_open_conflict {
                        slot = slot.on_click(move |_, window, cx| {
                            on_open(pane_id, tab_id, window, cx);
                            cx.stop_propagation();
                        });
                    }
                    slot.child(
                        div()
                            .debug_selector(move || dot_selector.clone())
                            .size(px(6.0))
                            .rounded_full()
                            .bg(theme.colors.workbench.warning),
                    )
                    .into_any_element()
                } else {
                    div()
                        .size(px(TAB_INDICATOR_SLOT_WIDTH))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(dirty, |this| {
                            this.child(div().size(px(6.0)).rounded_full().bg(style.accent))
                        })
                        .into_any_element()
                }
            })
            .child(
                div()
                    .id(("ui-tab-close", index))
                    .debug_selector(move || format!("ui-tab-close-{index}"))
                    .size(px(18.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .hover(move |s| s.bg(style.inactive_hover))
                    .cursor_pointer()
                    .child(
                        svg()
                            .path(TAB_CLOSE_ICON)
                            .size(px(13.0))
                            .text_color(style.icon),
                    )
                    .on_click(move |_, window, cx| {
                        on_close(pane_id, tab_id, window, cx);
                        cx.stop_propagation();
                    }),
            )
            .on_click(move |_, window, cx| on_select(pane_id, tab_id, window, cx))
            .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                on_middle_close(pane_id, tab_id, window, cx);
                cx.stop_propagation();
            })
            .when_some(on_context, |this, on_ctx| {
                this.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    on_ctx(pane_id, tab_id, event.position, window, cx);
                    cx.stop_propagation();
                })
            })
            .on_drag(drag_payload, |payload, _, _, cx| {
                cx.new(|_| TabDragPreview {
                    title: payload.title.clone(),
                })
            })
            .drag_over::<TabDragPayload>(move |s, _, _, _| s.bg(drop_hover_bg))
            .when_some(on_drop_tab, |this, on_drop| {
                this.on_drop::<TabDragPayload>(move |payload, window, cx| {
                    on_drop(
                        payload.source_pane,
                        payload.tab_id,
                        pane_id,
                        Some(index),
                        window,
                        cx,
                    );
                })
            })
    });

    let mut trailing: Vec<AnyElement> = Vec::new();
    if let Some(on_new_tab) = callbacks.on_new_tab {
        trailing.push(render_strip_icon_button(
            format!("wb-pane-new-tab-{}", pane_id.as_uuid()),
            TAB_NEW_ICON,
            SharedString::from(strings.menu_new_tab.clone()),
            &style,
            is_focused_pane,
            move |_, window, cx| on_new_tab(pane_id, window, cx),
        ));
    }
    if let Some(on_split_right) = callbacks.on_split_right {
        trailing.push(render_strip_icon_button(
            format!("wb-pane-split-right-{}", pane_id.as_uuid()),
            TAB_SPLIT_ICON,
            SharedString::from(strings.preferences_shortcut_split_right.clone()),
            &style,
            is_focused_pane,
            move |_, window, cx| on_split_right(pane_id, window, cx),
        ));
    }
    if let Some(on_quick_open) = callbacks.on_quick_open {
        trailing.push(render_strip_icon_button(
            format!("wb-pane-quick-open-{}", pane_id.as_uuid()),
            TAB_QUICK_OPEN_ICON,
            SharedString::from(strings.quick_open_title.clone()),
            &style,
            is_focused_pane,
            move |_, window, cx| on_quick_open(pane_id, window, cx),
        ));
    }
    if let Some(on_find) = callbacks.on_find {
        trailing.push(render_strip_icon_button(
            format!("wb-pane-find-{}", pane_id.as_uuid()),
            TAB_FIND_ICON,
            SharedString::from(strings.preferences_shortcut_find_in_document.clone()),
            &style,
            is_focused_pane,
            move |_, window, cx| on_find(pane_id, window, cx),
        ));
    }
    if let Some(on_command_palette) = callbacks.on_command_palette {
        trailing.push(render_strip_icon_button(
            format!("wb-pane-command-palette-{}", pane_id.as_uuid()),
            TAB_COMMAND_PALETTE_ICON,
            SharedString::from(strings.command_palette_title.clone()),
            &style,
            is_focused_pane,
            move |_, window, cx| on_command_palette(pane_id, window, cx),
        ));
    }

    let on_drop_strip = callbacks.on_drop_tab.clone();
    let strip_drop_bg = style.inactive_hover;
    div()
        .id(strip_id)
        .debug_selector(move || strip_selector.clone())
        .w_full()
        .min_w(px(0.0))
        .h(px(WORKBENCH_TAB_STRIP_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .overflow_hidden()
        .bg(style.strip_background)
        .child(
            div()
                .id(scroll_id)
                .debug_selector(move || scroll_selector.clone())
                .when_some(callbacks.scroll_handle, |this, handle| {
                    this.track_scroll(&handle)
                })
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .flex()
                .items_end()
                .overflow_x_scroll()
                .drag_over::<TabDragPayload>(move |s, _, _, _| s.bg(strip_drop_bg))
                .when_some(on_drop_strip, |this, on_drop| {
                    this.on_drop::<TabDragPayload>(move |payload, window, cx| {
                        on_drop(
                            payload.source_pane,
                            payload.tab_id,
                            pane_id,
                            None,
                            window,
                            cx,
                        );
                    })
                })
                .children(tabs),
        )
        .when(!trailing.is_empty(), |this| {
            this.child(
                div()
                    .debug_selector(move || trailing_selector.clone())
                    .h_full()
                    .px(px(4.0))
                    .gap(px(2.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .bg(style.strip_background)
                    .border_l(px(theme.dimensions.dialog_border_width))
                    .border_color(style.strip_material.border)
                    .children(trailing),
            )
        })
}

/// 为标签估算确定宽度并钳制到 `[TAB_MIN_WIDTH, TAB_MAX_WIDTH]`，
/// 使 GPUI 在首轮布局即获得明确可用宽度以触发像素级省略号截断。
fn estimate_tab_width(title: &str, has_icon: bool, text_size: f32) -> f32 {
    let char_width = title
        .chars()
        .map(|ch| {
            if ch.is_ascii() {
                text_size * 0.62
            } else {
                text_size * 1.05
            }
        })
        .sum::<f32>();
    let chrome_width =
        20.0 + if has_icon { 23.0 } else { 0.0 } + TAB_INDICATOR_SLOT_WIDTH + 25.0 + 8.0;
    (char_width + chrome_width).clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH)
}

fn render_strip_icon_button(
    id: String,
    icon_path: &'static str,
    tooltip: SharedString,
    style: &TabStripStyle,
    emphasized: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let icon_color = if emphasized {
        style.active_text
    } else {
        style.icon
    };
    let hover_bg = style.inactive_hover;
    let button_selector = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || button_selector.clone())
        .size(px(24.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |this| this.bg(hover_bg))
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .child(svg().path(icon_path).size(px(14.0)).text_color(icon_color))
        .on_click(on_click)
        .into_any_element()
}
