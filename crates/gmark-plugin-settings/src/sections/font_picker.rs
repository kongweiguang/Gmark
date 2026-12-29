// @author kongweiguang

//! 编辑器字体族与有序回退链管理 UI（ chips 排序、懒加载系统字体选择器与混排实时预览）。
//!
//! 独立拆出以保持 `editor.rs` 精简；全部色彩统一经 `theme.colors.workbench` 与
//! `wb.material(SurfaceKind::..., visual_prefs)` 解析，所有容器允许在 `680x620` 窄窗内自然折行。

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

/// 系统字体选择器中最多同时渲染的已安装字体条目数，避免庞大字体库造成首帧卡顿。
const MAX_PICKER_INSTALLED_ITEMS: usize = 120;
/// 通用 CSS 字体族快捷选项，按使用频率排列。
const GENERIC_FONT_FAMILIES: [&str; 3] = ["monospace", "sans-serif", "serif"];

/// 渲染字体族输入行、有序回退链 chips 条、可选系统字体选择器面板与实时混排预览条。
pub(crate) fn render_font_family_section(
    view: &SettingsView,
    label_font: String,
    desc_font: String,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let raw_font = &view.preferences.editor_font_family;
    let stack = EditorFontStack::parse(raw_font);
    let has_value = !raw_font.trim().is_empty();

    let clear_tooltip: SharedString = i18n.text("font_stack_clear").into();
    let input_host = div()
        .w(px(300.0))
        .max_w_full()
        .min_w(px(0.0))
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(solid.border)
        .bg(wb.input_surface)
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(view.font_family_input.clone()),
        )
        .when(has_value, |row| {
            row.child(
                div()
                    .id("settings-font-stack-clear")
                    .debug_selector(|| "settings-font-stack-clear".to_owned())
                    .flex_shrink_0()
                    .p(px(2.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(wb.control_hover))
                    .tooltip(move |_window, cx| ui_tooltip(clear_tooltip.clone(), cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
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

    let chips_strip = render_chips_strip(view, &stack, theme, visual_prefs, i18n, cx);
    let preview_bar = render_preview_bar(raw_font, theme, visual_prefs, i18n);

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
        .child(chips_strip)
        .when(view.font_picker_open, |col| {
            col.child(render_picker_panel(
                view,
                &stack,
                theme,
                visual_prefs,
                i18n,
                cx,
            ))
        })
        .child(preview_bar)
        .into_any_element()
}

/// 渲染有序字体栈 chips 与内联「添加字体」触发按钮。
fn render_chips_strip(
    view: &SettingsView,
    stack: &EditorFontStack,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let entries = stack.entries();
    let total = entries.len();
    let primary_badge = i18n.text("font_stack_primary_badge");
    let fallback_badge: SharedString = i18n.text("font_stack_fallback_badge").into();
    let not_found_hint: SharedString = i18n.text("font_stack_not_found_hint").into();
    let text_system = cx.text_system();

    let mut strip = div()
        .id("settings-font-stack-chips")
        .debug_selector(|| "settings-font-stack-chips".to_owned())
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0));

    for (index, family) in entries.iter().enumerate() {
        let is_primary = index == 0;
        let can_left = index > 0;
        let can_right = index + 1 < total;
        let is_missing =
            !EditorFontStack::is_generic_keyword(family) && !text_system.has_font_family(family);

        let chip_id = format!("settings-font-chip-{index}");
        let chip_selector = chip_id.clone();
        let badge_text = if is_primary {
            format!("1 {primary_badge}")
        } else {
            (index + 1).to_string()
        };
        let badge_tooltip = if is_primary {
            SharedString::from(primary_badge.clone())
        } else {
            fallback_badge.clone()
        };
        let missing_tip = not_found_hint.clone();

        let left_id = format!("settings-font-chip-move-left-{index}");
        let right_id = format!("settings-font-chip-move-right-{index}");
        let remove_id = format!("settings-font-chip-remove-{index}");

        let chip = div()
            .id(SharedString::from(chip_id))
            .debug_selector(move || chip_selector.clone())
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
                    .id(SharedString::from(format!("settings-font-badge-{index}")))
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
                    .tooltip(move |_window, cx| ui_tooltip(badge_tooltip.clone(), cx))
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
                row.child(
                    div()
                        .id(SharedString::from(format!("settings-font-missing-{index}")))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .tooltip(move |_window, cx| ui_tooltip(missing_tip.clone(), cx))
                        .child(
                            svg()
                                .path("icon/ui/triangle-alert.svg")
                                .size(px(12.0))
                                .text_color(wb.warning),
                        ),
                )
            })
            .child(render_chip_action_button(
                left_id,
                "icon/ui/arrow-left.svg",
                can_left,
                wb,
                cx.listener(move |this, _, _window, cx| {
                    this.move_font_in_stack(index, -1, cx);
                    cx.stop_propagation();
                }),
            ))
            .child(render_chip_action_button(
                right_id,
                "icon/ui/arrow-right.svg",
                can_right,
                wb,
                cx.listener(move |this, _, _window, cx| {
                    this.move_font_in_stack(index, 1, cx);
                    cx.stop_propagation();
                }),
            ))
            .child(render_chip_action_button(
                remove_id,
                "icon/ui/close.svg",
                true,
                wb,
                cx.listener(move |this, _, _window, cx| {
                    this.remove_font_from_stack(index, cx);
                    cx.stop_propagation();
                }),
            ));

        strip = strip.child(chip);
    }

    let add_open = view.font_picker_open;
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
                .border_color(if add_open { wb.accent } else { solid.border })
                .bg(if add_open {
                    wb.accent_soft
                } else {
                    wb.control_surface
                })
                .flex()
                .items_center()
                .gap(px(4.0))
                .cursor_pointer()
                .when(!add_open, |el| el.hover(move |s| s.bg(wb.control_hover)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.toggle_font_picker(window, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    svg()
                        .path("icon/ui/plus.svg")
                        .size(px(12.0))
                        .text_color(if add_open { wb.accent } else { wb.icon }),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if add_open {
                            wb.accent
                        } else {
                            wb.text_secondary
                        })
                        .child(i18n.text("font_stack_add")),
                ),
        )
        .into_any_element()
}

/// 渲染内联展开的系统字体选择器面板，避免浮动遮罩在 `680x620` 窄窗下裁剪或阻挡滚动。
fn render_picker_panel(
    view: &SettingsView,
    stack: &EditorFontStack,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let elevated = wb.material(SurfaceKind::Elevated, visual_prefs);
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let needle = view.font_picker_query.trim().to_ascii_lowercase();
    let in_stack = |name: &str| {
        stack
            .entries()
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(name))
    };

    let filtered_generics: Vec<&'static str> = GENERIC_FONT_FAMILIES
        .into_iter()
        .filter(|kw| needle.is_empty() || kw.to_ascii_lowercase().contains(&needle))
        .collect();

    let matching_installed: Vec<&SharedString> = view
        .installed_fonts_cache
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|name| needle.is_empty() || name.to_ascii_lowercase().contains(&needle))
        .collect();
    let total_matching = matching_installed.len();
    let filtered_installed: Vec<SharedString> = matching_installed
        .into_iter()
        .take(MAX_PICKER_INSTALLED_ITEMS)
        .cloned()
        .collect();
    let shown_installed = filtered_installed.len();

    let is_empty = filtered_generics.is_empty() && filtered_installed.is_empty();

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
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(solid.border)
                .bg(wb.input_surface)
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    svg()
                        .path("icon/ui/search.svg")
                        .size(px(13.0))
                        .flex_shrink_0()
                        .text_color(wb.icon),
                )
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
                                cx.listener(|this, _, _window, cx| {
                                    this.font_picker_query.clear();
                                    this.font_picker_search_input.update(cx, |input, cx| {
                                        input.set_text_silent("", cx);
                                    });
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
        .id("settings-font-picker-scroll")
        .debug_selector(|| "settings-font-picker-scroll".to_owned())
        .w_full()
        .min_w(px(0.0))
        .max_h(px(210.0))
        .px(px(8.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .overflow_y_scrollbar();

    if is_empty {
        body = body.child(
            div()
                .id("settings-font-picker-empty")
                .py(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(wb.text_tertiary)
                .child(i18n.text("font_stack_empty_results")),
        );
    } else {
        if !filtered_generics.is_empty() {
            let mut pills = div()
                .w_full()
                .min_w(px(0.0))
                .flex()
                .flex_wrap()
                .gap(px(6.0));
            for keyword in filtered_generics {
                let already_added = in_stack(keyword);
                let pill_id = format!("settings-font-picker-generic-{keyword}");
                let pill_selector = pill_id.clone();
                pills = pills.child(
                    div()
                        .id(SharedString::from(pill_id))
                        .debug_selector(move || pill_selector.clone())
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(if already_added {
                            wb.accent.opacity(0.35)
                        } else {
                            solid.border
                        })
                        .bg(if already_added {
                            wb.accent_soft
                        } else {
                            wb.control_surface
                        })
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .cursor_pointer()
                        .when(!already_added, |el| {
                            el.hover(move |s| s.bg(wb.control_hover))
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.toggle_font_in_stack(keyword, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .when(already_added, |row| {
                            row.child(
                                svg()
                                    .path("icon/ui/check.svg")
                                    .size(px(11.0))
                                    .text_color(wb.accent),
                            )
                        })
                        .child(
                            div()
                                .text_xs()
                                .text_color(if already_added {
                                    wb.accent
                                } else {
                                    wb.text_primary
                                })
                                .child(keyword),
                        ),
                );
            }
            body = body.child(
                div()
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

        if !filtered_installed.is_empty() {
            let mut list = div().w_full().min_w(px(0.0)).flex().flex_col().gap(px(2.0));
            for (idx, name) in filtered_installed.into_iter().enumerate() {
                let already_added = in_stack(name.as_ref());
                let name_for_click = name.clone();
                let item_id = format!("settings-font-picker-item-{idx}");
                list = list.child(
                    div()
                        .id(SharedString::from(item_id))
                        .w_full()
                        .min_w(px(0.0))
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(5.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .bg(if already_added {
                            wb.accent_soft
                        } else {
                            elevated.background.opacity(0.0)
                        })
                        .when(!already_added, |el| {
                            el.hover(move |s| s.bg(wb.control_hover))
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.toggle_font_in_stack(name_for_click.as_ref(), cx);
                                cx.stop_propagation();
                            }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_xs()
                                .text_color(if already_added {
                                    wb.text_secondary
                                } else {
                                    wb.text_primary
                                })
                                .child(name),
                        )
                        .when(already_added, |row| {
                            row.child(
                                svg()
                                    .path("icon/ui/check.svg")
                                    .size(px(12.0))
                                    .flex_shrink_0()
                                    .text_color(wb.accent),
                            )
                        }),
                );
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(wb.text_tertiary)
                            .child(i18n.text("font_stack_installed_group")),
                    )
                    .child(list)
                    .when(total_matching > MAX_PICKER_INSTALLED_ITEMS, |group| {
                        let hint = i18n
                            .text("font_stack_truncated_hint")
                            .replace("{shown}", &shown_installed.to_string())
                            .replace("{total}", &total_matching.to_string());
                        group.child(
                            div()
                                .id("settings-font-picker-truncated-hint")
                                .debug_selector(|| "settings-font-picker-truncated-hint".to_owned())
                                .px(px(8.0))
                                .pt(px(2.0))
                                .text_xs()
                                .text_color(wb.text_tertiary)
                                .child(hint),
                        )
                    }),
            );
        }
    }

    div()
        .id("settings-font-picker-panel")
        .debug_selector(|| "settings-font-picker-panel".to_owned())
        .w_full()
        .max_w(px(440.0))
        .max_h(px(260.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(elevated.border)
        .bg(elevated.background)
        .when(
            !visual_prefs.high_contrast && elevated.shadow.a > 0.0,
            |el| el.shadow_md(),
        )
        .flex()
        .flex_col()
        .overflow_hidden()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(search_bar)
        .child(body)
        .into_any_element()
}

/// 渲染中英文混排实时预览条；当回退链为空时显式传入空 `FontFallbacks` 防止继承祖先回退表。
fn render_preview_bar(
    raw_font: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let preview_spec = resolve_gpui_font_stack(raw_font);
    let preview_fallbacks = preview_spec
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
                .when_some(preview_spec.family, |el, family| el.font_family(family))
                .font_fallbacks(preview_fallbacks)
                .child(i18n.text("font_stack_preview_sample")),
        )
        .into_any_element()
}

/// 渲染字体芯片内的紧凑操作图标按钮（左移/右移/移除）。
fn render_chip_action_button(
    id: String,
    icon_path: &'static str,
    enabled: bool,
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let selector = id.clone();
    let hover_bg = wb.control_hover;
    div()
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        .flex_shrink_0()
        .size(px(18.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, on_click)
        })
        .child(svg().path(icon_path).size(px(11.0)).text_color(if enabled {
            wb.icon
        } else {
            wb.text_tertiary
        }))
        .into_any_element()
}

#[cfg(test)]
#[path = "../../tests/unit/font_picker.rs"]
mod tests;
