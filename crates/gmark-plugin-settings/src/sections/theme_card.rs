// @author kongweiguang

//! 主题色板预览卡片渲染辅助，独立拆分以保持 `appearance.rs` 精简清晰。
//!
//! 卡片直接平铺于 2 列等宽网格（`w_full()`），避免被外层边框容器二次包裹造成卡片套卡片。

use gmark_ui::theme::{
    SurfaceKind, Theme, ThemeFamily, ThemePackAppearance, workbench::ResolvedVisualPreferences,
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::SettingsI18n;
use crate::model::ThemePreviewSwatch;
use crate::state::SettingsView;

/// 主题卡片渲染所需的上下文快照。
pub(crate) struct ThemeCardRenderCtx<'a> {
    pub(crate) resolved_appearance: ThemePackAppearance,
    pub(crate) is_active: bool,
    pub(crate) theme: &'a Theme,
    pub(crate) visual_prefs: ResolvedVisualPreferences,
    pub(crate) i18n: &'a SettingsI18n,
}

/// 渲染单个按调色板家族合并的主题色板卡片（预览随生效明暗极性自动切换，点击绝不改写明暗模式）。
pub(crate) fn render_theme_swatch_card(
    view: &SettingsView,
    family: ThemeFamily,
    ctx: ThemeCardRenderCtx<'_>,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let ThemeCardRenderCtx {
        resolved_appearance,
        is_active,
        theme,
        visual_prefs,
        i18n,
    } = ctx;
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let swatch = family
        .resolve_variant(resolved_appearance)
        .map(|summary| view.preview_swatch(summary, cx))
        .unwrap_or(ThemePreviewSwatch {
            background: wb.editor_surface,
            surface: wb.navigation_surface,
            border: wb.border_subtle,
            text: wb.text_primary,
            accent: wb.accent,
        });
    let card_id = format!("settings-theme-card-{}", family.id);
    let selector = card_id.clone();
    let badge_text = family_badge_label(&family, i18n);
    let badge_selector = (family.is_builtin && family.id == "gmark")
        .then(|| "settings-theme-badge-default".to_owned());
    let click_family = family.clone();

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
                this.select_theme_family(&click_family, cx);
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
                        .child(family.name),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .when_some(badge_text, |this, label| {
                            let badge = div()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(wb.control_surface)
                                .text_xs()
                                .text_color(wb.text_tertiary)
                                .child(label);
                            this.child(match badge_selector {
                                Some(sel) => badge.debug_selector(move || sel.clone()),
                                None => badge,
                            })
                        })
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

/// `Gmark` 第一方默认族展示克制的 `默认`/`Default` 轻徽标；其余双极性内置族不显示冗余标签；
/// 单极性族显示 `仅深色`/`仅浅色` 轻徽标，用户族显示 `自定义`。
fn family_badge_label(family: &ThemeFamily, i18n: &SettingsI18n) -> Option<String> {
    if family.is_builtin {
        if family.id == "gmark" {
            Some(i18n.text("badge_default"))
        } else if family.is_dual_polarity() {
            None
        } else if family.dark.is_some() {
            Some(i18n.text("badge_dark_only"))
        } else {
            Some(i18n.text("badge_light_only"))
        }
    } else if family.is_dual_polarity() {
        Some(i18n.text("badge_custom"))
    } else {
        let polarity = if family.dark.is_some() {
            i18n.text("badge_dark_only")
        } else {
            i18n.text("badge_light_only")
        };
        Some(format!("{polarity} · {}", i18n.text("badge_custom")))
    }
}
