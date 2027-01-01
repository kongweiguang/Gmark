// @author kongweiguang

//! Custom menu bar within the window: strictly consumes `WorkbenchThemeTokens::material` and the current focus item.
//!
//! Used for drawing custom top bars and headless testing on Windows/Linux operating systems.
//! - The availability of menu items is determined in real time based on `CommandCapabilityRequirement` and the current state of the window.
//! - Record the previous focus handle before opening a menu, and restore focus before dispatching `DocumentCommand` or shell actions when closing or activating menu items,
//!   fixing the P0 bug where custom menus stole focus and broke Cut/Copy/Paste/Select All;
//! - The drop-down panel uses a `SurfaceKind::Elevated` opaque surface to prevent the text below from being visible. In the unselected menu state, no slot is reserved on the left side for selection.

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

/// Type of callback for shell menu bar actions.
pub type MenuShellActionCallback =
    Arc<dyn Fn(ShellChromeAction, &mut Window, &mut App) + Send + Sync>;

/// Provide the host data source of the snapshot of the most recently opened file for the custom menu bar.
pub type RecentFilesProvider = Arc<dyn Fn(&App) -> Vec<PathBuf> + Send + Sync>;

/// Custom-designed menu bar for GPUI entities.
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
    /// Create a custom menu bar view using the default application menu structure (initialized based on the current `I18nStrings`, and the state is synchronized with the focus document's exclusive format menu during each render).
    ///
    /// Note: The construction phase may be currently within the initialization callback of `Workbench`. It is strictly prohibited to read `workbench.read(cx)` during this period, as it could lead to reentrancy.
    pub fn new(workbench: WeakEntity<Workbench>, cx: &mut Context<Self>) -> Self {
        let strings = current_i18n(cx);
        let menus = default_top_level_menus_localized(&strings);
        let mut view = Self::with_menus(workbench, menus, cx);
        view.uses_default_menus = true;
        view
    }

    /// Create a custom menu bar view using a custom menu list.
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

    /// Return the current menu structure snapshot (used for headless testing to assert localization, selected states, and gate access capabilities).
    #[must_use]
    pub fn menus(&self) -> &[TopLevelMenu] {
        &self.menus
    }

    /// Return whether the secondary menu item on the right side of the `GMark` brand term is expanded or not (expanded by default).
    #[must_use]
    pub const fn is_expanded(&self) -> bool {
        self.menu_bar_expanded
    }

    /// Click on the `GMark` brand keyword to toggle the display/ concealment of the secondary menu items on the right side (available only in windowless versions).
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

    /// Click the `GMark` brand keyword to switch between expanding and collapsing the menu bar. If the menu bar remains focused when collapsing, the focus will be restored to the original target at the same time.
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

    /// Register for shell action callbacks.
    pub fn set_on_shell_action(&mut self, callback: MenuShellActionCallback) {
        self.on_shell_action = Some(callback);
    }

    /// Register the snapshot of the most recently opened file provider, so that the "Recently Opened" sub-menu is automatically synchronized when the render default menu is displayed.
    pub fn set_recent_files_provider(&mut self, provider: RecentFilesProvider) {
        self.recent_files_provider = Some(provider);
    }

    /// Set the static disabled plugin collection (overwriting the previous dynamic provider) and refresh the menu.
    pub fn set_disabled_plugins(&mut self, disabled: BTreeSet<String>, cx: &mut Context<Self>) {
        self.disabled_plugins = disabled;
        self.disabled_plugins_provider = None;
        cx.notify();
    }

    /// Register a callback for dynamic disabled plugin queries. When rendering the default menu, format menus of disabled plugins will be suppressed in real time.
    pub fn set_disabled_plugins_provider(
        &mut self,
        provider: crate::chrome::command_palette::DisabledPluginsProvider,
    ) {
        self.disabled_plugins_provider = Some(provider);
    }

    /// Returns the nearest file snapshot provider that is currently mounted (used for the empty welcome page of the workbench).
    #[must_use]
    pub fn recent_files_provider(&self) -> Option<RecentFilesProvider> {
        self.recent_files_provider.clone()
    }

    /// Read the snapshot of the currently most recently opened files.
    #[must_use]
    pub fn recent_files(&self, cx: &App) -> Vec<PathBuf> {
        self.recent_files_provider
            .as_ref()
            .map(|provider| provider(cx))
            .unwrap_or_default()
    }

    /// Returns the index of the current expanded primary menu.
    #[must_use]
    pub const fn open_menu_index(&self) -> Option<usize> {
        self.open_menu_index
    }

    /// Returns the stable identifier of the current expanded primary menu, which is used for testing and asserting changes in the running menu list.
    #[must_use]
    pub fn open_menu_id(&self) -> Option<&SharedString> {
        self.open_menu_id.as_ref()
    }

    /// Returns the index of the parent item in the currently expanded submenu.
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

    /// Record the handle of the original window's focus before taking over the focus from the menu bar: Only use the existing handle when the menu is expanded. When the menu is first opened from a closed state, the focus will be re-captured and no self-handles will be stored.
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

    /// Restore the focus to the editor/input box before the menu was opened. If it is missing, revert to the current focus pane item or the root handle of the workbench.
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

    /// Expand or switch to the specified main menu (available in windowless versions, suitable for pure state-based testing).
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

    /// Switch between primary menus with focus preservation/restoration (triggered by clicking the button in the top bar).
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

    /// Expand or switch to the specified submenu item within the current main menu.
    pub fn toggle_submenu(&mut self, item_index: usize, cx: &mut Context<Self>) {
        self.open_submenu_index =
            (self.open_submenu_index != Some(item_index)).then_some(item_index);
        cx.notify();
    }

    /// When hovering over a sub-menu item, the corresponding sub-menu will be directly displayed.
    pub fn open_submenu(&mut self, item_index: usize, cx: &mut Context<Self>) {
        if self.open_submenu_index != Some(item_index) {
            self.open_submenu_index = Some(item_index);
            cx.notify();
        }
    }

    /// When hovering over a regular menu item, the expanded sub-menus will be hidden.
    pub fn close_submenu(&mut self, cx: &mut Context<Self>) {
        if self.open_submenu_index.take().is_some() {
            cx.notify();
        }
    }

    /// Hover over the expanded primary menu item (only effective when there is already an expanded menu available).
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

    /// Close the currently expanded drop-down menu and sub-menus (for windowless versions).
    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        let closed =
            self.open_menu_index.take().is_some() | self.open_submenu_index.take().is_some();
        self.open_menu_id = None;
        self.restore_focus = None;
        if closed {
            cx.notify();
        }
    }

    /// Close the currently expanded drop-down menu and sub-menus, and immediately restore the focus to the original target view.
    pub fn close_menu_with_focus_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let closed =
            self.open_menu_index.take().is_some() | self.open_submenu_index.take().is_some();
        self.open_menu_id = None;
        self.restore_focus_to_target(window, cx);
        if closed {
            cx.notify();
        }
    }

    /// Find the submenu item by its ID (for testing and easy navigation).
    #[must_use]
    pub fn find_item_index(&self, menu_index: usize, item_id: &str) -> Option<usize> {
        self.menus.get(menu_index)?.items.iter().position(|item| {
            matches!(item, MenuBarItem::Action { id, .. } | MenuBarItem::Submenu { id, .. } if id.as_ref() == item_id)
        })
    }

    /// Check whether the specified menu item (including sub-menu items) is available within the current focus pane.
    #[must_use]
    pub fn is_item_enabled(&self, menu_index: usize, item_id: &str, cx: &App) -> Option<bool> {
        let capabilities = self.focused_capabilities(cx);
        let menu = self.menus.get(menu_index)?;
        find_item_enabled_in(&menu.items, item_id, capabilities)
    }

    /// Activate the specified menu item: If the current focus capability does not meet the requirements, ignore it. Otherwise, close the menu, restore the focus, and perform the action specified by `Workbench`.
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

    /// Activates the command item within the specified submenu.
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

    /// The menu tree is only recreated when there are changes to the input values in the default menu configuration. This prevents the need to clone the configuration and allocate 5 primary menus every frame.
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

    /// After the menu tree is rebuilt, validate the currently expanded items based on the stable
    /// menu ID. If changes in the backend format or plugin policies cause the original menu to
    /// disappear/move, close the dropdown and restore the focus to the original target when the
    /// menu bar still has focus, to avoid keeping the focus on the closed MenuBarView (BUG-039).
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
