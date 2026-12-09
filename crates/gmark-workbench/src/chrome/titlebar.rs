// @author kongweiguang

//! 极简窗口级自绘标题栏：严格还原原版 `main` 布局与平台拖动/控制按钮策略。
//!
//! 关键约束：
//! - 固定紧凑高度 `34.0px`（`WORKBENCH_TITLEBAR_HEIGHT`），使用 `SurfaceKind::Glass` 材质与底边细线；
//! - 左侧仅承载应用菜单栏（macOS 预留原生红绿灯区），中间整片留白作为窗口拖拽区，
//!   绝不堆叠居中文档标题、格式徽标或多余快捷图标；
//! - 右侧窗口三键使用原版 `46px` 宽 × 全高按钮与 `12px` 矢量 SVG 图标，显式 `.text_color(...)`，
//!   关闭按钮悬停使用 `wb.danger` 红底与 `wb.text_inverse` 白色图标；
//! - Windows/macOS 使用 `WindowControlArea` 平台原生命中（兼容 Win11 Snap Layouts 且不双派发），
//!   Linux 客户端装饰使用显式 `start_window_move()` 与应用回调。

use std::rc::Rc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    actions::{ShortcutCommand, format_shortcut_for_display, resolved_active_shortcut_keys},
    controls::ui_tooltip,
    theme::{MaterialStyle, SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::ChromeSnapshot;
use crate::i18n::{current_i18n, is_chinese_strings};

/// 标题栏显示品牌，独立于更新包及用户配置的持久化标识。
pub const APP_BRAND_NAME: &str = "Gmark";
/// 窗口标题栏固定紧凑高度（对齐原版 `TITLEBAR_MIN_HEIGHT`）。
pub const WORKBENCH_TITLEBAR_HEIGHT: f32 = 34.0;
/// 右侧窗口控制按钮宽度（对齐原版 `TITLEBAR_BUTTON_WIDTH`）。
pub const TITLEBAR_BUTTON_WIDTH: f32 = 46.0;
/// 右侧窗口控制按钮矢量图标尺寸（对齐原版 `TITLEBAR_ICON_SIZE`）。
pub const TITLEBAR_ICON_SIZE: f32 = 12.0;

const MAC_TRAFFIC_LIGHT_RESERVED_WIDTH: f32 = 84.0;
const TITLEBAR_UPDATE_ICON: &str = "icon/ui/update.svg";
const TITLEBAR_SETTINGS_ICON: &str = "icon/ui/settings.svg";
const TITLEBAR_MINIMIZE_ICON: &str = "icon/titlebar/chrome-minimize.svg";
const TITLEBAR_MAXIMIZE_ICON: &str = "icon/titlebar/chrome-maximize.svg";
const TITLEBAR_RESTORE_ICON: &str = "icon/titlebar/chrome-restore.svg";
const TITLEBAR_CLOSE_ICON: &str = "icon/titlebar/chrome-close.svg";

/// 标题栏按钮回调类型。
pub type TitleBarCallback = Rc<dyn Fn(&mut Window, &mut App) + 'static>;

/// 标题栏拖拽机制策略（Windows/macOS 走系统命中区，Linux 客户端装饰显式发起窗口移动）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitlebarDragStrategy {
    PlatformHitTest,
    ExplicitMoveRequest,
}

/// 区分系统非客户区命中与应用回调，避免同一次标题栏点击被派发两次。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitlebarControlStrategy {
    SystemHitTest,
    AppCallback,
}

/// 标题栏双击策略：服从各平台约定，macOS 遵循系统偏好，Windows 交由 `HTCAPTION` 原生处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitlebarDoubleClickStrategy {
    PlatformDefault,
    SystemPreference,
    ToggleMaximize,
}

/// 标题栏可见项配置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleBarConfig {
    pub enabled: bool,
    pub app_name: SharedString,
    pub show_window_controls: bool,
}

impl Default for TitleBarConfig {
    /// 默认配置复用标题栏词标，避免不同入口显示不一致的品牌拼写。
    fn default() -> Self {
        Self {
            enabled: true,
            app_name: APP_BRAND_NAME.into(),
            show_window_controls: false,
        }
    }
}

