// @author kongweiguang

//! 主题色板预览卡片渲染辅助，独立拆分以保持 `appearance.rs` 精简清晰。
//!
//! 卡片直接平铺于 2 列等宽网格（`w_full()`），避免被外层边框容器二次包裹造成卡片套卡片。

use gmark_ui::theme::{
    SurfaceKind, Theme, ThemePackAppearance, ThemeSummary, workbench::ResolvedVisualPreferences,
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::SettingsI18n;
use crate::state::SettingsView;

/// 渲染单个可视化主题色板卡片（含迷你双栏预览、当前选中勾选与明暗/来源标识）。
pub(crate) fn render_theme_swatch_card(
    view: &SettingsView,
    summary: ThemeSummary,
    is_active: bool,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let swatch = view.preview_swatch(&summary);
    let card_id = format!("settings-theme-card-{}", summary.id);
    let selector = card_id.clone();
    let badge_polarity = match summary.appearance {
        ThemePackAppearance::Light => i18n.text("badge_light"),
        ThemePackAppearance::Dark => i18n.text("badge_dark"),
    };
    let badge_origin = if summary.is_builtin {
        i18n.text("badge_builtin")
    } else {
        i18n.text("badge_custom")
    };
    let click_summary = summary.clone();

    div()
        .id(SharedString::from(card_id))
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w(px(0.0))
        .p(px(10.0))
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
        .gap(px(8.0))
        .cursor_pointer()
        .when(!is_active, |this| {
            this.hover(move |style| style.bg(wb.control_hover))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _window, cx| {
                this.select_theme_id(&click_summary, cx);
                cx.stop_propagation();
            }),
        )
        .child(
            div()
                .w_full()
                .h(px(44.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(swatch.border)
                .bg(swatch.background)
                .flex()
                .overflow_hidden()
                .child(
                    div()
                        .w(px(48.0))
                        .h_full()
                        .bg(swatch.surface)
                        .border_r_1()
                        .border_color(swatch.border)
                        .p(px(6.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(div().w_full().h(px(4.0)).rounded(px(2.0)).bg(swatch.accent))
                        .child(
                            div()
                                .w(px(22.0))
                                .h(px(3.0))
                                .rounded(px(2.0))
                                .bg(swatch.text.opacity(0.4)),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .p(px(8.0))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .w(px(88.0))
                                .h(px(4.0))
                                .rounded(px(2.0))
                                .bg(swatch.text.opacity(0.85)),
                        )
                        .child(
                            div()
                                .w(px(60.0))
                                .h(px(3.0))
                                .rounded(px(2.0))
                                .bg(swatch.accent.opacity(0.85)),
                        ),
                ),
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
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(wb.text_primary)
                        .truncate()
                        .child(summary.name),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(wb.text_tertiary)
                                .child(format!("{badge_polarity} · {badge_origin}")),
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
                ),
        )
        .into_any_element()
}
