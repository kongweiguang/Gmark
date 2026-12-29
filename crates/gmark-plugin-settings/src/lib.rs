// @author kongweiguang

//! Gmark 工作台内单实例标签页设置插件（`crates/gmark-plugin-settings`）。
//!
//! 架构约束：
//! - 严格零依赖 `gmark-workbench`，仅通过 `gmark-plugin-sdk` 契约挂载为单实例工具标签页；
//! - 采用 Kerminal 风格全高双栏 + 左侧 3 大分组（左上主体 + 左下系统分组）与实时搜索 +
//!   右侧限宽居中单层扁平分组画布，即改即生效并通过 `edit_generation` CAS 防抖单飞任务自动落盘；
//! - 所有视觉表面统一消费 `ThemeColors` 与 `WorkbenchThemeTokens::material`，零裸色；
//! - 所有 `svg()` 显式 `.text_color(...)`，所有 `.overflow_y_scrollbar()` 具备显式 `.id(...)`。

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
