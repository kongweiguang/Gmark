// @author kongweiguang

//! 窗口内自绘菜单栏：严格消费 `WorkbenchThemeTokens::material` 与当前焦点项能力。
//!
//! 用于 Windows/Linux 自绘顶栏与无头测试：
//! - 菜单项可用性按 `CommandCapabilityRequirement` 实时依据当前焦点 `PaneItemHandle::capabilities` 判定；
//! - 点击菜单项后关闭下拉面板并统一经 `Workbench` 派发 `DocumentCommand` 或壳层动作；
//! - 全部表面、分隔线、悬停态与 SVG 图标遵循零裸色与显式 `.text_color(...)`。

use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_document_core::DocumentCapabilities;
use gmark_ui::{
    theme::{MaterialStyle, SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::command_palette_catalog::{PaletteAction, ShellChromeAction};
use crate::contracts::CommandDispatchResult;
use crate::i18n::current_i18n;
use crate::pane_tree::PaneSplitDirection;
use crate::workbench::Workbench;

pub use crate::chrome::menu_bar_model::{
    MenuBarItem, TopLevelMenu, default_top_level_menus, default_top_level_menus_localized,
};

const CHECK_ICON: &str = "icon/ui/check.svg";

/// 菜单栏壳层动作回调类型。
pub type MenuShellActionCallback =
    Arc<dyn Fn(ShellChromeAction, &mut Window, &mut App) + Send + Sync>;

/// 自绘菜单栏样式令牌解析结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuBarSurfaceStyle {
    pub bar_material: MaterialStyle,
    pub panel_material: MaterialStyle,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_disabled: Hsla,
    pub hover_bg: Hsla,
    pub icon: Hsla,
    pub show_shadow: bool,
}

/// 经 `WorkbenchThemeTokens::material` 解析自绘菜单栏与下拉面板材质。
#[must_use]
pub fn menu_bar_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> MenuBarSurfaceStyle {
    let wb = &theme.colors.workbench;
    let bar_material = wb.material(SurfaceKind::App, visual_preferences);
    let panel_material = wb.material(SurfaceKind::GlassStrong, visual_preferences);
    MenuBarSurfaceStyle {
        bar_material,
        panel_material,
        text_primary: wb.text_primary,
        text_secondary: wb.text_secondary,
        text_disabled: wb.text_tertiary,
        hover_bg: wb.control_hover,
        icon: wb.icon,
        show_shadow: !visual_preferences.high_contrast && panel_material.shadow.a > 0.0,
    }
}

/// 自绘应用菜单栏 GPUI 实体视图。
pub struct MenuBarView {
    workbench: WeakEntity<Workbench>,
    menus: Vec<TopLevelMenu>,
    uses_default_menus: bool,
    open_menu_index: Option<usize>,
    focus_handle: FocusHandle,
    on_shell_action: Option<MenuShellActionCallback>,
}

impl Focusable for MenuBarView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MenuBarView {
    /// 使用默认应用菜单结构（按当前 `I18nStrings` 本地化）创建自绘菜单栏视图。
    pub fn new(workbench: WeakEntity<Workbench>, cx: &mut Context<Self>) -> Self {
        let strings = current_i18n(cx);
        let mut view = Self::with_menus(workbench, default_top_level_menus_localized(&strings), cx);
        view.uses_default_menus = true;
        view
    }

    /// 使用自定义菜单列表创建自绘菜单栏视图。
    pub fn with_menus(
        workbench: WeakEntity<Workbench>,
        menus: Vec<TopLevelMenu>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            workbench,
            menus,
            uses_default_menus: false,
            open_menu_index: None,
            focus_handle: cx.focus_handle(),
            on_shell_action: None,
        }
    }

    /// 返回当前菜单结构快照（供无头测试断言本地化与能力门禁）。
    #[must_use]
    pub fn menus(&self) -> &[TopLevelMenu] {
        &self.menus
    }

    /// 注册壳层动作回调。
    pub fn set_on_shell_action(&mut self, callback: MenuShellActionCallback) {
        self.on_shell_action = Some(callback);
    }

    /// 返回当前展开的一级菜单索引。
    #[must_use]
    pub const fn open_menu_index(&self) -> Option<usize> {
        self.open_menu_index
    }

    /// 展开或切换指定一级菜单。
    pub fn toggle_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.menus.len() {
            return;
        }
        if self.open_menu_index == Some(index) {
            self.open_menu_index = None;
        } else {
            self.open_menu_index = Some(index);
        }
        cx.notify();
    }

    /// 关闭当前展开的下拉菜单。
    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.open_menu_index.take().is_some() {
            cx.notify();
        }
    }

    /// 查询指定菜单项在当前焦点窗格能力下是否可用。
    #[must_use]
    pub fn is_item_enabled(&self, menu_index: usize, item_id: &str, cx: &App) -> Option<bool> {
        let capabilities = self.focused_capabilities(cx);
        let menu = self.menus.get(menu_index)?;
        menu.items.iter().find_map(|item| match item {
            MenuBarItem::Action {
                id, requirement, ..
            } if id.as_ref() == item_id => Some(requirement.is_satisfied_by(capabilities)),
            _ => None,
        })
    }

    /// 激活指定菜单项：若当前焦点能力不满足则忽略，否则关闭菜单并经 `Workbench` 派发动作。
    pub fn activate_item(
        &mut self,
        menu_index: usize,
        item_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let capabilities = self.focused_capabilities(cx);
        let Some(MenuBarItem::Action {
            requirement,
            action,
            ..
        }) = self
            .menus
            .get(menu_index)
            .and_then(|menu| menu.items.get(item_index))
            .cloned()
        else {
            return false;
        };
        if !requirement.is_satisfied_by(capabilities) {
            return false;
        }
        self.open_menu_index = None;
        cx.notify();
        match action {
            PaletteAction::Document(cmd) => {
                let result = self
                    .workbench
                    .update(cx, |wb, cx| wb.dispatch_document_command(cmd, window, cx))
                    .unwrap_or(CommandDispatchResult::Ignored);
                result != CommandDispatchResult::Ignored
            }
            PaletteAction::Shell(shell_action) => {
                self.dispatch_shell_action(shell_action, window, cx);
                true
            }
        }
    }

    fn dispatch_shell_action(
        &self,
        action: ShellChromeAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &action {
            ShellChromeAction::SplitRight => {
                let _ = self.workbench.update(cx, |wb, cx| {
                    let _ = wb.split_focused(PaneSplitDirection::Right, true, None, window, cx);
                });
            }
            ShellChromeAction::SplitDown => {
                let _ = self.workbench.update(cx, |wb, cx| {
                    let _ = wb.split_focused(PaneSplitDirection::Down, true, None, window, cx);
                });
            }
            ShellChromeAction::BalancePanes => {
                let _ = self.workbench.update(cx, |wb, cx| {
                    wb.balance_panes(cx);
                });
            }
            ShellChromeAction::ToggleWorkspaceSidebar
            | ShellChromeAction::ToggleDocumentSidebar
            | ShellChromeAction::OpenQuickOpen
            | ShellChromeAction::CheckUpdates
            | ShellChromeAction::Custom(_) => {}
        }
        if let Some(cb) = self.on_shell_action.as_ref() {
            cb(action, window, cx);
        }
    }

    fn focused_capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.workbench
            .upgrade()
            .map(|wb| wb.read(cx).focused_capabilities(cx))
            .unwrap_or_default()
    }
}

