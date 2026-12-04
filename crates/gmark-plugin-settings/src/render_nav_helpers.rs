// @author kongweiguang

//! 导航分组标题与颜色计算独立于主画布布局，保持渲染文件可维护。
use crate::i18n::SettingsI18n;
use crate::model::SettingsNavGroup;
use gmark_ui::theme::Theme;
use gpui::*;

/// 浅色模式下左侧导航栏沿用编辑画布底色，使活动「设置」标签底边无缝衔接内容区。
pub(crate) fn nav_rail_background(theme: &Theme) -> Hsla {
    let wb = &theme.colors.workbench;
    if wb.editor_surface.l > 0.5 {
        wb.editor_surface
    } else {
        wb.navigation_surface
    }
}

/// 渲染 `11px` 弱化导航分组标题（参考 Kerminal 侧栏分组视觉规范）。
pub(crate) fn render_nav_group_heading(
    group: SettingsNavGroup,
    is_first: bool,
    theme: &Theme,
    i18n: &SettingsI18n,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let group_id = format!("settings-nav-group-{}", group.id_slug());
    let selector = group_id.clone();

    div()
        .id(SharedString::from(group_id))
        .debug_selector(move || selector.clone())
        .w_full()
        .px(px(10.0))
        .pt(if is_first { px(2.0) } else { px(12.0) })
        .pb(px(3.0))
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(wb.text_tertiary)
        .child(i18n.text(group.label_key()))
        .into_any_element()
}