/// 标题栏宿主交互回调集合（覆盖右侧快捷动作与平台窗口控制回退路径）。
#[derive(Clone, Default)]
pub struct TitleBarCallbacks {
    pub on_minimize_window: Option<TitleBarCallback>,
    pub on_toggle_maximize_window: Option<TitleBarCallback>,
    pub on_close_window: Option<TitleBarCallback>,
    pub on_check_updates: Option<TitleBarCallback>,
    pub on_open_settings: Option<TitleBarCallback>,
    pub has_pending_update: bool,
    pub update_tooltip: Option<SharedString>,
}

/// 标题栏解析后的表面材质与语义色彩。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitleBarSurfaceStyle {
    pub material: MaterialStyle,
    pub hover_bg: Hsla,
    pub danger_hover: Hsla,
    pub icon: Hsla,
    pub action_icon: Hsla,
    pub accent: Hsla,
    pub danger_icon: Hsla,
}

/// 经 `WorkbenchThemeTokens::material(SurfaceKind::Glass, ...)` 解析标题栏表面与边框。
#[must_use]
pub fn titlebar_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> TitleBarSurfaceStyle {
    let wb = &theme.colors.workbench;
    let material = wb.material(SurfaceKind::Glass, visual_preferences);
    TitleBarSurfaceStyle {
        material,
        hover_bg: wb.control_hover,
        danger_hover: wb.danger,
        icon: wb.text_primary,
        action_icon: wb.icon,
        accent: wb.accent,
        danger_icon: wb.text_inverse,
    }
}

/// 根据目标平台与窗口装饰类型选择拖拽策略。
#[must_use]
pub fn titlebar_drag_strategy_for_target_os(
    target_os: &str,
    decorations: Decorations,
) -> TitlebarDragStrategy {
    match target_os {
        "linux" | "freebsd" if matches!(decorations, Decorations::Client { .. }) => {
            TitlebarDragStrategy::ExplicitMoveRequest
        }
        _ => TitlebarDragStrategy::PlatformHitTest,
    }
}

/// 根据目标平台选择窗口三键命中策略，确保 Windows 兼容原生 Snap Layouts 且不双派发。
#[must_use]
pub fn titlebar_control_strategy_for_target_os(target_os: &str) -> TitlebarControlStrategy {
    match target_os {
        "linux" | "freebsd" => TitlebarControlStrategy::AppCallback,
        _ => TitlebarControlStrategy::SystemHitTest,
    }
}

/// 根据目标平台选择标题栏空白区双击行为。
#[must_use]
pub fn titlebar_double_click_strategy_for_target_os(
    target_os: &str,
) -> TitlebarDoubleClickStrategy {
    match target_os {
        "macos" => TitlebarDoubleClickStrategy::SystemPreference,
        "linux" | "freebsd" => TitlebarDoubleClickStrategy::ToggleMaximize,
        _ => TitlebarDoubleClickStrategy::PlatformDefault,
    }
}

/// 按窗口最大化/全屏状态动态返回最大化或还原矢量图标路径。
#[must_use]
pub const fn titlebar_maximize_icon(is_maximized: bool, is_fullscreen: bool) -> &'static str {
    if is_maximized || is_fullscreen {
        TITLEBAR_RESTORE_ICON
    } else {
        TITLEBAR_MAXIMIZE_ICON
    }
}

