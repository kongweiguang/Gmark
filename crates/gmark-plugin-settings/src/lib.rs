// @author kongweiguang

//! Singleton-tab settings plugin inside the Gmark workbench (`crates/gmark-plugin-settings`).
//!
//! Architectural constraints:
//! - Strictly zero dependency on `gmark-workbench`; mounted as a singleton tool tab solely via the `gmark-plugin-sdk` contract;
//! - Uses Kerminal-style full-height dual columns + 3 left-side groups (upper-left main + lower-left system group) with live search +
//!   a right-side width-limited centered single-layer flat grouped canvas; changes apply instantly and autosave via the `edit_generation` CAS debounced single-flight task;
//! - All visual surfaces uniformly consume `ThemeColors` and `WorkbenchThemeTokens::material`; zero raw colors;
//! - All `svg()` calls set `.text_color(...)` explicitly; all `.overflow_y_scrollbar()` have explicit `.id(...)`.

#![forbid(unsafe_code)]

mod autosave;
mod handle;
mod hooks;
mod i18n;
mod model;
mod pack_ops;
mod render;
mod render_nav_helpers;
mod resident;
mod search_index;
mod sections;
mod state;
mod state_font;
mod state_notices;
mod ui;
mod ui_controls;
mod ui_select;

pub use handle::{SETTINGS_SINGLETON_KEY, SettingsPaneItemHandle, create_settings_pane_item};
pub use hooks::{
    ApplyPreferencesCallback, DeletePackCallback, ExportPackCallback, ImportPackCallback,
    OpenPackDirCallback, PersistPreferencesCallback, ReloadPacksCallback, SettingsHostHooks,
    SettingsPluginMetadata, SettingsViewHostCallback, TogglePluginCallback,
    theme_manager_needs_update,
};
pub use model::{
    SettingsNavGroup, SettingsSearchMatch, SettingsSection, ThemePreviewSwatch, matches_query,
    resolve_theme_swatch,
};
pub use state::{DEFAULT_AUTOSAVE_DEBOUNCE, SettingsView};
