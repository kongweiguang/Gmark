// @author kongweiguang

//! Consolidated integration test suite.

#[path = "suites/export_and_typst_settings.rs"]
mod export_and_typst_settings;
#[path = "suites/plugins_and_extensions.rs"]
mod plugins_and_extensions;
#[path = "suites/settings_dropdown_controls.rs"]
mod settings_dropdown_controls;
#[path = "suites/settings_flush_and_pack_sync.rs"]
mod settings_flush_and_pack_sync;
#[path = "suites/settings_font_fallback.rs"]
mod settings_font_fallback;
#[path = "suites/settings_groups_and_default_modes.rs"]
mod settings_groups_and_default_modes;
#[path = "suites/settings_keyboard_focus.rs"]
mod settings_keyboard_focus;
#[path = "suites/settings_polish_regressions.rs"]
mod settings_polish_regressions;
#[path = "suites/settings_search_layout.rs"]
mod settings_search_layout;
#[path = "suites/settings_shortcuts_and_typography.rs"]
mod settings_shortcuts_and_typography;
#[path = "suites/settings_tab_and_persistence.rs"]
mod settings_tab_and_persistence;
#[path = "suites/settings_theme_families.rs"]
mod settings_theme_families;
#[path = "suites/v2_settings_regressions.rs"]
mod v2_settings_regressions;
