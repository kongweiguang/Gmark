// @author kongweiguang

//! Editor font family and ordered fallback chain management UI (chips ordering, async system font picker, alias direct matching, and mixed-script live preview).

use std::collections::HashSet;

use gmark_application::settings::EditorFontStack;
use gmark_ui::{
    controls::ui_tooltip,
    text::resolve_gpui_font_stack,
    theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};
use gpui_kit::component::scroll::ScrollableElement as _;

use crate::i18n::SettingsI18n;
use crate::state::SettingsView;

const PICKER_ROW_HEIGHT: f32 = 28.0;
const PICKER_LIST_MAX_HEIGHT: f32 = 196.0;
const GENERIC_FONT_FAMILIES: [&str; 3] = ["monospace", "sans-serif", "serif"];

/// Renders the font family input row, ordered fallback chain chips strip, optional system font picker panel, and live mixed-script preview strip.
pub(crate) fn render_font_family_section(
    view: &SettingsView,
    label_font: String,
    desc_font: String,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let raw_font = &view.preferences.editor_font_family;
    let stack = EditorFontStack::parse(raw_font);
    let clear_tip: SharedString = i18n.text("font_stack_clear").into();

    let input_host = div()
        .w(px(300.0))
        .max_w_full()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(view.font_family_input.clone()),
        )
        .when(!raw_font.trim().is_empty(), |row| {
            row.child(
                div()
                    .id("settings-font-stack-clear")
                    .debug_selector(|| "settings-font-stack-clear".to_owned())
                    .flex_shrink_0()
                    .p(px(2.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(wb.control_hover))
                    .tooltip(move |_, cx| ui_tooltip(clear_tip.clone(), cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.clear_font_stack(cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        svg()
                            .path("icon/ui/close.svg")
                            .size(px(12.0))
                            .text_color(wb.icon),
                    ),
            )
        });

    let top_row = div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(14.0))
        .child(
            div()
                .flex_1()
                .min_w(px(180.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    svg()
                        .path("icon/ui/type.svg")
                        .size(px(15.0))
                        .flex_shrink_0()
                        .text_color(wb.icon),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(wb.text_primary)
                                .child(label_font),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(wb.text_secondary)
                                .child(desc_font),
                        ),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .max_w_full()
                .min_w(px(0.0))
                .child(input_host),
        );

    div()
        .id("settings-row-font-family")
        .debug_selector(|| "settings-row-font-family".to_owned())
        .w_full()
        .min_w(px(0.0))
        .px(px(14.0))
        .py(px(11.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(top_row)
        .child(render_chips_strip(view, &stack, theme, vp, i18n, cx))
        .when(view.font_picker_open, |col| {
            col.child(render_picker_panel(view, &stack, theme, vp, i18n, cx))
        })
        .child(render_preview_bar(raw_font, theme, vp, i18n))
        .into_any_element()
}

fn render_chips_strip(
    view: &SettingsView,
    stack: &EditorFontStack,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, vp);
    let entries = stack.entries();
    let total = entries.len();
    let primary_badge = i18n.text("font_stack_primary_badge");
    let fallback_badge: SharedString = i18n.text("font_stack_fallback_badge").into();
    let not_found_hint: SharedString = i18n.text("font_stack_not_found_hint").into();
    let ts = cx.text_system();

    let mut strip = div()
        .id("settings-font-stack-chips")
        .debug_selector(|| "settings-font-stack-chips".to_owned())
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0));

    for (idx, family) in entries.iter().enumerate() {
        let is_primary = idx == 0;
        let is_missing = !EditorFontStack::is_mapped_generic_keyword(family)
            && (EditorFontStack::is_generic_keyword(family)
                || !view.has_font_family_cached(family, ts));
        let chip_id = format!("settings-font-chip-{idx}");
        let chip_sel = chip_id.clone();
        let badge_text = if is_primary {
            format!("1 {primary_badge}")
        } else {
            (idx + 1).to_string()
        };
        let badge_tip = if is_primary {
            SharedString::from(primary_badge.clone())
        } else {
            fallback_badge.clone()
        };
        let missing_tip = not_found_hint.clone();

        strip = strip.child(
            div()
                .id(SharedString::from(chip_id))
                .debug_selector(move || chip_sel.clone())
                .max_w_full()
                .min_w(px(0.0))
                .px(px(6.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(if is_primary {
                    wb.accent.opacity(0.35)
                } else {
                    solid.border
                })
                .bg(wb.control_surface)
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    div()
                        .id(SharedString::from(format!("settings-font-badge-{idx}")))
                        .flex_shrink_0()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(if is_primary {
                            wb.accent.opacity(0.14)
                        } else {
                            wb.control_hover
                        })
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if is_primary {
                            wb.accent
                        } else {
                            wb.text_secondary
                        })
                        .tooltip(move |_, cx| ui_tooltip(badge_tip.clone(), cx))
                        .child(badge_text),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_xs()
                        .text_color(wb.text_primary)
                        .child(family.clone()),
                )
                .when(is_missing, |row| {
                    let mid = format!("settings-font-missing-{idx}");
                    let msel = mid.clone();
                    row.child(
                        div()
                            .id(SharedString::from(mid))
                            .debug_selector(move || msel.clone())
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .tooltip(move |_, cx| ui_tooltip(missing_tip.clone(), cx))
                            .child(
                                svg()
                                    .path("icon/ui/triangle-alert.svg")
                                    .size(px(12.0))
                                    .text_color(wb.warning),
                            ),
                    )
                })
                .child(chip_btn(
                    format!("settings-font-chip-move-left-{idx}"),
                    "icon/ui/arrow-left.svg",
                    idx > 0,
                    wb,
                    cx.listener(move |this, _, _, cx| {
                        this.move_font_in_stack(idx, -1, cx);
                        cx.stop_propagation();
                    }),
                ))
                .child(chip_btn(
                    format!("settings-font-chip-move-right-{idx}"),
                    "icon/ui/arrow-right.svg",
                    idx + 1 < total,
                    wb,
                    cx.listener(move |this, _, _, cx| {
                        this.move_font_in_stack(idx, 1, cx);
                        cx.stop_propagation();
                    }),
                ))
                .child(chip_btn(
                    format!("settings-font-chip-remove-{idx}"),
                    "icon/ui/close.svg",
                    true,
                    wb,
                    cx.listener(move |this, _, _, cx| {
                        this.remove_font_from_stack(idx, cx);
                        cx.stop_propagation();
                    }),
                )),
        );
    }

    let open = view.font_picker_open;
    strip
        .child(
            div()
                .id("settings-font-stack-add")
                .debug_selector(|| "settings-font-stack-add".to_owned())
                .flex_shrink_0()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(if open { wb.accent } else { solid.border })
                .bg(if open {
                    wb.accent_soft
                } else {
                    wb.control_surface
                })
                .flex()
                .items_center()
                .gap(px(4.0))
                .cursor_pointer()
                .when(!open, |el| el.hover(move |s| s.bg(wb.control_hover)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, w, cx| {
                        this.toggle_font_picker(w, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    svg()
                        .path("icon/ui/plus.svg")
                        .size(px(12.0))
                        .text_color(if open { wb.accent } else { wb.icon }),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if open { wb.accent } else { wb.text_secondary })
                        .child(i18n.text("font_stack_add")),
                ),
        )
        .into_any_element()
}

fn render_preview_bar(
    raw_font: &str,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, vp);
    let spec = resolve_gpui_font_stack(raw_font);
    let fallbacks = spec
        .fallbacks
        .unwrap_or_else(|| FontFallbacks::from_fonts(Vec::new()));
    div()
        .id("settings-font-preview")
        .debug_selector(|| "settings-font-preview".to_owned())
        .w_full()
        .min_w(px(0.0))
        .px(px(10.0))
        .py(px(7.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(solid.border)
        .bg(wb.editor_surface)
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap(px(8.0))
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(wb.text_tertiary)
                .child(i18n.text("font_stack_preview_label")),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(160.0))
                .text_sm()
                .text_color(wb.text_primary)
                .when_some(spec.family, |el, f| el.font_family(f))
                .font_fallbacks(fallbacks)
                .child(i18n.text("font_stack_preview_sample")),
        )
        .into_any_element()
}

fn chip_btn(
    id: String,
    icon: &'static str,
    enabled: bool,
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let sel = id.clone();
    let hover = wb.control_hover;
    div()
        .id(SharedString::from(id))
        .debug_selector(move || sel.clone())
        .flex_shrink_0()
        .size(px(18.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_mouse_down(MouseButton::Left, on_click)
        })
        .child(svg().path(icon).size(px(11.0)).text_color(if enabled {
            wb.icon
        } else {
            wb.text_tertiary
        }))
        .into_any_element()
}

fn render_picker_panel(
    view: &SettingsView,
    stack: &EditorFontStack,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let elevated = wb.material(SurfaceKind::Elevated, vp);
    let solid = wb.material(SurfaceKind::Solid, vp);
    let trimmed = view.font_picker_query.trim();
    let needle = trimmed.to_ascii_lowercase();
    let in_stack = |n: &str| stack.entries().iter().any(|e| e.eq_ignore_ascii_case(n));

    let generics: Vec<&'static str> = GENERIC_FONT_FAMILIES
        .into_iter()
        .filter(|kw| needle.is_empty() || kw.contains(&needle))
        .collect();
    let installed: Vec<SharedString> = view
        .installed_fonts_cache
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|n| needle.is_empty() || n.to_ascii_lowercase().contains(&needle))
        .cloned()
        .collect();
    let ts = cx.text_system();
    let listed = generics.iter().any(|kw| kw.eq_ignore_ascii_case(trimmed))
        || installed.iter().any(|n| n.eq_ignore_ascii_case(trimmed));
    let resolved_alias = (!trimmed.is_empty()
        && !listed
        && !EditorFontStack::is_generic_keyword(trimmed)
        && !view.has_font_family_cached("__gmark_nonexistent_font_probe__", ts)
        && view.has_font_family_cached(trimmed, ts))
    .then(|| SharedString::from(trimmed.to_owned()));
    let active_fonts: HashSet<String> = stack
        .entries()
        .iter()
        .map(|e| e.to_ascii_lowercase())
        .collect();
    let is_loading = view.installed_fonts_loading && view.installed_fonts_cache.is_none();
    let is_empty =
        !is_loading && generics.is_empty() && installed.is_empty() && resolved_alias.is_none();

    let search_bar = div()
        .w_full()
        .min_w(px(0.0))
        .px(px(8.0))
        .pt(px(8.0))
        .pb(px(6.0))
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(view.font_picker_search_input.clone()),
                )
                .when(!view.font_picker_query.is_empty(), |row| {
                    row.child(
                        div()
                            .id("settings-font-picker-clear")
                            .flex_shrink_0()
                            .p(px(2.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(wb.control_hover))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.font_picker_query.clear();
                                    this.font_picker_scroll_handle
                                        .scroll_to_item(0, ScrollStrategy::Top);
                                    this.font_picker_search_input
                                        .update(cx, |i, cx| i.set_text_silent("", cx));
                                    cx.notify();
                                    cx.stop_propagation();
                                }),
                            )
                            .child(
                                svg()
                                    .path("icon/ui/close.svg")
                                    .size(px(11.0))
                                    .text_color(wb.icon),
                            ),
                    )
                }),
        );

    let mut body = div()
        .w_full()
        .min_w(px(0.0))
        .px(px(8.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0));
    if is_empty {
        body = body.child(
            div()
                .id("settings-font-picker-scroll")
                .debug_selector(|| "settings-font-picker-scroll".to_owned())
                .w_full()
                .min_w(px(0.0))
                .py(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(wb.text_tertiary)
                .child(i18n.text("font_stack_empty_results")),
        );
    } else {
        if !generics.is_empty() {
            let mut pills = div()
                .w_full()
                .min_w(px(0.0))
                .flex()
                .flex_wrap()
                .gap(px(6.0));
            for kw in generics {
                let added = in_stack(kw);
                let pid = format!("settings-font-picker-generic-{kw}");
                let psel = pid.clone();
                pills = pills.child(
                    div()
                        .id(SharedString::from(pid))
                        .debug_selector(move || psel.clone())
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(if added {
                            wb.accent.opacity(0.35)
                        } else {
                            solid.border
                        })
                        .bg(if added {
                            wb.accent_soft
                        } else {
                            wb.control_surface
                        })
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .cursor_pointer()
                        .when(!added, |el| el.hover(move |s| s.bg(wb.control_hover)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.toggle_font_in_stack(kw, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .when(added, |r| {
                            r.child(
                                svg()
                                    .path("icon/ui/check.svg")
                                    .size(px(11.0))
                                    .text_color(wb.accent),
                            )
                        })
                        .child(
                            div()
                                .text_xs()
                                .text_color(if added { wb.accent } else { wb.text_primary })
                                .child(kw),
                        ),
                );
            }
            body = body.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(wb.text_tertiary)
                            .child(i18n.text("font_stack_generic_group")),
                    )
                    .child(pills),
            );
        }
        if let Some(alias) = resolved_alias {
            let added = in_stack(alias.as_ref());
            let click = alias.clone();
            body = body.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(wb.text_tertiary)
                            .child(i18n.text("font_stack_resolved_alias_group")),
                    )
                    .child(
                        div()
                            .id("settings-font-picker-resolved-alias")
                            .debug_selector(|| "settings-font-picker-resolved-alias".to_owned())
                            .w_full()
                            .min_w(px(0.0))
                            .h(px(PICKER_ROW_HEIGHT))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .bg(if added {
                                wb.accent_soft
                            } else {
                                elevated.background.opacity(0.0)
                            })
                            .when(!added, |el| el.hover(move |s| s.bg(wb.control_hover)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_font_in_stack(click.as_ref(), cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_xs()
                                    .text_color(if added {
                                        wb.text_secondary
                                    } else {
                                        wb.text_primary
                                    })
                                    .child(alias),
                            )
                            .when(added, |r| {
                                r.child(
                                    svg()
                                        .path("icon/ui/check.svg")
                                        .size(px(12.0))
                                        .flex_shrink_0()
                                        .text_color(wb.accent),
                                )
                            }),
                    ),
            );
        }
        if is_loading {
            body = body.child(
                div()
                    .id("settings-font-picker-loading")
                    .debug_selector(|| "settings-font-picker-loading".to_owned())
                    .w_full()
                    .py(px(12.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(wb.text_tertiary)
                    .child("…"),
            );
        } else if !installed.is_empty() {
            let count = installed.len();
            let list_h = (count as f32 * PICKER_ROW_HEIGHT).min(PICKER_LIST_MAX_HEIGHT);
            let (t_bg, a_soft, hover, fg1, fg2, acc) = (
                elevated.background.opacity(0.0),
                wb.accent_soft,
                wb.control_hover,
                wb.text_primary,
                wb.text_secondary,
                wb.accent,
            );
            let mut list = uniform_list(
                ("settings-font-picker-list", cx.entity().entity_id()),
                count,
                cx.processor(move |_this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|idx| {
                            let name = installed.get(idx)?;
                            let click = name.clone();
                            let added = active_fonts.contains(&name.to_ascii_lowercase());
                            let id = format!("settings-font-picker-item-{idx}");
                            let sel = id.clone();
                            Some(
                                div()
                                    .id(SharedString::from(id))
                                    .debug_selector(move || sel.clone())
                                    .w_full()
                                    .min_w(px(0.0))
                                    .h(px(PICKER_ROW_HEIGHT))
                                    .px(px(8.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .cursor_pointer()
                                    .bg(if added { a_soft } else { t_bg })
                                    .when(!added, |el| el.hover(move |s| s.bg(hover)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.toggle_font_in_stack(click.as_ref(), cx);
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .truncate()
                                            .text_xs()
                                            .text_color(if added { fg2 } else { fg1 })
                                            .child(name.clone()),
                                    )
                                    .when(added, |r| {
                                        r.child(
                                            svg()
                                                .path("icon/ui/check.svg")
                                                .size(px(12.0))
                                                .flex_shrink_0()
                                                .text_color(acc),
                                        )
                                    })
                                    .into_any_element(),
                            )
                        })
                        .collect()
                }),
            )
            .track_scroll(&view.font_picker_scroll_handle)
            .size_full();
            list.interactivity().base_style.restrict_scroll_to_axis = Some(true);
            body = body.child(
                div()
                    .id("settings-font-picker-scroll")
                    .debug_selector(|| "settings-font-picker-scroll".to_owned())
                    .w_full()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(wb.text_tertiary)
                            .child(i18n.text("font_stack_installed_group")),
                    )
                    .child(
                        div()
                            .id("settings-font-picker-list-viewport")
                            .debug_selector(|| "settings-font-picker-list-viewport".to_owned())
                            .relative()
                            .w_full()
                            .min_w(px(0.0))
                            .h(px(list_h))
                            .child(list)
                            .vertical_scrollbar(&view.font_picker_scroll_handle),
                    ),
            );
        }
    }

    div()
        .id("settings-font-picker-panel")
        .debug_selector(|| "settings-font-picker-panel".to_owned())
        .w_full()
        .max_w(px(440.0))
        .max_h(px(360.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(elevated.border)
        .bg(elevated.background)
        .when(!vp.high_contrast && elevated.shadow.a > 0.0, |el| {
            el.shadow_md()
        })
        .flex()
        .flex_col()
        .overflow_hidden()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(search_bar)
        .child(body)
        .into_any_element()
}

#[cfg(test)]
#[path = "../../tests/unit/font_picker.rs"]
mod tests;
