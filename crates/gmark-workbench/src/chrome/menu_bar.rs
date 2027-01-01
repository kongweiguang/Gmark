// @author kongweiguang

//! 窗口内自绘菜单栏：严格消费 `WorkbenchThemeTokens::material` 与当前焦点项能力。
//!
//! 用于 Windows/Linux 自绘顶栏与无头测试：
//! - 菜单项可用性按 `CommandCapabilityRequirement` 与窗口运行态实时判定；
//! - 打开菜单前记录原焦点句柄，关闭或激活菜单项前先恢复焦点再派发 `DocumentCommand` 或壳层动作，
//!   彻底根治自绘菜单抢焦导致 `剪切/复制/粘贴/全选` 失效的 P0 缺陷；
//! - 下拉面板采用 `SurfaceKind::Elevated` 不透明表面杜绝下方正文透字，无勾选态菜单不预留左侧勾选槽位。

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gmark_document_core::DocumentCapabilities;
use gmark_ui::{
    actions::DismissTransientUi, i18n::I18nManager, theme::ThemeManager,
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::command_palette_catalog::{PaletteAction, ShellChromeAction};
use crate::contracts::CommandDispatchResult;
use crate::i18n::current_i18n;
use crate::pane_tree::PaneSplitDirection;
use crate::workbench::Workbench;

use crate::chrome::menu_bar_model::{
    DisabledPluginsUpdate, MenuBarCacheInput, MenuBarCacheKey, MenuBarCacheUpdate,
    borrow_shortcut_overrides, collect_runtime_scalars, find_item_enabled_in,
    focused_format_and_menu,
};
pub use crate::chrome::menu_bar_model::{
    MenuBarItem, MenuBarRuntimeState, MenuBarSurfaceStyle, TopLevelMenu, default_top_level_menus,
    default_top_level_menus_for_format, default_top_level_menus_localized,
    default_top_level_menus_with_recent, default_top_level_menus_with_state,
    default_top_level_menus_with_state_and_policy, menu_bar_surface_style,
};
use crate::chrome::menu_bar_render::{
    render_brand_button, render_open_menu_dropdown, render_top_level_triggers,
};

/// 菜单栏壳层动作回调类型。
pub type MenuShellActionCallback =
    Arc<dyn Fn(ShellChromeAction, &mut Window, &mut App) + Send + Sync>;

/// 为自绘菜单栏提供最近打开文件快照的宿主数据源。
pub type RecentFilesProvider = Arc<dyn Fn(&App) -> Vec<PathBuf> + Send + Sync>;

/// 自绘应用菜单栏 GPUI 实体视图。
pub struct MenuBarView {
    workbench: WeakEntity<Workbench>,
    menus: Vec<TopLevelMenu>,
    uses_default_menus: bool,
    menu_bar_expanded: bool,
    open_menu_index: Option<usize>,
    open_menu_id: Option<SharedString>,
    open_submenu_index: Option<usize>,
    trigger_bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
    focus_handle: FocusHandle,
    restore_focus: Option<FocusHandle>,
    on_shell_action: Option<MenuShellActionCallback>,
    recent_files_provider: Option<RecentFilesProvider>,
    disabled_plugins: BTreeSet<String>,
    disabled_plugins_provider: Option<crate::chrome::command_palette::DisabledPluginsProvider>,
    cache_key: Option<MenuBarCacheKey>,
    #[cfg(test)]
    menu_rebuild_count: u64,
}

impl Focusable for MenuBarView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MenuBarView {
    /// 使用默认应用菜单结构（按当前 `I18nStrings` 初始化，并在每次渲染时实时同步运行态与焦点文档专属格式菜单）创建自绘菜单栏视图。
    ///
    /// 注意：构造期可能正处于 `Workbench` 初始化回调内部，严禁在此读取 `workbench.read(cx)` 造成重入。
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
            open_menu_id: None,
            open_submenu_index: None,
            trigger_bounds: Rc::new(RefCell::new(vec![None; count])),
            focus_handle: cx.focus_handle(),
            restore_focus: None,
            on_shell_action: None,
            recent_files_provider: None,
            disabled_plugins: BTreeSet::new(),
            disabled_plugins_provider: None,
            cache_key: None,
            #[cfg(test)]
            menu_rebuild_count: 0,
        }
    }

    /// 返回当前菜单结构快照（供无头测试断言本地化、勾选态与能力门禁）。
    #[must_use]
    pub fn menus(&self) -> &[TopLevelMenu] {
        &self.menus
    }

    /// 返回 `GMark` 品牌词标右侧一级菜单项是否展开（默认展开）。
    #[must_use]
    pub const fn is_expanded(&self) -> bool {
        self.menu_bar_expanded
    }

    /// 点击 `GMark` 品牌词标切换右侧一级菜单项的展开/收起状态（无窗口上下文版本）。
    pub fn toggle_expanded(&mut self, cx: &mut Context<Self>) {
        self.menu_bar_expanded = !self.menu_bar_expanded;
        if !self.menu_bar_expanded {
            self.open_menu_index = None;
            self.open_menu_id = None;
            self.open_submenu_index = None;
            self.restore_focus = None;
        }
        cx.notify();
    }

    /// 点击 `GMark` 品牌词标切换展开/收起；若收起时有展开下拉或菜单栏持焦，则一并将焦点还原给原目标。
    pub fn toggle_expanded_with_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu_bar_expanded = !self.menu_bar_expanded;
        if !self.menu_bar_expanded {
            let had_open = self.open_menu_index.take().is_some();
            self.open_menu_id = None;
            self.open_submenu_index = None;
            if had_open || self.focus_handle.is_focused(window) {
                self.restore_focus_to_target(window, cx);
            } else {
                self.restore_focus = None;
            }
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

    /// 设置静态禁用插件集合（覆盖此前的动态 provider）并刷新菜单。
    pub fn set_disabled_plugins(&mut self, disabled: BTreeSet<String>, cx: &mut Context<Self>) {
        self.disabled_plugins = disabled;
        self.disabled_plugins_provider = None;
        cx.notify();
    }

    /// 注册动态禁用插件查询回调，渲染默认菜单时实时抑制已禁用插件的格式菜单。
    pub fn set_disabled_plugins_provider(
        &mut self,
        provider: crate::chrome::command_palette::DisabledPluginsProvider,
    ) {
        self.disabled_plugins_provider = Some(provider);
    }

    /// 返回当前挂载的最近文件快照提供器（供工作台空态欢迎页复用）。
    #[must_use]
    pub fn recent_files_provider(&self) -> Option<RecentFilesProvider> {
        self.recent_files_provider.clone()
    }

    /// 读取当前最近打开文件列表快照。
    #[must_use]
    pub fn recent_files(&self, cx: &App) -> Vec<PathBuf> {
        self.recent_files_provider
            .as_ref()
            .map(|provider| provider(cx))
            .unwrap_or_default()
    }

    /// 返回当前展开的一级菜单索引。
    #[must_use]
    pub const fn open_menu_index(&self) -> Option<usize> {
        self.open_menu_index
    }

    /// 返回当前展开的一级菜单稳定标识，供运行态菜单列表变动检测与测试断言使用。
    #[must_use]
    pub fn open_menu_id(&self) -> Option<&SharedString> {
        self.open_menu_id.as_ref()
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

    /// 在菜单栏接管焦点前记录原窗口焦点句柄：仅在菜单已展开时沿用既有句柄，从关闭态首次打开时始终重新捕获且绝不存入自身句柄。
    pub(super) fn capture_restore_focus(&mut self, window: &Window, cx: &App) {
        if self.open_menu_index.is_some() && self.restore_focus.is_some() {
            return;
        }
        if let Some(focused) = window.focused(cx)
            && focused != self.focus_handle
        {
            self.restore_focus = Some(focused);
            return;
        }
        self.restore_focus = self.workbench.upgrade().map(|wb| {
            let view = wb.read(cx);
            view.focused_item()
                .map(|item| item.focus_handle(cx))
                .unwrap_or_else(|| view.focus_handle(cx))
        });
    }

    /// 将焦点还原到打开菜单前的编辑器/输入框，若缺失则回退到当前焦点窗格项或工作台根句柄。
    pub(super) fn restore_focus_to_target(&mut self, window: &mut Window, cx: &mut App) {
        let target = self.restore_focus.take().or_else(|| {
            self.workbench.upgrade().map(|wb| {
                let view = wb.read(cx);
                view.focused_item()
                    .map(|item| item.focus_handle(cx))
                    .unwrap_or_else(|| view.focus_handle(cx))
            })
        });
        if let Some(handle) = target
            && !handle.is_focused(window)
        {
            window.focus(&handle, cx);
        }
    }

    /// 展开或切换指定一级菜单（无窗口上下文版本，供纯状态单测调用）。
    pub fn toggle_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.menus.len() {
            return;
        }
        self.open_submenu_index = None;
        if self.open_menu_index == Some(index) {
            self.open_menu_index = None;
            self.open_menu_id = None;
            self.restore_focus = None;
        } else {
            self.open_menu_index = Some(index);
            self.open_menu_id = Some(self.menus[index].id.clone());
        }
        cx.notify();
    }

    /// 带焦点保存/还原的一级菜单切换（供鼠标点击顶栏触发按钮调用）。
    pub fn toggle_menu_with_focus(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.menus.len() {
            return;
        }
        if self.open_menu_index == Some(index) {
            self.close_menu_with_focus_restore(window, cx);
        } else {
            self.capture_restore_focus(window, cx);
            self.open_menu_index = Some(index);
            self.open_menu_id = Some(self.menus[index].id.clone());
            self.open_submenu_index = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// 展开或切换当前一级菜单内的指定子菜单项。
    pub fn toggle_submenu(&mut self, item_index: usize, cx: &mut Context<Self>) {
        self.open_submenu_index =
            (self.open_submenu_index != Some(item_index)).then_some(item_index);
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
            self.open_menu_id = Some(self.menus[index].id.clone());
            self.open_submenu_index = None;
            cx.notify();
        }
    }

    /// 关闭当前展开的下拉菜单与子菜单（无窗口上下文版本）。
    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        let closed =
            self.open_menu_index.take().is_some() | self.open_submenu_index.take().is_some();
        self.open_menu_id = None;
        self.restore_focus = None;
        if closed {
            cx.notify();
        }
    }

    /// 关闭当前展开的下拉菜单与子菜单，并立即将焦点还原到原目标视图。
    pub fn close_menu_with_focus_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let closed =
            self.open_menu_index.take().is_some() | self.open_submenu_index.take().is_some();
        self.open_menu_id = None;
        self.restore_focus_to_target(window, cx);
        if closed {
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

    /// 激活指定菜单项：若当前焦点能力不满足则忽略，否则关闭菜单、恢复焦点并经 `Workbench` 派发动作。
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
        self.open_menu_id = None;
        self.open_submenu_index = None;
        self.restore_focus_to_target(window, cx);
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
        if matches!(&action, ShellChromeAction::Custom(raw) if raw.as_ref() == "shell:compare_files")
        {
            let _ = self.workbench.update(cx, |wb, cx| {
                wb.prompt_file_comparison(window, cx);
            });
            return;
        }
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
            | ShellChromeAction::OpenSymbolPicker
            | ShellChromeAction::OpenLanguagePicker
            | ShellChromeAction::OpenPreferences
            | ShellChromeAction::CheckUpdates
            | ShellChromeAction::Custom(_) => {}
        }
        if let Some(cb) = self.on_shell_action.as_ref() {
            cb(action, window, cx);
        }
    }

    /// 仅在默认菜单构建输入发生变化时重建菜单树，避免每帧重复克隆配置与分配 5 棵一级菜单。
    fn sync_default_menus(&mut self, cx: &App) -> bool {
        let i18n_manager = cx.try_global::<I18nManager>();
        let recent = self
            .recent_files_provider
            .as_ref()
            .map(|provider| provider(cx))
            .unwrap_or_default();
        let (format_id, custom_menu) = focused_format_and_menu(&self.workbench, cx);
        let scalars = collect_runtime_scalars(&self.workbench, cx);
        let shortcut_overrides = borrow_shortcut_overrides(cx);
        let dynamic_disabled = self
            .disabled_plugins_provider
            .as_ref()
            .map(|provider| provider(cx));
        let disabled_ref = dynamic_disabled.as_ref().unwrap_or(&self.disabled_plugins);

        let input = MenuBarCacheInput {
            i18n_manager,
            recent_files: &recent,
            format_id: format_id.as_ref(),
            custom_menu: custom_menu.as_ref(),
            scalars,
            shortcut_overrides,
            disabled_plugins: disabled_ref,
        };
        if self
            .cache_key
            .as_ref()
            .is_some_and(|key| key.matches(&input))
        {
            return false;
        }

        let disabled_update = match dynamic_disabled {
            Some(set) => DisabledPluginsUpdate::Dynamic(set),
            None => DisabledPluginsUpdate::Static(&self.disabled_plugins),
        };
        let update = MenuBarCacheUpdate {
            i18n_manager,
            recent_files: recent,
            format_id,
            custom_menu,
            scalars,
            shortcut_overrides,
            disabled: disabled_update,
        };
        let cache = match self.cache_key.as_mut() {
            Some(existing) => {
                existing.update(update);
                existing
            }
            None => self.cache_key.insert(MenuBarCacheKey::from_update(update)),
        };
        self.menus = cache.build_menus();
        #[cfg(test)]
        {
            self.menu_rebuild_count += 1;
        }
        true
    }

    /// 菜单树重建后按稳定 menu id 校验当前展开项；
    /// 若后台格式或插件策略变动导致原菜单消失/移位，关闭下拉并在菜单栏仍持焦时恢复焦点到原目标，
    /// 避免焦点滞留在已关闭的 MenuBarView 上（BUG-039）。
    fn validate_open_menu_after_rebuild(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open_menu_changed = self.open_menu_index.is_some_and(|idx| {
            self.menus.get(idx).is_none_or(|menu| {
                self.open_menu_id
                    .as_ref()
                    .is_some_and(|expected_id| &menu.id != expected_id)
            })
        });
        if open_menu_changed {
            self.open_menu_index = None;
            self.open_menu_id = None;
            self.open_submenu_index = None;
            if self.focus_handle.is_focused(window) {
                self.restore_focus_to_target(window, cx);
            } else {
                self.restore_focus = None;
            }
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.uses_default_menus && self.sync_default_menus(cx) {
            self.validate_open_menu_after_rebuild(window, cx);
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
            .on_action(cx.listener(|this, _: &DismissTransientUi, window, cx| {
                if this.open_menu_index.is_some() {
                    this.close_menu_with_focus_restore(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.open_menu_index.is_some() {
                    this.close_menu_with_focus_restore(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(brand_button)
            .children(bar_buttons)
            .when_some(dropdown, |this, layer| this.child(layer))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/menu_bar_memo.rs"]
mod tests;
