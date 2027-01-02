// @author kongweiguang

//! Shell action dispatch, memoized default-menu rebuild, and open-menu validation for `MenuBarView`.

use gmark_document::DocumentCapabilities;
use gmark_ui::i18n::I18nManager;
use gpui::{App, Context, Window};

use crate::chrome::command_palette_catalog::ShellChromeAction;
use crate::chrome::menu_bar::MenuBarView;
use crate::chrome::menu_bar_model::{
    DisabledPluginsUpdate, MenuBarCacheInput, MenuBarCacheKey, MenuBarCacheUpdate,
    borrow_shortcut_overrides, collect_runtime_scalars, focused_format_and_menu,
};
use crate::pane_tree::PaneSplitDirection;

impl MenuBarView {
    pub(super) fn dispatch_shell_action(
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

    /// Recreates the menu tree only when memoized default menu inputs change.
    pub(super) fn sync_default_menus(&mut self, cx: &App) -> bool {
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

    /// Closes an expanded menu and restores focus when rebuilding removes or moves its stable ID.
    pub(super) fn validate_open_menu_after_rebuild(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn focused_capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.workbench
            .upgrade()
            .map(|wb| wb.read(cx).focused_capabilities(cx))
            .unwrap_or_default()
    }
}
