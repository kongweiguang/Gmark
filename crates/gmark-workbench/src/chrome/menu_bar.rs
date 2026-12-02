// @author kongweiguang

//! 窗口内自绘菜单栏：严格消费 `WorkbenchThemeTokens::material` 与当前焦点项能力。
//!
//! 用于 Windows/Linux 自绘顶栏与无头测试：
//! - 菜单项可用性按 `CommandCapabilityRequirement` 实时依据当前焦点 `PaneItemHandle::capabilities` 判定；
//! - 点击菜单项后关闭下拉面板并统一经 `Workbench` 派发 `DocumentCommand` 或壳层动作；
//! - 下拉面板采用 `SurfaceKind::Elevated` 不透明表面杜绝下方正文透字，无勾选态菜单不预留左侧勾选槽位。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::{
    actions::DismissTransientUi,
    theme::{MaterialStyle, SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::command_palette_catalog::{PaletteAction, ShellChromeAction};
use crate::contracts::{CommandDispatchResult, DocumentMenuContribution};
use crate::i18n::current_i18n;
use crate::pane_tree::PaneSplitDirection;
use crate::workbench::Workbench;

pub use crate::chrome::menu_bar_model::{
    MenuBarItem, TopLevelMenu, default_top_level_menus, default_top_level_menus_for_format,
    default_top_level_menus_localized, default_top_level_menus_with_recent,
};
use crate::chrome::menu_bar_render::{render_brand_button, render_open_menu_dropdown, render_top_level_triggers};

/// 菜单栏壳层动作回调类型。
pub type MenuShellActionCallback =
    Arc<dyn Fn(ShellChromeAction, &mut Window, &mut App) + Send + Sync>;

/// 为自绘菜单栏提供最近打开文件快照的宿主数据源。
pub type RecentFilesProvider = Arc<dyn Fn(&App) -> Vec<PathBuf> + Send + Sync>;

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
///
/// 下拉面板使用不透明 `SurfaceKind::Elevated` 防止正文大标题透字干扰阅读。
#[must_use]
pub fn menu_bar_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> MenuBarSurfaceStyle {
    let wb = &theme.colors.workbench;
    let bar_material = wb.material(SurfaceKind::Glass, visual_preferences);
    let panel_material = wb.material(SurfaceKind::Elevated, visual_preferences);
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
    menu_bar_expanded: bool,
    open_menu_index: Option<usize>,
    open_submenu_index: Option<usize>,
    trigger_bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
    focus_handle: FocusHandle,
    on_shell_action: Option<MenuShellActionCallback>,
    recent_files_provider: Option<RecentFilesProvider>,
}

impl Focusable for MenuBarView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MenuBarView {
    /// 使用默认应用菜单结构（按当前 `I18nStrings` 本地化，并在每次渲染时同步焦点文档专属格式菜单）创建自绘菜单栏视图。
    pub fn new(workbench: WeakEntity<Workbench>, cx: &mut Context<Self>) -> Self {
        let strings = current_i18n(cx);
        let menus = default_top_level_menus_localized(&strings);
        let mut view = Self::with_menus(workbench, menus, cx);
        view.uses_default_menus = true;
        view
    }

    /// 使用自定义菜单列表创建自绘菜单栏视图。
    pub fn with_menus(
        workbench: WeakEntity<Workbench>,
        menus: Vec<TopLevelMenu>,
        cx: &mut Context<Self>,
    ) -> Self {
        let count = menus.len();
        Self {
            workbench,
            menus,
            uses_default_menus: false,
            menu_bar_expanded: true,
            open_menu_index: None,
            open_submenu_index: None,
            trigger_bounds: Rc::new(RefCell::new(vec![None; count])),
            focus_handle: cx.focus_handle(),
            on_shell_action: None,
            recent_files_provider: None,
        }
    }

    /// 返回当前菜单结构快照（供无头测试断言本地化与能力门禁）。
    #[must_use]
    pub fn menus(&self) -> &[TopLevelMenu] {
        &self.menus
    }

    /// 返回 `GMark` 品牌词标右侧一级菜单项是否展开（默认展开）。
    #[must_use]
    pub const fn is_expanded(&self) -> bool {
        self.menu_bar_expanded
    }

    /// 点击 `GMark` 品牌词标切换右侧一级菜单项的展开/收起状态。
    pub fn toggle_expanded(&mut self, cx: &mut Context<Self>) {
        self.menu_bar_expanded = !self.menu_bar_expanded;
        if !self.menu_bar_expanded {
            self.open_menu_index = None;
            self.open_submenu_index = None;
        }
        cx.notify();
    }

    /// 注册壳层动作回调。
    pub fn set_on_shell_action(&mut self, callback: MenuShellActionCallback) {
        self.on_shell_action = Some(callback);
    }

    /// 注册最近打开文件快照提供器，渲染默认菜单时自动同步「最近打开」子菜单。
    pub fn set_recent_files_provider(&mut self, provider: RecentFilesProvider) {
        self.recent_files_provider = Some(provider);
    }

    /// 返回当前展开的一级菜单索引。
    #[must_use]
    pub const fn open_menu_index(&self) -> Option<usize> {
        self.open_menu_index
    }

    /// 返回当前展开的子菜单父条目索引。
    #[must_use]
    pub const fn open_submenu_index(&self) -> Option<usize> {
        self.open_submenu_index
    }

    pub(super) fn trigger_bounds_for(&self, index: usize) -> Option<Bounds<Pixels>> {
        self.trigger_bounds.borrow().get(index).copied().flatten()
    }

    pub(super) fn trigger_bounds_store(&self) -> Rc<RefCell<Vec<Option<Bounds<Pixels>>>>> {
        Rc::clone(&self.trigger_bounds)
    }

    pub(super) fn focus_handle_clone(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// 展开或切换指定一级菜单。
    pub fn toggle_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.menus.len() {
            return;
        }
        self.open_submenu_index = None;
        if self.open_menu_index == Some(index) {
            self.open_menu_index = None;
        } else {
            self.open_menu_index = Some(index);
        }
        cx.notify();
    }

    /// 展开或切换当前一级菜单内的指定子菜单项。
    pub fn toggle_submenu(&mut self, item_index: usize, cx: &mut Context<Self>) {
        if self.open_submenu_index == Some(item_index) {
            self.open_submenu_index = None;
        } else {
            self.open_submenu_index = Some(item_index);
        }
        cx.notify();
    }

    /// 悬停进入子菜单行时直接展开对应子菜单。
    pub fn open_submenu(&mut self, item_index: usize, cx: &mut Context<Self>) {
        if self.open_submenu_index != Some(item_index) {
            self.open_submenu_index = Some(item_index);
            cx.notify();
        }
    }

    /// 悬停至普通菜单项时收起已展开的子菜单。
    pub fn close_submenu(&mut self, cx: &mut Context<Self>) {
        if self.open_submenu_index.take().is_some() {
            cx.notify();
        }
    }

    /// 悬停切换已展开的一级菜单（仅当已有菜单展开时生效）。
    pub fn hover_switch_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.open_menu_index.is_some()
            && self.open_menu_index != Some(index)
            && index < self.menus.len()
        {
            self.open_menu_index = Some(index);
            self.open_submenu_index = None;
            cx.notify();
        }
    }

    /// 关闭当前展开的下拉菜单与子菜单。
    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        let closed_menu = self.open_menu_index.take().is_some();
        let closed_sub = self.open_submenu_index.take().is_some();
        if closed_menu || closed_sub {
            cx.notify();
        }
    }

    /// 按条目 ID 查找所在一级菜单内的下标（供测试与无障碍定位）。
    #[must_use]
    pub fn find_item_index(&self, menu_index: usize, item_id: &str) -> Option<usize> {
        self.menus.get(menu_index)?.items.iter().position(|item| {
            matches!(item, MenuBarItem::Action { id, .. } | MenuBarItem::Submenu { id, .. } if id.as_ref() == item_id)
        })
    }

    /// 查询指定菜单项（含子菜单项）在当前焦点窗格能力下是否可用。
    #[must_use]
    pub fn is_item_enabled(&self, menu_index: usize, item_id: &str, cx: &App) -> Option<bool> {
        let capabilities = self.focused_capabilities(cx);
        let menu = self.menus.get(menu_index)?;
        find_item_enabled_in(&menu.items, item_id, capabilities)
    }

    /// 激活指定菜单项：若当前焦点能力不满足则忽略，否则关闭菜单并经 `Workbench` 派发动作。
    pub fn activate_item(
        &mut self,
        menu_index: usize,
        item_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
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
        self.execute_action_item(requirement, action, window, cx)
    }

    /// 激活指定子菜单内的命令项。
    pub fn activate_submenu_item(
        &mut self,
        menu_index: usize,
        parent_index: usize,
        sub_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(MenuBarItem::Submenu { items, .. }) = self
            .menus
            .get(menu_index)
            .and_then(|menu| menu.items.get(parent_index))
        else {
            return false;
        };
        let Some(MenuBarItem::Action {
            requirement,
            action,
            ..
        }) = items.get(sub_index).cloned()
        else {
            return false;
        };
        self.execute_action_item(requirement, action, window, cx)
    }

    fn execute_action_item(
        &mut self,
        requirement: crate::chrome::CommandCapabilityRequirement,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let capabilities = self.focused_capabilities(cx);
        if !requirement.is_satisfied_by(capabilities) {
            return false;
        }
        self.open_menu_index = None;
        self.open_submenu_index = None;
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
            | ShellChromeAction::OpenPreferences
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

fn find_item_enabled_in(
    items: &[MenuBarItem],
    item_id: &str,
    capabilities: DocumentCapabilities,
) -> Option<bool> {
    for item in items {
        match item {
            MenuBarItem::Action {
                id, requirement, ..
            } if id.as_ref() == item_id => {
                return Some(requirement.is_satisfied_by(capabilities));
            }
            MenuBarItem::Submenu { items, .. } => {
                if let Some(found) = find_item_enabled_in(items, item_id, capabilities) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

fn focused_format_and_menu(
    workbench: &WeakEntity<Workbench>,
    cx: &App,
) -> (Option<FormatId>, Option<DocumentMenuContribution>) {
    let Some(wb) = workbench.upgrade() else {
        return (None, None);
    };
    let Some(item) = wb.read(cx).focused_item() else {
        return (None, None);
    };
    (Some(item.format_id()), item.document_menu_contribution(cx))
}

impl Render for MenuBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.uses_default_menus {
            let strings = current_i18n(cx);
            let recent = self
                .recent_files_provider
                .as_ref()
                .map(|provider| provider(cx))
                .unwrap_or_default();
            let (format_id, custom_menu) = focused_format_and_menu(&self.workbench, cx);
            self.menus = default_top_level_menus_for_format(
                &strings,
                &recent,
                format_id,
                custom_menu.as_ref(),
            );
        }
        if self.trigger_bounds.borrow().len() != self.menus.len() {
            self.trigger_bounds
                .borrow_mut()
                .resize(self.menus.len(), None);
        }
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let style = menu_bar_surface_style(&theme, visual_prefs);
        let d = &theme.dimensions;
        let capabilities = self.focused_capabilities(cx);
        let viewport = window.viewport_size();
        let brand_button = render_brand_button(&theme, style, cx);
        let bar_buttons = if self.menu_bar_expanded {
            render_top_level_triggers(self, &theme, style, cx)
        } else {
            Vec::new()
        };
        let dropdown = self.open_menu_index.and_then(|menu_index| {
            render_open_menu_dropdown(self, menu_index, &theme, style, capabilities, viewport, cx)
        });

        div()
            .id("wb-menubar")
            .debug_selector(|| "wb-menubar".to_owned())
            .track_focus(&self.focus_handle)
            .relative()
            .h_full()
            .px(px(d.menu_bar_padding_x))
            .flex()
            .items_center()
            .gap(px(d.menu_bar_gap))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(|this, _: &DismissTransientUi, _, cx| {
                if this.open_menu_index.is_some() {
                    this.close_menu(cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.open_menu_index.is_some() {
                    this.close_menu(cx);
                    cx.stop_propagation();
                }
            }))
            .child(brand_button)
            .children(bar_buttons)
            .when_some(dropdown, |this, layer| this.child(layer))
    }
}
