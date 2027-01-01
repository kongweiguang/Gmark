// @author kongweiguang

//! The data model of the custom-made menu bar, the running snapshot, and the default top-level menu entry (all consumed together by `I18nStrings`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::{
    actions::ActiveShortcutOverrides,
    i18n::{I18nManager, I18nStrings},
    theme::{MaterialStyle, SurfaceKind, Theme, ThemeAppearance},
};
use gpui::{App, Hsla, SharedString, WeakEntity};

use crate::chrome::command_palette_catalog::{CommandCapabilityRequirement, PaletteAction};
use crate::chrome::menu_bar_defaults::{
    build_edit_menu, build_file_menu, build_help_menu, build_recent_menu_items, build_view_menu,
};
use crate::chrome::menu_bar_format::build_format_top_level_menu_with_policy;
use crate::contracts::DocumentMenuContribution;
use crate::workbench::Workbench;

/// Token parsing results for the custom menu bar style.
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

/// The menu bar and drop-down panel materials are generated based on the `WorkbenchThemeTokens::material` parsed data.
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

/// A window-level real-time running state for constructing the self-drawn menu bar (selected state, history/pane gate override with real user shortcut overrides).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuBarRuntimeState {
    pub has_closed_tabs: bool,
    pub pane_count: usize,
    pub workspace_sidebar_open: bool,
    pub document_sidebar_open: bool,
    pub theme_appearance: ThemeAppearance,
    pub shortcut_overrides: BTreeMap<String, Vec<String>>,
}

impl Default for MenuBarRuntimeState {
    fn default() -> Self {
        Self {
            has_closed_tabs: false,
            pane_count: 1,
            workspace_sidebar_open: false,
            document_sidebar_open: false,
            theme_appearance: ThemeAppearance::System,
            shortcut_overrides: BTreeMap::new(),
        }
    }
}

/// Menu item model: Command items, sub-menus, or separators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuBarItem {
    Action {
        id: SharedString,
        label: SharedString,
        shortcut: Option<SharedString>,
        checked: bool,
        requirement: CommandCapabilityRequirement,
        action: PaletteAction,
    },
    Submenu {
        id: SharedString,
        label: SharedString,
        items: Vec<MenuBarItem>,
    },
    Separator,
}

/// Top-level menu definition (e.g. File / Edit / View / `<Format>` / Help and localized equivalents).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopLevelMenu {
    pub id: SharedString,
    pub label: SharedString,
    pub items: Vec<MenuBarItem>,
}

/// Use the default English text to create a custom menu definition for the application (for non-focus documents, it should include File / Edit / View / Help).
#[must_use]
pub fn default_top_level_menus() -> Vec<TopLevelMenu> {
    default_top_level_menus_localized(&I18nStrings::en_us())
}

/// Based on the current `I18nStrings` configuration, the localized application uses custom menu definitions to avoid any mixed display of Chinese and English characters in Chinese-speaking environments.
#[must_use]
pub fn default_top_level_menus_localized(strings: &I18nStrings) -> Vec<TopLevelMenu> {
    default_top_level_menus_with_recent(strings, &[])
}

/// Construct a complete application self-drawn menu definition based on the current `I18nStrings` and the nearest file list (do not create a formatted menu for documents without a focus).
#[must_use]
pub fn default_top_level_menus_with_recent(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
) -> Vec<TopLevelMenu> {
    default_top_level_menus_for_format(strings, recent_files, None, None)
}

/// Construct the top-level menu based on the focus document format and available plugin options (default mode).
#[must_use]
pub fn default_top_level_menus_for_format(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
    format_id: Option<FormatId>,
    custom_menu: Option<&DocumentMenuContribution>,
) -> Vec<TopLevelMenu> {
    default_top_level_menus_with_state(
        strings,
        recent_files,
        format_id,
        custom_menu,
        &MenuBarRuntimeState::default(),
    )
}

/// Construct a complete top-level menu based on the focus document format, plugin contributions, and real-time running state of the window (including selected states, gate controls, and user shortcuts).
#[must_use]
pub fn default_top_level_menus_with_state(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
    format_id: Option<FormatId>,
    custom_menu: Option<&DocumentMenuContribution>,
    state: &MenuBarRuntimeState,
) -> Vec<TopLevelMenu> {
    default_top_level_menus_with_state_and_policy(
        strings,
        recent_files,
        format_id,
        custom_menu,
        state,
        &BTreeSet::new(),
    )
}

