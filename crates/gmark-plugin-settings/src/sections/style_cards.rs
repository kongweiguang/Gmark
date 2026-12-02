// @author kongweiguang

//! Markdown 样式预设卡片网格与排版指标摘要条（从 `markdown_media.rs` 拆出以保持单文件精简）。
//!
//! 卡片直接平铺于 3 列等宽网格中，避免被外层边框容器二次包裹造成卡片套卡片。

use gmark_ui::theme::{SurfaceKind, Theme, ThemeManager, workbench::ResolvedVisualPreferences};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::SettingsI18n;
use crate::state::SettingsView;
use crate::ui::settings_section_heading;

/// 渲染「Markdown 样式预设」3 列扁平网格及当前激活样式的排版指标条。
pub(crate) fn render_markdown_style_block(
    view: &SettingsView,
    title: String,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let styles = cx
        .try_global::<ThemeManager>()
        .map(ThemeManager::available_markdown_styles)
        .unwrap_or_default();
    let active_style = cx
        .try_global::<ThemeManager>()
        .map(|manager| manager.current_markdown_style_id().to_owned())
        .unwrap_or_else(|| view.preferences.markdown_style_id.clone());

    let mut preset_grid = div()
        .id("settings-md-style-grid")
        .w_full()
        .grid()
        .grid_cols(3)
        .gap(px(10.0));

    for preset in styles {
        let is_active = preset.id == active_style;
        let style_id = preset.id.clone();
        let card_id = format!("settings-md-style-{}", preset.id);
        let selector = card_id.clone();
        let origin = if preset.is_builtin {
            i18n.text("badge_builtin")
        } else {
            i18n.text("badge_custom")
        };

        preset_grid = preset_grid.child(
            div()
                .id(SharedString::from(card_id))
                .debug_selector(move || selector.clone())
                .w_full()
                .min_w(px(0.0))
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(if is_active { wb.accent } else { solid.border })
                .bg(if is_active {
                    wb.accent_soft
                } else {
                    solid.background
                })
                .flex()
                .flex_col()
                .gap(px(4.0))
                .cursor_pointer()
                .when(!is_active, |this| {
                    this.hover(move |style| style.bg(wb.control_hover))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.select_markdown_style_id(style_id.clone(), cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(wb.text_primary)
                                .truncate()
                                .child(preset.name),
                        )
                        .when(is_active, |this| {
                            this.child(
                                svg()
                                    .path("icon/ui/check.svg")
                                    .size(px(12.0))
                                    .flex_shrink_0()
                                    .text_color(wb.accent),
                            )
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(wb.text_tertiary)
                        .truncate()
                        .child(format!("{} · {origin}", preset.id)),
                ),
        );
    }

    let md_style = &theme.markdown_style;
    let summary_strip = div()
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .bg(wb.navigation_surface)
        .flex()
        .flex_wrap()
        .gap(px(14.0))
        .text_xs()
        .text_color(wb.text_secondary)
        .child(format!(
            "{}: {:.0}px",
            i18n.text("preview_body_size"),
            md_style.typography.text_size
        ))
        .child(format!(
            "{}: {:.0}px",
            i18n.text("preview_heading_size"),
            md_style.typography.h1.size
        ))
        .child(format!(
            "{}: {:.0}px",
            i18n.text("preview_code_size"),
            md_style.typography.code_size
        ))
        .child(format!(
            "{}: {:.2}",
            i18n.text("preview_line_height"),
            md_style.typography.text_line_height
        ))
        .child(format!(
            "{}: {:.0}px",
            i18n.text("preview_max_width"),
            md_style.layout.content_max_width
        ));

    div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(settings_section_heading(title, None, theme))
        .child(preset_grid)
        .child(summary_strip)
        .into_any_element()
}