impl Render for MenuBarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.uses_default_menus {
            let strings = current_i18n(cx);
            self.menus = default_top_level_menus_localized(&strings);
        }
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let style = menu_bar_surface_style(&theme, visual_prefs);
        let d = &theme.dimensions;
        let capabilities = self.focused_capabilities(cx);
        let transparent = style.bar_material.background.opacity(0.0);

        let bar_buttons = self.menus.iter().enumerate().map(|(index, menu)| {
            let is_open = self.open_menu_index == Some(index);
            div()
                .id(("wb-menubar-trigger", index))
                .debug_selector(move || format!("wb-menubar-trigger-{index}"))
                .h(px(d.menu_bar_button_height))
                .px(px(d.menu_bar_button_padding_x))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(d.menu_bar_button_radius))
                .bg(if is_open { style.hover_bg } else { transparent })
                .cursor_pointer()
                .hover(move |s| s.bg(style.hover_bg))
                .text_size(px(d.menu_text_size))
                .text_color(if is_open {
                    style.text_primary
                } else {
                    style.text_secondary
                })
                .child(menu.label.clone())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_menu(index, cx);
                }))
        });

        let dropdown = self.open_menu_index.and_then(|menu_index| {
            let menu = self.menus.get(menu_index)?;
            let rows = menu
                .items
                .iter()
                .enumerate()
                .map(|(item_index, item)| match item {
                    MenuBarItem::Separator => div()
                        .id(("wb-menubar-sep", menu_index * 100 + item_index))
                        .mx(px(d.menu_separator_margin_x))
                        .my(px(d.menu_separator_margin_y))
                        .h(px(d.menu_separator_height))
                        .bg(style.panel_material.border)
                        .into_any_element(),
                    MenuBarItem::Action {
                        label,
                        shortcut,
                        checked,
                        requirement,
                        ..
                    } => {
                        let enabled = requirement.is_satisfied_by(capabilities);
                        let fg = if enabled {
                            style.text_primary
                        } else {
                            style.text_disabled
                        };
                        let icon_fg = if enabled {
                            style.icon
                        } else {
                            style.text_disabled
                        };
                        div()
                            .id(("wb-menubar-item", menu_index * 100 + item_index))
                            .debug_selector(move || {
                                format!("wb-menubar-item-{menu_index}-{item_index}")
                            })
                            .w_full()
                            .h(px(d.menu_item_height))
                            .px(px(d.menu_item_padding_x))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .rounded(px(d.menu_item_radius))
                            .text_size(px(d.menu_text_size))
                            .text_color(fg)
                            .when(enabled, |this| {
                                this.cursor_pointer()
                                    .hover(move |s| s.bg(style.hover_bg))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let _ =
                                            this.activate_item(menu_index, item_index, window, cx);
                                    }))
                            })
                            .child(
                                div()
                                    .size(px(14.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(*checked, |this| {
                                        this.child(
                                            svg()
                                                .path(CHECK_ICON)
                                                .size(px(12.0))
                                                .text_color(icon_fg),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .child(label.clone()),
                            )
                            .when_some(shortcut.clone(), |this, text| {
                                this.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px((d.menu_text_size - 1.0).max(10.0)))
                                        .text_color(style.text_disabled)
                                        .child(text),
                                )
                            })
                            .into_any_element()
                    }
                });

            Some(
                div()
                    .id(("wb-menubar-panel", menu_index))
                    .debug_selector(move || format!("wb-menubar-panel-{menu_index}"))
                    .absolute()
                    .top(px(d.menu_bar_height))
                    .left(px(0.0))
                    .w(px(d.menu_panel_width))
                    .occlude()
                    .p(px(d.menu_panel_padding))
                    .flex()
                    .flex_col()
                    .gap(px(d.menu_panel_gap))
                    .rounded(px(d.menu_panel_radius))
                    .border(px(d.dialog_border_width))
                    .border_color(style.panel_material.border)
                    .bg(style.panel_material.background)
                    .when(style.show_shadow, |this| this.shadow_lg())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(rows),
            )
        });

        div()
            .id("wb-menubar")
            .debug_selector(|| "wb-menubar".to_owned())
            .track_focus(&self.focus_handle)
            .relative()
            .h_full()
            .flex()
            .items_center()
            .gap(px(d.menu_bar_gap))
            .children(bar_buttons)
            .when_some(dropdown, |this, panel| this.child(panel))
    }
}
