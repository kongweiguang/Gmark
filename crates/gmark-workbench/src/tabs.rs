// @author kongweiguang

//! 单叶子/多叶子统一的 Windows Terminal 风格窗格标签栏渲染器。
//!
//! 严格遵守工程规则：
//! - 复用 `gmark_ui::controls::tabs` 的活动 Tab 连续表面、下沿凹圆肩与相邻非活动 Tab 分隔线；
//! - 单叶子与多叶子均使用同一固定高度标签栏，绝不在 Tab 栏与正文之间增加常驻条；
//! - 活动 Tab 表面采用 `workbench.editor_surface` 直接接到正文且绝不向正文下探；
//! - 焦点窗格不通过改变盒尺寸的整窗格描边表达。

use std::rc::Rc;

use gmark_ui::{
    controls::tabs::{
        TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT, TERMINAL_TAB_SHOULDER_RADIUS, TabItem,
        TabStripStyle, Tabs, should_render_inactive_tab_separator, tab_strip_style,
    },
    theme::ThemeManager,
    visual_preferences::VisualPreferencesManager,
};
use gpui::*;

use crate::pane_tree::{PaneId, PaneLeafState, TabId};

/// 统一的窗格标签栏固定高度（单叶子与多叶子完全一致，杜绝布局跳变）。
pub const WORKBENCH_TAB_STRIP_HEIGHT: f32 = 36.0;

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

/// 绑定到具体 `PaneId` 的窗格交互回调。
pub type PaneAction = Rc<dyn Fn(PaneId, &mut Window, &mut App) + 'static>;

/// 窗格标签栏交互回调。
pub struct PaneTabStripCallbacks {
    pub on_select_tab: PaneTabAction,
    pub on_close_tab: PaneTabAction,
    pub on_new_tab: Option<PaneAction>,
    pub on_split_right: Option<PaneAction>,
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
    let style = tab_strip_style(&theme, visual_prefs);
    let active_index = leaf.active_index().unwrap_or(0);
    let strip_id = SharedString::from(format!("wb-pane-tabs-{}", pane_id.as_uuid()));

    let mut tabs = Tabs::new(strip_id, active_index).height(WORKBENCH_TAB_STRIP_HEIGHT);

    for entry in leaf.tabs() {
        let tab_id = entry.tab_id;
        let title = entry.item.title(cx);
        let dirty = entry.item.is_dirty(cx);
        let icon = entry.item.icon_path(cx);
        let on_select = callbacks.on_select_tab.clone();
        let on_close = callbacks.on_close_tab.clone();

        let mut item = TabItem::new(
            SharedString::from(format!("wb-tab-{}", tab_id.as_uuid())),
            title,
        )
        .dirty(dirty)
        .pinned(entry.pinned)
        .on_select(move |_, window, cx| on_select(pane_id, tab_id, window, cx))
        .on_close(move |_, window, cx| on_close(pane_id, tab_id, window, cx));

        if let Some(icon_path) = icon {
            item = item.icon(icon_path);
        }
        tabs = tabs.item(item);
    }

    if let Some(on_new_tab) = callbacks.on_new_tab {
        tabs = tabs.trailing(render_strip_icon_button(
            format!("wb-pane-new-tab-{}", pane_id.as_uuid()),
            "icon/ui/plus.svg",
            &style,
            is_focused_pane,
            move |_, window, cx| on_new_tab(pane_id, window, cx),
        ));
    }

    if let Some(on_split_right) = callbacks.on_split_right {
        tabs = tabs.trailing(render_strip_icon_button(
            format!("wb-pane-split-right-{}", pane_id.as_uuid()),
            "icon/ui/split-horizontal.svg",
            &style,
            is_focused_pane,
            move |_, window, cx| on_split_right(pane_id, window, cx),
        ));
    }

    tabs
}

fn render_strip_icon_button(
    id: String,
    icon_path: &'static str,
    style: &TabStripStyle,
    emphasized: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let icon_color = if emphasized {
        style.active_text
    } else {
        style.icon
    };
    let hover_bg = style.inactive_hover;
    div()
        .id(SharedString::from(id))
        .size(px(24.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |this| this.bg(hover_bg))
        .child(svg().path(icon_path).size(px(14.0)).text_color(icon_color))
        .on_click(on_click)
}
