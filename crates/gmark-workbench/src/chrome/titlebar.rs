// @author kongweiguang

//! 窗口级自绘标题栏：严格消费 `WorkbenchThemeTokens`，展示焦点文档标题、脏状态与快捷动作。
//!
//! 关键约束：
//! - 顶部标题栏仅承载应用导航/菜单入口、焦点文档标题与壳层快捷入口，绝不在 Tab 栏与正文之间插入常驻条；
//! - 表面色、边框色与悬停态全部经 `WorkbenchThemeTokens::material` 解析，零裸色；
//! - 全部 `svg()` 显式设置 `.text_color(...)`。

use std::rc::Rc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    controls::ui_tooltip,
    theme::{MaterialStyle, SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::ChromeSnapshot;
use crate::i18n::{current_i18n, is_chinese_strings};

const SEARCH_ICON: &str = "icon/ui/search.svg";
const COMMAND_ICON: &str = "icon/ui/code.svg";
const SIDEBAR_ICON: &str = "icon/ui/panel-right.svg";
const UPDATE_ICON: &str = "icon/ui/refresh.svg";
const CLOSE_ICON: &str = "icon/ui/close.svg";

/// 窗口标题栏固定高度。
pub const WORKBENCH_TITLEBAR_HEIGHT: f32 = 34.0;

/// 标题栏按钮回调类型。
pub type TitleBarCallback = Rc<dyn Fn(&mut Window, &mut App) + 'static>;

/// 标题栏可见项配置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleBarConfig {
    pub enabled: bool,
    pub app_name: SharedString,
    pub show_window_controls: bool,
    pub update_available_badge: bool,
}

impl Default for TitleBarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            app_name: "GMark".into(),
            show_window_controls: false,
            update_available_badge: false,
        }
    }
}

/// 标题栏宿主交互回调集合。
#[derive(Clone, Default)]
pub struct TitleBarCallbacks {
    pub on_open_quick_open: Option<TitleBarCallback>,
    pub on_open_command_palette: Option<TitleBarCallback>,
    pub on_toggle_document_sidebar: Option<TitleBarCallback>,
    pub on_check_updates: Option<TitleBarCallback>,
    pub on_minimize_window: Option<TitleBarCallback>,
    pub on_toggle_maximize_window: Option<TitleBarCallback>,
    pub on_close_window: Option<TitleBarCallback>,
}

/// 标题栏解析后的表面材质与语义色彩。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitleBarSurfaceStyle {
    pub material: MaterialStyle,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub badge_surface: Hsla,
    pub accent: Hsla,
    pub hover_bg: Hsla,
    pub danger_hover: Hsla,
    pub icon: Hsla,
}

/// 经 `WorkbenchThemeTokens::material(SurfaceKind::App, ...)` 解析标题栏表面与边框。
#[must_use]
pub fn titlebar_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> TitleBarSurfaceStyle {
    let wb = &theme.colors.workbench;
    let material = wb.material(SurfaceKind::App, visual_preferences);
    TitleBarSurfaceStyle {
        material,
        text_primary: wb.text_primary,
        text_secondary: wb.text_secondary,
        badge_surface: wb.solid_surface,
        accent: wb.accent,
        hover_bg: wb.control_hover,
        danger_hover: wb.danger,
        icon: wb.icon,
    }
}

/// 生成焦点文档的窗口标题文案（附脏标记与格式提示）。
#[must_use]
pub fn format_titlebar_caption(snapshot: &ChromeSnapshot, app_name: &str) -> SharedString {
    if snapshot.title.is_empty() {
        return SharedString::from(app_name.to_owned());
    }
    let dirty_prefix = if snapshot.dirty { "• " } else { "" };
    SharedString::from(format!("{dirty_prefix}{} — {app_name}", snapshot.title))
}

/// 将格式标识映射为人类可读的标题栏徽标文案（如 `JSON_LINES` -> `JSONL`）。
#[must_use]
pub fn format_titlebar_badge(format: gmark_document_core::FormatId) -> SharedString {
    if format == gmark_document_core::FormatId::JSON_LINES {
        SharedString::from("JSONL")
    } else {
        SharedString::from(format.as_str().to_ascii_uppercase())
    }
}

