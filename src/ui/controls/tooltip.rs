// @author kongweiguang

//! Shared visual treatment for icon-only control tooltips.

use gpui::*;

use crate::ui::theme::{ThemeManager, workbench::SurfaceKind};
use crate::ui::visual_preferences::VisualPreferencesManager;

struct UiTooltip {
    label: SharedString,
}

impl Render for UiTooltip {
    /// 统一通过 `WorkbenchThemeTokens::material` 解析材质，使 Tooltip 自动响应高对比度与降透明度。
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current();
        let wb = &theme.colors.workbench;
        let visual_preferences = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let material = wb.material(SurfaceKind::Elevated, visual_preferences);
        let tooltip = div()
            .id("ui-tooltip")
            .debug_selector(|| "ui-tooltip".to_owned())
            .max_w(px(280.0))
            .px(px(8.0))
            .py(px(5.0))
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .rounded(px(6.0))
            .border(px(theme.dimensions.dialog_border_width))
            .border_color(material.border)
            .bg(material.background)
            .text_size(px((theme.dimensions.menu_text_size - 1.0).max(10.0)))
            .text_color(wb.text_primary)
            .child(self.label.clone());
        if visual_preferences.high_contrast {
            tooltip
        } else {
            tooltip.shadow_md()
        }
    }
}

/// GPUI owns hover delay and viewport placement; the view only owns Gmark's
/// restrained visual treatment so every icon-only control is consistent.
pub(crate) fn ui_tooltip(label: impl Into<SharedString>, cx: &mut App) -> AnyView {
    let label = label.into();
    cx.new(|_| UiTooltip { label }).into()
}
