// @author kongweiguang

//! GMark 工作台内单实例标签页设置插件（`crates/gmark-plugin-settings`）。
//!
//! 架构约束：
//! - 严格零依赖 `gmark-workbench`，仅通过 `gmark-plugin-sdk` 契约挂载为单实例工具标签页；
//! - 采用 Zed / Kerminal 风格左导航（含实时搜索）+ 右侧内容区布局，即改即生效并通过
//!   `edit_generation` CAS 防抖单飞任务自动落盘，取消传统弹窗确认底栏；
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
mod sections;
mod state;
mod widgets;

pub use handle::{SETTINGS_SINGLETON_KEY, SettingsPaneItemHandle, create_settings_pane_item};
pub use hooks::{
    ApplyPreferencesCallback, PersistPreferencesCallback, SettingsHostHooks,
    SettingsPluginMetadata, SettingsViewHostCallback,
};
pub use model::{
    SettingsSearchMatch, SettingsSection, ThemePreviewSwatch, matches_query, resolve_theme_swatch,
};
pub use state::{DEFAULT_AUTOSAVE_DEBOUNCE, SettingsView};