/// Construct the top-level menu by considering the focus document format, plugin contributions, window running state, and disabled plugins.
#[must_use]
pub fn default_top_level_menus_with_state_and_policy(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
    format_id: Option<FormatId>,
    custom_menu: Option<&DocumentMenuContribution>,
    state: &MenuBarRuntimeState,
    disabled_plugins: &BTreeSet<String>,
) -> Vec<TopLevelMenu> {
    let recent_items = build_recent_menu_items(strings, recent_files);
    let mut menus = vec![
        build_file_menu(strings, recent_items, state),
        build_edit_menu(strings, state),
        build_view_menu(strings, state),
    ];
    if let Some(format_menu) = build_format_top_level_menu_with_policy(
        format_id,
        custom_menu,
        strings,
        &state.shortcut_overrides,
        disabled_plugins,
    ) {
        menus.push(format_menu);
    }
    menus.push(build_help_menu(strings));
    menus
}

pub(super) fn find_item_enabled_in(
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

pub(super) fn focused_format_and_menu(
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

#[derive(Clone, Copy)]
pub(super) struct MenuBarRuntimeScalars {
    has_closed_tabs: bool,
    pane_count: usize,
    workspace_sidebar_open: bool,
    document_sidebar_open: bool,
    theme_appearance: ThemeAppearance,
}

/// Cache localized entries: When there is `I18nManager`, both the generation number and `Arc` address are validated (strong references prevent ABA address reuse).
pub(super) enum I18nCacheKey {
    FallbackEnUs(Arc<I18nStrings>),
    Managed {
        generation: u64,
        strings: Arc<I18nStrings>,
    },
}

impl I18nCacheKey {
    fn capture(manager: Option<&I18nManager>) -> Self {
        match manager {
            Some(manager) => Self::Managed {
                generation: manager.reload_generation(),
                strings: manager.strings_arc(),
            },
            None => Self::FallbackEnUs(Arc::new(I18nStrings::en_us())),
        }
    }

    fn matches(&self, manager: Option<&I18nManager>) -> bool {
        match (self, manager) {
            (Self::FallbackEnUs(_), None) => true,
            (
                Self::Managed {
                    generation,
                    strings,
                },
                Some(manager),
            ) => {
                *generation == manager.reload_generation()
                    && std::ptr::eq(Arc::as_ptr(strings), manager.strings())
            }
            _ => false,
        }
    }

    pub(super) fn strings(&self) -> &I18nStrings {
        match self {
            Self::FallbackEnUs(strings) | Self::Managed { strings, .. } => strings,
        }
    }
}

/// The default menu bar automatically memorizes the input shortcuts, preventing the need to repeatedly clone the shortcut table at each frame, disabling plugin collections, and reconstructing the entire menu tree.
pub(super) struct MenuBarCacheKey {
    i18n: I18nCacheKey,
    recent_files: Vec<PathBuf>,
    format_id: Option<FormatId>,
    custom_menu: Option<DocumentMenuContribution>,
    state: MenuBarRuntimeState,
    disabled_plugins: BTreeSet<String>,
}

/// The menu bar for comparison is updated in real time with the borrowed view; when the hot path is hit, there is no need to clone `shortcut_overrides` and static `disabled_plugins`.
pub(super) struct MenuBarCacheInput<'a> {
    pub(super) i18n_manager: Option<&'a I18nManager>,
    pub(super) recent_files: &'a [PathBuf],
    pub(super) format_id: Option<&'a FormatId>,
    pub(super) custom_menu: Option<&'a DocumentMenuContribution>,
    pub(super) scalars: MenuBarRuntimeScalars,
    pub(super) shortcut_overrides: &'a BTreeMap<String, Vec<String>>,
    pub(super) disabled_plugins: &'a BTreeSet<String>,
}

/// During the default menu reconstruction process, the use of plugin-based update sources is disabled. For dynamic sources, ownership is directly transferred to the relevant components to avoid unnecessary cloning efforts.
pub(super) enum DisabledPluginsUpdate<'a> {
    Dynamic(BTreeSet<String>),
    Static(&'a BTreeSet<String>),
}

/// The input payload is committed once when a cache miss occurs, avoiding multiple parameter signatures and reusing already held heap allocations.
pub(super) struct MenuBarCacheUpdate<'a> {
    pub(super) i18n_manager: Option<&'a I18nManager>,
    pub(super) recent_files: Vec<PathBuf>,
    pub(super) format_id: Option<FormatId>,
    pub(super) custom_menu: Option<DocumentMenuContribution>,
    pub(super) scalars: MenuBarRuntimeScalars,
    pub(super) shortcut_overrides: &'a BTreeMap<String, Vec<String>>,
    pub(super) disabled: DisabledPluginsUpdate<'a>,
}

impl MenuBarCacheKey {
    /// Compare with the exact value to determine whether the cache is still valid, thereby eliminating the risk of hash collisions.
    pub(super) fn matches(&self, input: &MenuBarCacheInput<'_>) -> bool {
        self.i18n.matches(input.i18n_manager)
            && self.recent_files.as_slice() == input.recent_files
            && self.format_id.as_ref() == input.format_id
            && self.custom_menu.as_ref() == input.custom_menu
            && self.state.has_closed_tabs == input.scalars.has_closed_tabs
            && self.state.pane_count == input.scalars.pane_count
            && self.state.workspace_sidebar_open == input.scalars.workspace_sidebar_open
            && self.state.document_sidebar_open == input.scalars.document_sidebar_open
            && self.state.theme_appearance == input.scalars.theme_appearance
            && self.state.shortcut_overrides == *input.shortcut_overrides
            && self.disabled_plugins == *input.disabled_plugins
    }