/// 渲染窗口标题栏，支持可选左侧嵌入自绘菜单栏。
pub fn render_titlebar(
    snapshot: &ChromeSnapshot,
    config: &TitleBarConfig,
    callbacks: &TitleBarCallbacks,
    menu_bar_slot: Option<AnyElement>,
    cx: &App,
) -> Option<AnyElement> {
    if !config.enabled {
        return None;
    }

    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let strings = current_i18n(cx);
    let chinese = is_chinese_strings(&strings);
    let style = titlebar_surface_style(&theme, visual_prefs);
    let caption = format_titlebar_caption(snapshot, config.app_name.as_ref());
    let caption_tooltip = caption.clone();
    let format_badge = snapshot.format_id.map(format_titlebar_badge);

    let left_section = div()
        .id("wb-titlebar-left")
        .debug_selector(|| "wb-titlebar-left".to_owned())
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(6.0))
        .when_some(menu_bar_slot, |this, menu| this.child(menu));

    let center_section = div()
        .id("wb-titlebar-caption")
        .debug_selector(|| "wb-titlebar-caption".to_owned())
        .flex_1()
        .min_w(px(0.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .overflow_hidden()
        .tooltip(move |_window, cx| ui_tooltip(caption_tooltip.clone(), cx))
        // GPUI 0.2.2 不可在 flex 约束下组合 `whitespace_nowrap()` + `text_ellipsis()`（会命中首轮
        // `MaxContent` 缓存导致跳过 `truncate_line`），也不可对溢出标题叠加 `text_center()`（负偏移造成左右双裁）；
        // 外层 `justify_center()` 在宽窗自然居中标题与徽标，窄窗由 `flex_shrink` + `line_clamp(1)` +
        // `text_ellipsis()` + `text_left()` 严格在右侧尾部截断并产出 `…`。
        .child(
            div()
                .id("wb-titlebar-caption-text")
                .debug_selector(|| "wb-titlebar-caption-text".to_owned())
                .flex_shrink_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .line_clamp(1)
                .text_left()
                .text_size(px(theme.dimensions.menu_text_size))
                .font_weight(theme.typography.dialog_button_weight.to_font_weight())
                .text_color(style.text_primary)
                .child(caption),
        )
        .when_some(format_badge, |this, badge| {
            this.child(
                div()
                    .id("wb-titlebar-format-badge")
                    .debug_selector(|| "wb-titlebar-format-badge".to_owned())
                    .flex_shrink_0()
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(style.badge_surface)
                    .border(px(1.0))
                    .border_color(style.material.border)
                    .text_size(px(10.0))
                    .text_color(style.text_secondary)
                    .child(badge),
            )
        });

    let mut right_actions: Vec<AnyElement> = Vec::new();
    if let Some(cb) = callbacks.on_open_quick_open.clone() {
        right_actions.push(render_titlebar_icon_button(
            "wb-titlebar-quick-open",
            SEARCH_ICON,
            SharedString::from(format!("{} (Ctrl+P)", strings.quick_open_title)),
            false,
            cb,
            style,
        ));
    }
    if let Some(cb) = callbacks.on_open_command_palette.clone() {
        right_actions.push(render_titlebar_icon_button(
            "wb-titlebar-command-palette",
            COMMAND_ICON,
            SharedString::from(format!("{} (Ctrl+Shift+P)", strings.command_palette_title)),
            false,
            cb,
            style,
        ));
    }
    if let Some(cb) = callbacks.on_toggle_document_sidebar.clone() {
        right_actions.push(render_titlebar_icon_button(
            "wb-titlebar-doc-sidebar",
            SIDEBAR_ICON,
            SharedString::from(strings.menu_toggle_document_sidebar.clone()),
            false,
            cb,
            style,
        ));
    }
    if let Some(cb) = callbacks.on_check_updates.clone() {
        right_actions.push(render_titlebar_icon_button(
            "wb-titlebar-updates",
            UPDATE_ICON,
            SharedString::from(strings.menu_check_updates.clone()),
            config.update_available_badge,
            cb,
            style,
        ));
    }
    if config.show_window_controls {
        if let Some(cb) = callbacks.on_minimize_window.clone() {
            right_actions.push(render_window_text_control(
                "wb-titlebar-min",
                "—",
                SharedString::from(if chinese { "最小化" } else { "Minimize" }),
                false,
                cb,
                style,
            ));
        }
        if let Some(cb) = callbacks.on_toggle_maximize_window.clone() {
            right_actions.push(render_window_text_control(
                "wb-titlebar-max",
                "□",
                SharedString::from(if chinese { "最大化" } else { "Maximize" }),
                false,
                cb,
                style,
            ));
        }
        if let Some(cb) = callbacks.on_close_window.clone() {
            right_actions.push(render_titlebar_icon_button(
                "wb-titlebar-close",
                CLOSE_ICON,
                SharedString::from(strings.menu_close_window.clone()),
                false,
                cb,
                TitleBarSurfaceStyle {
                    hover_bg: style.danger_hover,
                    ..style
                },
            ));
        }
    }

    Some(
        div()
            .id("wb-titlebar")
            .debug_selector(|| "wb-titlebar".to_owned())
            .h(px(WORKBENCH_TITLEBAR_HEIGHT))
            .w_full()
            .px(px(8.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .bg(style.material.background)
            .border_b(px(1.0))
            .border_color(style.material.border)
            .child(left_section)
            .child(center_section)
            .child(
                div()
                    .id("wb-titlebar-right")
                    .debug_selector(|| "wb-titlebar-right".to_owned())
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .children(right_actions),
            )
            .into_any_element(),
    )
}

fn render_titlebar_icon_button(
    id: &'static str,
    icon_path: &'static str,
    tooltip: SharedString,
    accented: bool,
    on_click: TitleBarCallback,
    style: TitleBarSurfaceStyle,
) -> AnyElement {
    let icon_color = if accented { style.accent } else { style.icon };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .size(px(26.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .cursor_pointer()
        .hover(move |s| s.bg(style.hover_bg))
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .child(svg().path(icon_path).size(px(14.0)).text_color(icon_color))
        .on_click(move |_, window, cx| on_click(window, cx))
        .into_any_element()
}

fn render_window_text_control(
    id: &'static str,
    glyph: &'static str,
    tooltip: SharedString,
    danger: bool,
    on_click: TitleBarCallback,
    style: TitleBarSurfaceStyle,
) -> AnyElement {
    let hover = if danger {
        style.danger_hover
    } else {
        style.hover_bg
    };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w(px(28.0))
        .h(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .text_size(px(12.0))
        .text_color(style.text_secondary)
        .child(glyph)
        .on_click(move |_, window, cx| on_click(window, cx))
        .into_any_element()
}
