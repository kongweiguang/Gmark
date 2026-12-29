// @author kongweiguang

//! 系统字体选择器展开面板（搜索栏、通用字体族快捷选项、DirectWrite 别名直匹配与虚拟化列表）。
//!
//! 从 `font_picker.rs` 拆出以满足单文件 800 行质量门禁；全部色彩经主题令牌解析，
//! 面板高度精确容纳 7 行避免首屏末行半裁切，并在 `680x620` 窄窗内自然收缩。

use std::collections::HashSet;

use gmark_application::settings::EditorFontStack;
use gmark_ui::theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences};
use gpui::{prelude::FluentBuilder, *};
use gpui_kit::component::scroll::ScrollableElement as _;

use crate::i18n::SettingsI18n;
use crate::state::SettingsView;

/// 系统字体选择器虚拟列表单行固定高度（px），与 `uniform_list` 偏移计算严格一致。
const PICKER_ROW_HEIGHT: f32 = 28.0;
/// 系统字体选择器虚拟列表视口最大高度（px），精确容纳 7 行避免首屏末行半裁切。
const PICKER_LIST_MAX_HEIGHT: f32 = 196.0;
/// 通用 CSS 字体族快捷选项，按使用频率排列。
const GENERIC_FONT_FAMILIES: [&str; 3] = ["monospace", "sans-serif", "serif"];

/// 渲染内联展开的系统字体选择器面板，避免浮动遮罩在 `680x620` 窄窗下裁剪或阻挡滚动。
pub(super) fn render_picker_panel(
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
        .max_h(px(360.0))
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
