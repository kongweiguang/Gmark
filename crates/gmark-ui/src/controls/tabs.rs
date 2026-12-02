// @author kongweiguang

//! Windows Terminal-style continuous active tab strip primitives.
//!
//! 活动 Tab 直接采用与编辑器正文连续一致的 `workbench.editor_surface`，顶部保留圆角，
//! 下沿两侧只在 Tab 栏内部形成向栏底凹入的圆肩；非活动 Tab 与剩余栏统一使用
//! `tab_strip_background`，仅在两个相邻非活动 Tab 之间绘制不参与布局的短竖分隔线，
//! 活动 Tab 相邻边界严禁出现直线或向正文下探。

use gpui::*;

use crate::theme::{
    Theme,
    workbench::{MaterialStyle, ResolvedVisualPreferences, SurfaceKind},
};

/// Shared corner and concave-shoulder radius for both global and pane-local tab strips.
pub const TERMINAL_TAB_SHOULDER_RADIUS: f32 = 8.0;

/// Height of the non-layout vertical divider placed only between adjacent inactive tabs.
pub const TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT: f32 = 16.0;

/// Resolved surface and text tokens for a Windows Terminal-style tab strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabStripStyle {
    pub strip_background: Hsla,
    pub active_surface: Hsla,
    pub inactive_hover: Hsla,
    pub active_text: Hsla,
    pub inactive_text: Hsla,
    pub icon: Hsla,
    pub accent: Hsla,
    pub separator: Hsla,
    pub strip_material: MaterialStyle,
}

/// Resolves tab strip colors from `ThemeColors` and `WorkbenchThemeTokens::material`.
#[must_use]
pub fn tab_strip_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> TabStripStyle {
    let wb = &theme.colors.workbench;
    let strip_material = wb.material(SurfaceKind::Solid, visual_preferences);
    TabStripStyle {
        strip_background: theme.colors.tab_strip_background,
        active_surface: wb.editor_surface,
        inactive_hover: wb.control_hover,
        active_text: wb.text_primary,
        inactive_text: wb.text_secondary,
        icon: wb.icon,
        accent: wb.accent,
        separator: strip_material.border,
        strip_material,
    }
}

/// Returns `true` strictly when tab `index` and its immediate left neighbor are both inactive.
///
/// 活动 Tab 左右两侧永远不出现直线分隔符，避免破坏凹肩向栏底的连续过渡。
#[must_use]
pub const fn should_render_inactive_tab_separator(index: usize, active_index: usize) -> bool {
    index > 0 && index != active_index && index - 1 != active_index
}

/// 使用纯绘制外扩层生成凹圆肩，复刻 Windows Terminal 轮廓而不改变 Tab 布局盒、命中区或向正文下探。
pub fn terminal_tab_shoulder_cutout(
    active_surface: Hsla,
    strip_background: Hsla,
    left: bool,
    selector: String,
) -> Div {
    let circle = div()
        .absolute()
        .bottom_0()
        .size(px(TERMINAL_TAB_SHOULDER_RADIUS * 2.0))
        .rounded_full()
        .bg(strip_background);
    let mut cutout = div()
        .absolute()
        .bottom_0()
        .size(px(TERMINAL_TAB_SHOULDER_RADIUS))
        .overflow_hidden()
        .bg(active_surface)
        .debug_selector(move || selector.clone());
    if left {
        cutout = cutout
            .left(px(-TERMINAL_TAB_SHOULDER_RADIUS))
            .child(circle.right_0());
    } else {
        cutout = cutout
            .right(px(-TERMINAL_TAB_SHOULDER_RADIUS))
            .child(circle.left_0());
    }
    cutout
}

/// 相邻非活动 Tab 之间的短竖分隔线，纯绝对定位绘制，不参与布局宽高与命中计算。
pub fn terminal_inactive_tab_separator(
    color: Hsla,
    left_offset: f32,
    tab_height: f32,
    selector: String,
) -> Div {
    div()
        .absolute()
        .left(px(left_offset))
        .top(px(
            (tab_height - TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT) * 0.5
        ))
        .w(px(1.0))
        .h(px(TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT))
        .bg(color)
        .debug_selector(move || selector.clone())
}
