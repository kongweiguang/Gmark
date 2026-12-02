// @author kongweiguang

//! 设置页主双栏渲染（左侧 210px 导航与搜索栏 + 右侧居中内容滚动区）。
//!
//! 严格遵守 GPUI 渲染守则：
//! - 水平 flex 容器内的 `TextInput` 外包 `div().flex_1().min_w(px(0.0))` 防止 1px 塌陷；
//! - 所有 `svg()` 显式调用 `.text_color(...)`；
//! - 所有 `.overflow_y_scrollbar()` 容器均带有显式 `.id(...)` 避免 `Location::caller()` 冲突；
//! - 无“保存/取消”弹窗底栏，所有更改即刻生效并防抖自动落盘。

use std::collections::BTreeMap;

use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    theme::{SurfaceKind, Theme, ThemeManager, workbench::ResolvedVisualPreferences},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};
use gpui_kit::component::scroll::ScrollableElement as _;

use crate::i18n::SettingsI18n;
use crate::model::SettingsSection;
use crate::sections;
use crate::state::SettingsView;
use crate::widgets::notice_banner;

const SETTINGS_NAV_WIDTH: f32 = 216.0;
const SETTINGS_CONTENT_MAX_WIDTH: f32 = 760.0;

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let i18n = SettingsI18n::current(cx);
        let wb = &theme.colors.workbench;
        let solid = wb.material(SurfaceKind::Solid, visual_prefs);
        let match_counts = self.matching_sections(cx);

        let nav_rail = self.render_nav_rail(&theme, visual_prefs, &i18n, &match_counts, cx);
        let content_pane =
            self.render_content_pane(&theme, visual_prefs, &i18n, &match_counts, cx);

        div()
            .id("gmark-settings-root")
            .debug_selector(|| "gmark-settings-root".to_owned())
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .bg(wb.editor_surface)
            .text_color(wb.text_primary)
            .child(
                div()
                    .w(px(SETTINGS_NAV_WIDTH))
                    .h_full()
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(solid.border)
                    .bg(wb.navigation_surface)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(nav_rail),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(content_pane),
            )
    }
}

impl SettingsView {
    fn render_nav_rail(
        &self,
        theme: &Theme,
        visual_prefs: ResolvedVisualPreferences,
        i18n: &SettingsI18n,
        match_counts: &BTreeMap<SettingsSection, usize>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let solid = wb.material(SurfaceKind::Solid, visual_prefs);
        let is_searching = !self.search_query.trim().is_empty();

        let search_box = div()
            .id("settings-search-box")
            .debug_selector(|| "settings-search-box".to_owned())
            .w_full()
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(solid.border)
            .bg(wb.input_surface)
            .flex()
            .flex_row()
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
                    .child(self.search_input.clone()),
            )
            .when(is_searching, |this| {
                this.child(
                    div()
                        .id("settings-search-clear")
                        .debug_selector(|| "settings-search-clear".to_owned())
                        .p(px(2.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(move |style| style.bg(wb.control_hover))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                this.clear_search(cx);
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

        let mut nav_list = div()
            .id("settings-nav-scroll")
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .px(px(8.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .overflow_y_scrollbar();

        for section in SettingsSection::all() {
            let is_active = self.active_section == section;
            let hit_count = match_counts.get(&section).copied().unwrap_or(0);
            let dimmed = is_searching && hit_count == 0;
            let label = i18n.text(section.nav_label_key());
            let nav_id = format!("settings-nav-{}", section.id_slug());
            let selector = nav_id.clone();

            let text_color = if is_active {
                wb.text_primary
            } else if dimmed {
                wb.text_tertiary
            } else {
                wb.text_secondary
            };
            let icon_color = if is_active {
                wb.accent
            } else if dimmed {
                wb.text_tertiary
            } else {
                wb.icon
            };

            nav_list = nav_list.child(
                div()
                    .id(SharedString::from(nav_id))
                    .debug_selector(move || selector.clone())
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .bg(if is_active {
                        wb.accent_soft
                    } else {
                        wb.navigation_surface.opacity(0.0)
                    })
                    .when(!is_active, |this| {
                        this.hover(move |style| style.bg(wb.control_hover))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.select_section(section, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                svg()
                                    .path(section.icon_path())
                                    .size(px(14.0))
                                    .flex_shrink_0()
                                    .text_color(icon_color),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .font_weight(if is_active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(text_color)
                                    .truncate()
                                    .child(label),
                            ),
                    )
                    .when(is_searching && hit_count > 0, |this| {
                        this.child(
                            div()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(99.0))
                                .bg(wb.accent)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(wb.text_inverse)
                                .child(hit_count.to_string()),
                        )
                    }),
            );
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().p(px(10.0)).child(search_box))
            .child(nav_list)
            .into_any_element()
    }

    fn render_content_pane(
        &self,
        theme: &Theme,
        visual_prefs: ResolvedVisualPreferences,
        i18n: &SettingsI18n,
        match_counts: &BTreeMap<SettingsSection, usize>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let query = self.search_query.trim();
        let is_searching = !query.is_empty();

        let mut inner = div()
            .w_full()
            .max_w(px(SETTINGS_CONTENT_MAX_WIDTH))
            .mx_auto()
            .px(px(28.0))
            .py(px(22.0))
            .flex()
            .flex_col()
            .gap(px(18.0));

        if let Some(error) = self.save_error.as_ref() {
            let prefix = i18n.text("status_save_failed");
            inner = inner.child(notice_banner(
                "settings-save-error-banner",
                NoticeLevel::Error,
                SharedString::from(format!("{prefix}: {error}")),
                cx.listener(|this, _, _window, cx| {
                    this.save_error = None;
                    cx.notify();
                }),
                theme,
            ));
        }

        if let Some((level, message)) = self.status_notice.as_ref() {
            inner = inner.child(notice_banner(
                "settings-status-banner",
                *level,
                message.clone(),
                cx.listener(|this, _, _window, cx| {
                    this.status_notice = None;
                    cx.notify();
                }),
                theme,
            ));
        }

        let section_title = i18n.text(self.active_section.nav_label_key());
        inner = inner.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(wb.text_primary)
                        .child(section_title),
                ),
        );

        if is_searching && match_counts.is_empty() {
            inner = inner.child(
                div()
                    .id("settings-search-empty")
                    .debug_selector(|| "settings-search-empty".to_owned())
                    .py(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(wb.text_secondary)
                    .child(i18n.text("search_no_results")),
            );
        } else {
            let section_elements = sections::render_section(
                self,
                self.active_section,
                query,
                theme,
                visual_prefs,
                i18n,
                cx,
            );
            for element in section_elements {
                inner = inner.child(element);
            }
        }

        div()
            .id("settings-content-scroll")
            .debug_selector(|| "settings-content-scroll".to_owned())
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_y_scrollbar()
            .child(inner)
            .into_any_element()
    }
}