/// 渲染极简窗口标题栏：左侧菜单栏 + 中间完整留白拖拽区 + 右侧原生 SVG 三键。
pub fn render_titlebar(
    _snapshot: &ChromeSnapshot,
    config: &TitleBarConfig,
    callbacks: &TitleBarCallbacks,
    menu_bar_slot: Option<AnyElement>,
    window: &Window,
    cx: &App,
) -> Option<AnyElement> {
    if !config.enabled || (cfg!(target_os = "macos") && window.is_fullscreen()) {
        return None;
    }

    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let style = titlebar_surface_style(&theme, visual_prefs);
    let target_os = std::env::consts::OS;
    let decorations = window.window_decorations();
    let drag_strategy = titlebar_drag_strategy_for_target_os(target_os, decorations);
    let control_strategy = titlebar_control_strategy_for_target_os(target_os);
    let double_click_strategy = titlebar_double_click_strategy_for_target_os(target_os);
    let height = theme
        .dimensions
        .menu_bar_height
        .max(WORKBENCH_TITLEBAR_HEIGHT);

    let left_section = if let Some(menu) = menu_bar_slot {
        div()
            .id("wb-titlebar-left")
            .debug_selector(|| "wb-titlebar-left".to_owned())
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .when(cfg!(target_os = "macos"), |this| {
                this.pl(px(MAC_TRAFFIC_LIGHT_RESERVED_WIDTH))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(menu)
    } else if cfg!(target_os = "macos") {
        div()
            .id("wb-titlebar-left")
            .debug_selector(|| "wb-titlebar-left".to_owned())
            .w(px(MAC_TRAFFIC_LIGHT_RESERVED_WIDTH))
            .h_full()
            .flex_shrink_0()
    } else {
        div()
            .id("wb-titlebar-left")
            .debug_selector(|| "wb-titlebar-left".to_owned())
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
    };

    let drag_region = build_drag_region(drag_strategy, double_click_strategy);

    let show_controls = config.show_window_controls && cfg!(not(target_os = "macos"));
    let right_actions = render_right_utility_actions(callbacks, style, show_controls, cx);

    let mut root = div()
        .id("wb-titlebar")
        .debug_selector(|| "wb-titlebar".to_owned())
        .h(px(height))
        .w_full()
        .occlude()
        .flex_shrink_0()
        .flex()
        .items_center()
        .bg(style.material.background)
        .border_b(px(theme.dimensions.dialog_border_width))
        .border_color(style.material.border)
        .child(left_section)
        .child(drag_region)
        .child(right_actions);

    if show_controls {
        root = root.child(render_window_controls(
            window,
            callbacks,
            control_strategy,
            style,
        ));
    }

    Some(root.into_any_element())
}

/// 渲染标题栏右侧紧邻窗口三键左侧的按需「更新」与常驻「设置」紧凑图标按钮（不参与窗口拖拽命中）。
fn render_right_utility_actions(
    callbacks: &TitleBarCallbacks,
    style: TitleBarSurfaceStyle,
    show_trailing_divider: bool,
    cx: &App,
) -> AnyElement {
    let strings = current_i18n(cx);
    let zh = is_chinese_strings(&strings);
    let shortcut = resolved_active_shortcut_keys(cx, ShortcutCommand::OpenPreferences)
        .first()
        .map(|raw| format_shortcut_for_display(raw))
        .unwrap_or_else(|| format_shortcut_for_display("secondary-,"));
    let settings_tip: SharedString = if zh {
        format!("设置 ({shortcut})")
    } else {
        format!("Settings ({shortcut})")
    }
    .into();
    let update_btn = callbacks.has_pending_update.then(|| {
        let tip = callbacks
            .update_tooltip
            .clone()
            .unwrap_or_else(|| strings.update_available_title.clone().into());
        titlebar_action_button(
            "wb-titlebar-updates",
            TITLEBAR_UPDATE_ICON,
            tip,
            true,
            callbacks.on_check_updates.clone(),
            style,
        )
    });
    let settings_btn = titlebar_action_button(
        "wb-titlebar-settings",
        TITLEBAR_SETTINGS_ICON,
        settings_tip,
        false,
        callbacks.on_open_settings.clone(),
        style,
    );

    div()
        .id("wb-titlebar-actions")
        .debug_selector(|| "wb-titlebar-actions".to_owned())
        .h_full()
        .px(px(4.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(2.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when_some(update_btn, |this, btn| this.child(btn))
        .child(settings_btn)
        .when(show_trailing_divider, |this| {
            this.child(
                div()
                    .w(px(1.0))
                    .h(px(14.0))
                    .mx(px(4.0))
                    .bg(style.material.border),
            )
        })
        .into_any_element()
}

fn titlebar_action_button(
    id: &'static str,
    icon_path: &'static str,
    tooltip: SharedString,
    show_badge_dot: bool,
    on_click: Option<TitleBarCallback>,
    style: TitleBarSurfaceStyle,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .relative()
        .w(px(28.0))
        .h(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .cursor_pointer()
        .hover(move |s| s.bg(style.hover_bg))
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .child(
            svg()
                .path(icon_path)
                .size(px(14.0))
                .text_color(style.action_icon),
        )
        .when(show_badge_dot, |this| {
            this.child(
                div()
                    .id("wb-titlebar-updates-dot")
                    .debug_selector(|| "wb-titlebar-updates-dot".to_owned())
                    .absolute()
                    .top(px(4.0))
                    .right(px(4.0))
                    .size(px(5.0))
                    .rounded_full()
                    .bg(style.accent),
            )
        })
        .when_some(on_click, |this, cb| {
            this.on_click(move |event, window, cx| {
                if event.standard_click() {
                    cb(window, cx);
                }
            })
        })
        .into_any_element()
}

fn build_drag_region(
    drag_strategy: TitlebarDragStrategy,
    double_click_strategy: TitlebarDoubleClickStrategy,
) -> AnyElement {
    let base = div()
        .id("wb-titlebar-drag")
        .debug_selector(|| "wb-titlebar-drag".to_owned())
        .h_full()
        .flex_1()
        .min_w(px(0.0));

    let draggable = match drag_strategy {
        TitlebarDragStrategy::PlatformHitTest => base.window_control_area(WindowControlArea::Drag),
        TitlebarDragStrategy::ExplicitMoveRequest => base.on_mouse_move(|event, window, cx| {
            if event.pressed_button == Some(MouseButton::Left) {
                window.start_window_move();
                cx.stop_propagation();
            }
        }),
    };

    draggable
        .on_click(move |event, window, _cx| {
            if event.is_right_click() {
                window.show_window_menu(event.position());
                return;
            }
            if !event.standard_click() || event.click_count() != 2 {
                return;
            }
            match double_click_strategy {
                TitlebarDoubleClickStrategy::SystemPreference => window.titlebar_double_click(),
                TitlebarDoubleClickStrategy::ToggleMaximize => window.zoom_window(),
                TitlebarDoubleClickStrategy::PlatformDefault => {}
            }
        })
        .into_any_element()
}

fn render_window_controls(
    window: &Window,
    callbacks: &TitleBarCallbacks,
    control_strategy: TitlebarControlStrategy,
    style: TitleBarSurfaceStyle,
) -> AnyElement {
    let controls = window.window_controls();
    let mut row = div()
        .id("wb-titlebar-controls")
        .debug_selector(|| "wb-titlebar-controls".to_owned())
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center();

    if controls.minimize {
        row = row.child(window_control_button(
            "wb-titlebar-min",
            TITLEBAR_MINIMIZE_ICON,
            WindowControlArea::Min,
            control_strategy,
            callbacks.on_minimize_window.clone(),
            |window| window.minimize_window(),
            style,
        ));
    }

    if controls.maximize {
        let max_icon = titlebar_maximize_icon(window.is_maximized(), window.is_fullscreen());
        row = row.child(window_control_button(
            "wb-titlebar-max",
            max_icon,
            WindowControlArea::Max,
            control_strategy,
            callbacks.on_toggle_maximize_window.clone(),
            |window| window.zoom_window(),
            style,
        ));
    }

    let on_close = callbacks.on_close_window.clone();
    let close_group = SharedString::from("wb-titlebar-close-group");
    let close_btn = div()
        .id("wb-titlebar-close")
        .group(close_group.clone())
        .debug_selector(|| "wb-titlebar-close".to_owned())
        .w(px(TITLEBAR_BUTTON_WIDTH))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(style.danger_hover))
        .child(
            svg()
                .path(TITLEBAR_CLOSE_ICON)
                .size(px(TITLEBAR_ICON_SIZE))
                .text_color(style.icon)
                .group_hover(close_group, move |s| s.text_color(style.danger_icon)),
        );
    let close_btn = match control_strategy {
        TitlebarControlStrategy::SystemHitTest => {
            close_btn.window_control_area(WindowControlArea::Close)
        }
        TitlebarControlStrategy::AppCallback => close_btn.on_click(move |event, window, cx| {
            if event.standard_click()
                && let Some(cb) = on_close.as_ref()
            {
                cb(window, cx);
            }
        }),
    };

    row.child(close_btn).into_any_element()
}

fn window_control_button(
    id: &'static str,
    icon: &'static str,
    area: WindowControlArea,
    strategy: TitlebarControlStrategy,
    callback: Option<TitleBarCallback>,
    fallback: fn(&mut Window),
    style: TitleBarSurfaceStyle,
) -> AnyElement {
    let btn = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w(px(TITLEBAR_BUTTON_WIDTH))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(style.hover_bg))
        .child(
            svg()
                .path(icon)
                .size(px(TITLEBAR_ICON_SIZE))
                .text_color(style.icon),
        );
    match strategy {
        TitlebarControlStrategy::SystemHitTest => btn.window_control_area(area).into_any_element(),
        TitlebarControlStrategy::AppCallback => btn
            .on_click(move |event, window, cx| {
                if event.standard_click() {
                    if let Some(cb) = callback.as_ref() {
                        cb(window, cx);
                    } else {
                        fallback(window);
                    }
                }
            })
            .into_any_element(),
    }
}
