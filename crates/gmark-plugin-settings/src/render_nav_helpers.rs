// @author kongweiguang

//! Navigation group titles and color computation are kept independent of the main canvas layout, keeping the render file maintainable.
use crate::i18n::SettingsI18n;
use crate::model::SettingsNavGroup;
use gmark_ui::theme::Theme;
use gpui::*;

/// In light mode the left navigation rail reuses the editor canvas background so the active "Settings" tab's bottom edge seamlessly joins the content area.
pub(crate) fn nav_rail_background(theme: &Theme) -> Hsla {
    let wb = &theme.colors.workbench;
    if wb.editor_surface.l > 0.5 {
        wb.editor_surface
    } else {
        wb.navigation_surface
    }
}

/// Renders the `11px` de-emphasized navigation group title (following Kerminal sidebar group visual guidelines).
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
        .pt(if is_first { px(2.0) } else { px(8.0) })
        .pb(px(2.0))
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(wb.text_tertiary)
        .child(i18n.text(group.label_key()))
        .into_any_element()
}
