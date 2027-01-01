// @author kongweiguang

//! 设置页 Kerminal 风格全高双栏渲染（左侧 224px 分组导航 + 右侧限宽居中滚动内容画布）。
//!
//! 关键布局设计：
//! - 左侧导航栏顶部为紧凑搜索框（`search.svg` 前缀 + `flex_1().min_w(px(0.0))` + 非空清除 `×`）；
//! - 非搜索态展示 3 大清晰分组：上方可滚动区呈现「基础与外观」+「文档与格式」，
//!   左下方以 1px 细分隔线收口呈现「系统与扩展」，窄高窗口下上方独立滚动不重叠；
//! - 搜索态自动折叠分组，仅精准列出匹配分区及命中计数徽章；
//! - 右侧滚动条紧贴视口右边缘，内部限宽居中（`760px`），采用统一 `settings_page_header`；
//! - 全部 `svg()` 显式 `.text_color(...)`，全部 `.overflow_y_scrollbar()` 具备唯一 `.id(...)`。

use std::collections::BTreeMap;

use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    theme::{SurfaceKind, Theme, ThemeManager, workbench::ResolvedVisualPreferences},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};
use gpui_kit::component::scroll::ScrollableElement as _;

use crate::i18n::SettingsI18n;
use crate::model::{SettingsNavGroup, SettingsSection, matches_query};
use crate::render_nav_helpers::{nav_rail_background, render_nav_group_heading};
use crate::sections;
use crate::state::SettingsView;
use crate::ui::{
    SETTINGS_CONTENT_MAX_WIDTH, SETTINGS_NAV_WIDTH, notice_banner, settings_page_header,
};

impl Render for SettingsView {
    /// 视口改变会使上一帧的触发器坐标失效，先撤销浮层再布局新尺寸。
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let next_viewport = window.viewport_size();
        if self.select_viewport != Size::default()
            && self.select_viewport != next_viewport
            && self.open_select_id.is_some()
        {
            self.open_select_id = None;
        }
        self.select_viewport = next_viewport;
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let i18n = SettingsI18n::current(cx);
        let wb = &theme.colors.workbench;
        let solid = wb.material(SurfaceKind::Solid, visual_prefs);
        let match_counts = self.matching_sections(cx);

        let nav_rail = self.render_nav_rail(&theme, visual_prefs, &i18n, &match_counts, cx);
        let content_pane =
            self.render_content_pane(window, &theme, visual_prefs, &i18n, &match_counts, cx);
        let nav_bg = nav_rail_background(theme.as_ref());

