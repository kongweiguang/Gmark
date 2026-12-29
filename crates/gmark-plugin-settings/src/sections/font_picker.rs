// @author kongweiguang

//! 编辑器字体族与有序回退链管理 UI（ chips 排序、懒加载系统字体选择器与混排实时预览）。
//!
//! 独立拆出以保持 `editor.rs` 精简；全部色彩统一经 `theme.colors.workbench` 与
//! `wb.material(SurfaceKind::..., visual_prefs)` 解析，所有容器允许在 `680x620` 窄窗内自然折行。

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

/// 系统字体选择器虚拟列表单行固定高度（px），与 `uniform_list` 偏移计算严格一致。
const PICKER_ROW_HEIGHT: f32 = 28.0;
/// 系统字体选择器虚拟列表视口最大高度（px），在 `680x620` 窄窗内保持紧凑且可滚动。
const PICKER_LIST_MAX_HEIGHT: f32 = 184.0;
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
    let raw_font = &view.preferences.editor_font_family;
    let stack = EditorFontStack::parse(raw_font);
    let has_value = !raw_font.trim().is_empty();

    let clear_tooltip: SharedString = i18n.text("font_stack_clear").into();
    // `TextInput` 自带边框与 `wb.input_surface` 背景，外层仅做横向布局对齐避免双层描边。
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
        let is_missing = !EditorFontStack::is_mapped_generic_keyword(family)
            && (EditorFontStack::is_generic_keyword(family)
                || !text_system.has_font_family(family));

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
                let missing_id = format!("settings-font-missing-{index}");
                let missing_selector = missing_id.clone();
                row.child(
                    div()
                        .id(SharedString::from(missing_id))
                        .debug_selector(move || missing_selector.clone())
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
    let trimmed_query = view.font_picker_query.trim();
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

    let filtered_installed: Vec<SharedString> = view
        .installed_fonts_cache
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|name| needle.is_empty() || name.to_ascii_lowercase().contains(&needle))
        .cloned()
        .collect();
    let text_system = cx.text_system();
    let already_listed = filtered_generics
        .iter()
        .any(|kw| kw.eq_ignore_ascii_case(trimmed_query))
        || filtered_installed
            .iter()
            .any(|name| name.eq_ignore_ascii_case(trimmed_query));
    // DirectWrite resolves English and Win32 weight-suffixed aliases that do not appear in the
    // localized `all_font_names()` list; guard with a missing-font probe so `NoopTextSystem`
    // tests do not falsely treat every query as an alias.
    let resolved_alias = (!trimmed_query.is_empty()
        && !already_listed
        && !EditorFontStack::is_generic_keyword(trimmed_query)
        && !text_system.has_font_family("__gmark_nonexistent_font_probe__")
        && text_system.has_font_family(trimmed_query))
    .then(|| SharedString::from(trimmed_query.to_owned()));
    let active_fonts: HashSet<String> = stack
        .entries()
        .iter()
        .map(|entry| entry.to_ascii_lowercase())
        .collect();

    let is_empty =
        filtered_generics.is_empty() && filtered_installed.is_empty() && resolved_alias.is_none();

    // `TextInput` 自带边框、背景与内置 `prefix_slot` 搜索图标，此处仅保留清除按钮横向排版。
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
                                cx.listener(|this, _, _window, cx| {
                                    this.font_picker_query.clear();
                                    this.font_picker_scroll_handle
                                        .scroll_to_item(0, ScrollStrategy::Top);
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
            let already_added = in_stack(alias.as_ref());
            let alias_for_click = alias.clone();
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
                                    this.toggle_font_in_stack(alias_for_click.as_ref(), cx);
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
                                    .child(alias),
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
                    ),
            );
        }

        if !filtered_installed.is_empty() {
            let item_count = filtered_installed.len();
            let list_height = (item_count as f32 * PICKER_ROW_HEIGHT).min(PICKER_LIST_MAX_HEIGHT);
            let transparent_bg = elevated.background.opacity(0.0);
            let accent_soft = wb.accent_soft;
            let control_hover = wb.control_hover;
            let text_primary = wb.text_primary;
            let text_secondary = wb.text_secondary;
            let accent = wb.accent;

            let mut list = uniform_list(
                ("settings-font-picker-list", cx.entity().entity_id()),
                item_count,
                cx.processor(move |_this, range: std::ops::Range<usize>, _window, cx| {
                    let mut rows = Vec::with_capacity(range.len());
                    for idx in range {
                        let Some(name) = filtered_installed.get(idx) else {
                            continue;
                        };
                        let name_value = name.clone();
                        let name_for_click = name.clone();
                        let already_added = active_fonts.contains(&name.to_ascii_lowercase());
                        let item_id = format!("settings-font-picker-item-{idx}");
                        let item_selector = item_id.clone();
                        rows.push(
                            div()
                                .id(SharedString::from(item_id))
                                .debug_selector(move || item_selector.clone())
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
                                .bg(if already_added {
                                    accent_soft
                                } else {
                                    transparent_bg
                                })
                                .when(!already_added, |el| el.hover(move |s| s.bg(control_hover)))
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
                                            text_secondary
                                        } else {
                                            text_primary
                                        })
                                        .child(name_value),
                                )
                                .when(already_added, |row| {
                                    row.child(
                                        svg()
                                            .path("icon/ui/check.svg")
                                            .size(px(12.0))
                                            .flex_shrink_0()
                                            .text_color(accent),
                                    )
                                })
                                .into_any_element(),
                        );
                    }
                    rows
                }),
            )
            .track_scroll(&view.font_picker_scroll_handle)
            .size_full();
            list.interactivity().base_style.restrict_scroll_to_axis = Some(true);

            // 直接将虚拟化 `uniform_list` 置于显式高度容器中并叠加原生垂直滚动条。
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
                            .h(px(list_height))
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
        .max_h(px(320.0))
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