    /// Capture a complete cache snapshot during the first miss (only for configuration tables that are still borrowed after cloning).
    pub(super) fn from_update(update: MenuBarCacheUpdate<'_>) -> Self {
        let state = MenuBarRuntimeState {
            has_closed_tabs: update.scalars.has_closed_tabs,
            pane_count: update.scalars.pane_count,
            workspace_sidebar_open: update.scalars.workspace_sidebar_open,
            document_sidebar_open: update.scalars.document_sidebar_open,
            theme_appearance: update.scalars.theme_appearance,
            shortcut_overrides: update.shortcut_overrides.clone(),
        };
        let disabled_plugins = match update.disabled {
            DisabledPluginsUpdate::Dynamic(set) => set,
            DisabledPluginsUpdate::Static(set) => set.clone(),
        };
        Self {
            i18n: I18nCacheKey::capture(update.i18n_manager),
            recent_files: update.recent_files,
            format_id: update.format_id,
            custom_menu: update.custom_menu,
            state,
            disabled_plugins,
        }
    }

    /// Update the cache snapshot on the fly as needed. Changes to `i18n` / `shortcut_overrides` / `disabled_plugins` will not trigger additional cloning.
    pub(super) fn update(&mut self, update: MenuBarCacheUpdate<'_>) {
        if !self.i18n.matches(update.i18n_manager) {
            self.i18n = I18nCacheKey::capture(update.i18n_manager);
        }
        self.recent_files = update.recent_files;
        self.format_id = update.format_id;
        self.custom_menu = update.custom_menu;
        self.state.has_closed_tabs = update.scalars.has_closed_tabs;
        self.state.pane_count = update.scalars.pane_count;
        self.state.workspace_sidebar_open = update.scalars.workspace_sidebar_open;
        self.state.document_sidebar_open = update.scalars.document_sidebar_open;
        self.state.theme_appearance = update.scalars.theme_appearance;
        if self.state.shortcut_overrides != *update.shortcut_overrides {
            self.state
                .shortcut_overrides
                .clone_from(update.shortcut_overrides);
        }
        match update.disabled {
            DisabledPluginsUpdate::Dynamic(set) => self.disabled_plugins = set,
            DisabledPluginsUpdate::Static(set) => {
                if self.disabled_plugins != *set {
                    self.disabled_plugins.clone_from(set);
                }
            }
        }
    }

    /// Rebuild the default top-level menu directly based on the updated cache snapshot, to avoid re-cloning the runtime state.
    pub(super) fn build_menus(&self) -> Vec<TopLevelMenu> {
        default_top_level_menus_with_state_and_policy(
            self.i18n.strings(),
            &self.recent_files,
            self.format_id.clone(),
            self.custom_menu.as_ref(),
            &self.state,
            &self.disabled_plugins,
        )
    }
}

/// Read the window-level menu state scalars that do not involve heap allocation. This information is used for the rendering hot path to compare the cache first before deciding whether to clone the shortcut table.
pub(super) fn collect_runtime_scalars(
    workbench: &WeakEntity<Workbench>,
    cx: &App,
) -> MenuBarRuntimeScalars {
    let mut scalars = MenuBarRuntimeScalars {
        has_closed_tabs: false,
        pane_count: 1,
        workspace_sidebar_open: false,
        document_sidebar_open: false,
        theme_appearance: ThemeAppearance::System,
    };
    if let Some(wb) = workbench.upgrade() {
        let view = wb.read(cx);
        scalars.has_closed_tabs = !view.closed_tabs().is_empty();
        scalars.pane_count = view.pane_tree().pane_count();
        scalars.workspace_sidebar_open = view.is_workspace_sidebar_open();
        scalars.document_sidebar_open = view.is_document_sidebar_open();
    }
    if let Some(manager) = cx.try_global::<gmark_ui::theme::ThemeManager>() {
        scalars.theme_appearance = manager.selected_appearance();
    }
    scalars
}

/// Borrow the current global user shortcut override table reference. Return an empty reference if there is no overwrite or the test has not been initialized, to avoid heap allocation.
pub(super) fn borrow_shortcut_overrides(cx: &App) -> &BTreeMap<String, Vec<String>> {
    static EMPTY: BTreeMap<String, Vec<String>> = BTreeMap::new();
    cx.try_global::<ActiveShortcutOverrides>()
        .map(|state| &state.0)
        .unwrap_or(&EMPTY)
}