        div()
            .id("gmark-settings-root")
            .debug_selector(|| "gmark-settings-root".to_owned())
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(
                |this, _: &gmark_ui::actions::DismissTransientUi, _window, cx| {
                    if this.open_select_id.is_some() {
                        this.close_select(cx);
                        cx.stop_propagation();
                    } else if this.font_picker_open {
                        this.close_font_picker(cx);
                        cx.stop_propagation();
                    } else {
                        cx.propagate();
                    }
                },
            ))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    if this.open_select_id.is_some() {
                        this.close_select(cx);
                        cx.stop_propagation();
                    } else if this.font_picker_open {
                        this.close_font_picker(cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    if this.font_picker_open {
                        this.close_font_picker(cx);
                    }
                }),
            )
            .size_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .bg(wb.editor_surface)
            .text_color(wb.text_primary)
            .child(
                div()
                    .id("settings-nav-rail")
                    .debug_selector(|| "settings-nav-rail".to_owned())
                    .w(px(SETTINGS_NAV_WIDTH))
                    .h_full()
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(solid.border)
                    .bg(nav_bg)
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

        let search_box = self.render_search_box(theme, visual_prefs, is_searching, cx);

        let mut rail = div().size_full().flex().flex_col().overflow_hidden().child(
            div()
                .flex_shrink_0()
                .px(px(10.0))
                .pt(px(8.0))
                .pb(px(6.0))
                .child(search_box),
        );

        if is_searching {
            let mut results_scroll = div()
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

            let matched_sections: Vec<SettingsSection> = SettingsSection::all()
                .into_iter()
                .filter(|section| match_counts.get(section).copied().unwrap_or(0) > 0)
                .collect();

            if matched_sections.is_empty() {
                results_scroll = results_scroll.child(
                    div()
                        .id("settings-nav-search-empty")
                        .px(px(10.0))
                        .py(px(12.0))
                        .text_xs()
                        .text_color(wb.text_tertiary)
                        .child(i18n.text("search_no_results")),
                );
            } else {
                for section in matched_sections {
                    let hit_count = match_counts.get(&section).copied().unwrap_or(0);
                    results_scroll = results_scroll.child(self.render_nav_item(
                        section,
                        Some(hit_count),
                        theme,
                        i18n,
                        cx,
                    ));
                }
            }

            rail = rail.child(results_scroll);
        } else {
            // 上方主体滚动区：基础与外观 + 文档与格式（紧凑垂直节奏确保常规 1080×720 / 1280×840 HiDPI 窗口完整可见全部 10 分区含 Typst）
            let mut main_scroll = div()
                .id("settings-nav-scroll")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .px(px(8.0))
                .pb(px(6.0))
                .flex()
                .flex_col()
                .gap(px(1.0))
                .overflow_y_scrollbar();

            let top_groups = [
                SettingsNavGroup::BasicsAndAppearance,
                SettingsNavGroup::DocumentsAndFormats,
            ];
            for (group_index, group) in top_groups.into_iter().enumerate() {
                main_scroll = main_scroll.child(render_nav_group_heading(
                    group,
                    group_index == 0,
                    theme,
                    i18n,
                ));
                for &section in group.sections() {
                    main_scroll =
                        main_scroll.child(self.render_nav_item(section, None, theme, i18n, cx));
                }
            }

            // 左下方系统分组收口区：系统与扩展（细分隔线锚定左下角，窄高窗口下上方独立滚动不重叠）
            let bottom_group = SettingsNavGroup::SystemAndExtensions;
            let mut bottom_box = div()
                .id("settings-nav-bottom-group")
                .debug_selector(|| "settings-nav-bottom-group".to_owned())
                .flex_shrink_0()
                .w_full()
                .border_t_1()
                .border_color(solid.border)
                .px(px(8.0))
                .pt(px(6.0))
                .pb(px(8.0))
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(render_nav_group_heading(bottom_group, true, theme, i18n));

            for &section in bottom_group.sections() {
                bottom_box = bottom_box.child(self.render_nav_item(section, None, theme, i18n, cx));
            }

            rail = rail.child(main_scroll).child(bottom_box);
        }

        rail.into_any_element()
    }

    fn render_search_box(
        &self,
        theme: &Theme,
        visual_prefs: ResolvedVisualPreferences,
        is_searching: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let solid = wb.material(SurfaceKind::Solid, visual_prefs);
        let search_bg = if wb.editor_surface.l > 0.5 {
            wb.elevated_surface
        } else {
            wb.input_surface
        };
        div()
            .id("settings-search-box")
            .debug_selector(|| "settings-search-box".to_owned())
            .w_full()
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(solid.border)
            .bg(search_bg)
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
            })
            .into_any_element()
    }

    fn render_nav_item(
        &self,
        section: SettingsSection,
        hit_count: Option<usize>,
        theme: &Theme,
        i18n: &SettingsI18n,
        cx: &Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let is_active = self.active_section == section;
        let label = i18n.text(section.nav_label_key());
        let nav_id = format!("settings-nav-{}", section.id_slug());
        let selector = nav_id.clone();

        let text_color = if is_active {
            wb.text_primary
        } else {
            wb.text_secondary
        };
        let icon_color = if is_active { wb.accent } else { wb.icon };

        div()
            .id(SharedString::from(nav_id))
            .debug_selector(move || selector.clone())
            .w_full()
            .px(px(10.0))
            .py(px(4.5))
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
            .when_some(hit_count.filter(|&count| count > 0), |this, count| {
                this.child(
                    div()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(99.0))
                        .bg(wb.accent)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(wb.text_inverse)
                        .child(count.to_string()),
                )
            })
            .into_any_element()
    }

    fn render_content_pane(
        &self,
        window: &Window,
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
            .min_w(px(0.0))
            .max_w(px(SETTINGS_CONTENT_MAX_WIDTH))
            .mx_auto()
            .px(px(28.0))
            .pt(px(22.0))
            .pb(px(44.0))
            .flex()
            .flex_col()
            .gap(px(18.0));

        if let Some(error) = self.save_error.as_ref() {
            let prefix = i18n.text("status_save_failed");
            let retry_btn = Button::new("settings-save-error-retry")
                .debug_selector("settings-save-error-retry")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .icon("icon/ui/refresh.svg")
                .label(i18n.text("btn_retry_save"))
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.flush_pending_save_now(cx);
                }));
            inner = inner.child(
                div()
                    .id("settings-save-error-banner")
                    .debug_selector(|| "settings-save-error-banner".to_owned())
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(wb.danger.opacity(0.45))
                    .bg(wb.danger.opacity(0.10))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                svg()
                                    .path("icon/ui/shield-alert.svg")
                                    .size(px(14.0))
                                    .flex_shrink_0()
                                    .text_color(wb.danger),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .text_color(wb.text_primary)
                                    .child(SharedString::from(format!("{prefix}: {error}"))),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(retry_btn)
                            .child(
                                Button::new("settings-save-error-banner-close")
                                    .variant(ButtonVariant::Ghost)
                                    .size(ButtonSize::Compact)
                                    .icon("icon/ui/close.svg")
                                    .on_click(cx.listener(|this, _, _window, cx| {
                                        this.save_error = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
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
        let section_desc = i18n.text(self.active_section.page_desc_key());
        let page_actions =
            sections::render_page_actions(self, self.active_section, theme, visual_prefs, i18n, cx);
        inner = inner.child(settings_page_header(
            section_title,
            Some(section_desc.into()),
            page_actions,
            theme,
        ));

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
            // 索引将标题和设置内容合并匹配；正文只过滤尚未被标题解释的词。
            let nav = i18n.text(self.active_section.nav_label_key());
            let group = i18n.text(self.active_section.nav_group().label_key());
            let row_query = query
                .split_whitespace()
                .filter(|token| !matches_query(token, &[&nav, &group]))
                .collect::<Vec<_>>()
                .join(" ");
            let section_elements = sections::render_section(
                self,
                self.active_section,
                &row_query,
                theme,
                visual_prefs,
                i18n,
                window,
                cx,
            );
            for element in section_elements {
                inner = inner.child(element);
            }
        }

        div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .w_full()
            .child(
                div()
                    .id("settings-content-scroll")
                    .debug_selector(|| "settings-content-scroll".to_owned())
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.content_scroll_handle)
                    .child(inner),
            )
            .vertical_scrollbar(&self.content_scroll_handle)
            .into_any_element()
    }
}
